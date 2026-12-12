//! JNI bindings over the Sweet IME engine, used by the Android input method
//! (`android/`, class `io.github.sweetime.Native`).
//!
//! One `Context` per keyboard. Every call that changes the state returns a
//! snapshot string (see [`Context::snapshot`]); the Java side parses it and
//! updates the composing text and the candidate bar.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

use sweet_engine::{
    Conversion, Converter, Dictionary, FastDecision, KanaForm, Key, ListKind, Reranker, Session,
    SpanAttr, alpha_feedback, paths,
};

mod ffi;
pub use ffi::*;

/// Key codes the Java side sends for keys that are not characters.
pub const KEY_BACKSPACE: i32 = -1;
pub const KEY_ENTER: i32 = -2;
pub const KEY_SPACE: i32 = -3;
pub const KEY_LEFT: i32 = -4;
pub const KEY_RIGHT: i32 = -5;
pub const KEY_ESCAPE: i32 = -6;
pub const KEY_EXPAND: i32 = -7;
pub const KEY_KANA_VARIANT: i32 = -8;
pub const KEY_HALF_SPACE: i32 = -9;
pub const KEY_UP: i32 = -10;
pub const KEY_DOWN: i32 = -11;
pub const KEY_DELETE: i32 = -12;
pub const KEY_TAB: i32 = -13;
pub const KEY_HOME: i32 = -14;
pub const KEY_END: i32 = -15;
pub const KEY_PAGE_UP: i32 = -16;
pub const KEY_PAGE_DOWN: i32 = -17;
pub const KEY_SHRINK_SEGMENT: i32 = -18;
pub const KEY_EXTEND_SEGMENT: i32 = -19;
pub const KEY_TO_HIRAGANA: i32 = -20;
pub const KEY_TO_KATAKANA: i32 = -21;
pub const KEY_TO_HALF_KATAKANA: i32 = -22;
pub const KEY_TO_FULL_ASCII: i32 = -23;
pub const KEY_TO_HALF_ASCII: i32 = -24;
pub const KEY_KANA_SMALL: i32 = -25;
pub const KEY_KANA_VOICED: i32 = -26;
pub const KEY_KANA_SEMI_VOICED: i32 = -27;
/// Added to a letter typed with Shift.
pub const SHIFTED: i32 = 0x4000_0000;

/// Field and item separators in a snapshot.
const FIELD: char = '\u{1f}';
const ITEM: char = '\u{1e}';

static DICT_PATH: OnceLock<PathBuf> = OnceLock::new();

/// Whether the last field started may send Alpha feedback, for the debug menu.
static FEEDBACK_FIELD: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The Alpha feedback state for the settings screen's debug menu.
pub fn feedback_debug(consent_file: &Path) -> String {
    let field = FEEDBACK_FIELD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let field = if field.is_empty() {
        "まだ入力欄を開いていません".to_string()
    } else {
        field
    };
    format!(
        "最後に開いた入力欄: {field}\n{}",
        alpha_feedback::debug_report(alpha_feedback::consent_at(consent_file).is_some())
    )
}

/// The converter shared by every keyboard in the process, rebuilt when the
/// zenz model is installed or removed.
static CONV: RwLock<Option<Shared>> = RwLock::new(None);

/// Maximum candidates Nazuna scores (latency bound, requirement K<=8).
const NAZUNA_MAX_K: usize = 8;
/// Lattice-cost margin below which the top candidates count as
/// "close" and Nazuna is consulted (cost units, same scale as
/// `typo::EDIT_PENALTY`).
const NAZUNA_COST_MARGIN: i32 = 3000;
/// Nazuna must beat the inner pick by this many nats to override it.
const NAZUNA_SCORE_MARGIN: f32 = 1.0;
/// Hard deadline for one Nazuna scoring round (live refinement runs on a
/// background thread; Enter confirmation waits at most ~500ms in Java).
const NAZUNA_DEADLINE_MS: u64 = 300;

/// Whether the dictionary/zenz result looks uncertain enough to consult
/// Nazuna: the inner reranker disagreed with the lattice order, or the
/// top two lattice candidates are within the cost margin.
fn needs_nazuna(costs: &[i32], inner_pick: usize) -> bool {
    if inner_pick != 0 {
        return true;
    }
    costs.len() > 1 && costs[1] - costs[0] < NAZUNA_COST_MARGIN
}

/// Nazuna's best candidate, but only when it beats the inner pick by the
/// score margin; otherwise the inner result stands (gentle override).
fn nazuna_override(scores: &[f32], inner_pick: usize) -> Option<usize> {
    let best = scores
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(i, _)| i)?;
    if best != inner_pick
        && inner_pick < scores.len()
        && scores[best] - scores[inner_pick] > NAZUNA_SCORE_MARGIN
    {
        Some(best)
    } else {
        None
    }
}

/// Zenz (generation + primary reranking) with Nazuna as a low-confidence
/// post-check. Either side may be absent; generation always delegates to
/// zenz. Nazuna only ever overrides the pick when `needs_nazuna` fired,
/// it scored within the deadline, and it wins by a clear margin.
struct CompositeReranker {
    inner: Option<Box<dyn Reranker>>,
    nazuna: Option<Arc<sweet_nazuna::NazunaScorer>>,
    deadline_ms: u64,
}

impl CompositeReranker {
    fn apply_nazuna(
        &self,
        left_context: &str,
        candidates: &[Conversion],
        inner_pick: usize,
    ) -> Option<usize> {
        let scorer = self.nazuna.as_ref()?;
        let costs: Vec<i32> = candidates.iter().map(|c| c.cost).collect();
        if !needs_nazuna(&costs, inner_pick) {
            return None;
        }
        let k = candidates.len().min(NAZUNA_MAX_K);
        if inner_pick >= k || k == 0 {
            return None;
        }
        let surfaces: Vec<String> = candidates[..k].iter().map(|c| c.surface()).collect();
        let refs: Vec<&str> = surfaces.iter().map(String::as_str).collect();
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(self.deadline_ms);
        let scores = scorer.score_batch_deadline(
            left_context,
            "",
            &refs,
            sweet_nazuna::Style::Standard,
            deadline,
        )?;
        nazuna_override(&scores, inner_pick)
    }
}

impl Reranker for CompositeReranker {
    fn candidates(&self) -> usize {
        self.inner.as_ref().map_or(5, |r| r.candidates())
    }

    fn candidates_for(&self, reading: &str, left_context: &str) -> usize {
        self.inner
            .as_ref()
            .map_or_else(|| self.candidates(), |r| r.candidates_for(reading, left_context))
    }

    fn repeated_homophones(&self) -> bool {
        self.inner.as_ref().is_some_and(|r| r.repeated_homophones())
    }

    fn release_memory(&self) {
        if let Some(inner) = &self.inner {
            inner.release_memory();
        }
    }

    fn choose(
        &self,
        reading: &str,
        left_context: &str,
        candidates: &[Conversion],
    ) -> Option<usize> {
        let inner_pick = self.inner.as_ref().and_then(|r| r.choose(reading, left_context, candidates));
        self.apply_nazuna(left_context, candidates, inner_pick.unwrap_or(0))
            .or(inner_pick)
    }

    fn choose_without_generate(
        &self,
        reading: &str,
        left_context: &str,
        candidates: &[Conversion],
    ) -> Option<usize> {
        let inner_pick = self
            .inner
            .as_ref()
            .and_then(|r| r.choose_without_generate(reading, left_context, candidates));
        self.apply_nazuna(left_context, candidates, inner_pick.unwrap_or(0))
            .or(inner_pick)
    }

    fn generate(&self, reading: &str, left_context: &str, best: &Conversion) -> Option<String> {
        self.inner.as_ref().and_then(|r| r.generate(reading, left_context, best))
    }

    fn generate_spelled(
        &self,
        reading: &str,
        left_context: &str,
        best: &Conversion,
        spelled_cost: &dyn Fn(&str) -> Option<i32>,
    ) -> Option<String> {
        self.inner
            .as_ref()
            .and_then(|r| r.generate_spelled(reading, left_context, best, spelled_cost))
    }

    fn fast_candidates_for(&self, reading: &str, left_context: &str) -> Option<usize> {
        self.inner
            .as_ref()
            .and_then(|r| r.fast_candidates_for(reading, left_context))
    }

    fn fast_decide(
        &self,
        reading: &str,
        left_context: &str,
        candidates: &[Conversion],
        spelled_cost: &dyn Fn(&str) -> Option<i32>,
    ) -> Option<FastDecision> {
        let decision = self.inner.as_ref().and_then(|r| {
            r.fast_decide(reading, left_context, candidates, spelled_cost)
        })?;
        match decision {
            FastDecision::Pick(pick) => match self.apply_nazuna(left_context, candidates, pick) {
                Some(best) => Some(FastDecision::Pick(best)),
                None => Some(FastDecision::Pick(pick)),
            },
            other => Some(other),
        }
    }
}

struct Shared {
    conv: Arc<Converter>,
    /// The model files the rerankers were loaded from, if any.
    zenz: Option<PathBuf>,
    nazuna: Option<PathBuf>,
}

/// The zenz model to use: installed and turned on in the settings.
fn wanted_zenz(neural: bool) -> Option<PathBuf> {
    paths::zenz_file().filter(|p| neural && p.is_file())
}

/// The Nazuna model files (GGUF + tokenizer.json) to use: installed and
/// turned on in the settings.
fn wanted_nazuna(on: bool) -> Option<(PathBuf, PathBuf)> {
    if !on {
        return None;
    }
    let dir = paths::data_dir()?;
    let gguf = dir.join("nazuna.gguf");
    let tokenizer = dir.join("nazuna-tokenizer.json");
    (gguf.is_file() && tokenizer.is_file()).then_some((gguf, tokenizer))
}

fn build(
    dict: &Path,
    zenz: Option<&Path>,
    nazuna: Option<(&Path, &Path)>,
) -> Option<Converter> {
    let mut conv = paths::with_user_data(Converter::new(Dictionary::open(dict).ok()?));
    // The cache saves quantizing the model each time the process starts.
    let load = |p: &Path| match paths::zenz_cache_dir() {
        Some(cache) => sweet_zenz::Zenz::load_cached(p, cache),
        None => sweet_zenz::Zenz::load(p),
    };
    let inner: Option<Box<dyn Reranker>> = zenz
        .and_then(|p| load(p).ok())
        .map(|z| Box::new(sweet_zenz::ZenzReranker::new(z)) as Box<dyn Reranker>);
    let scorer: Option<Arc<sweet_nazuna::NazunaScorer>> = nazuna
        .and_then(|(gguf, tok)| sweet_nazuna::NazunaScorer::load(gguf, tok).ok())
        .map(Arc::new);
    let nazuna_active = scorer.is_some();
    if inner.is_some() || scorer.is_some() {
        conv = conv.with_reranker(Box::new(CompositeReranker {
            inner,
            nazuna: scorer,
            deadline_ms: NAZUNA_DEADLINE_MS,
        }));
    }
    let o = paths::load_options();
    conv.apply_options(&o);
    if nazuna_active {
        // `neural` gates the zenz switch; a loaded Nazuna counts as neural
        // reranking being on even when zenz itself is off/absent.
        conv.configure(true, o.learning && !o.private_mode);
    }
    Some(conv)
}

/// Frees what the loaded converter keeps only to speed up the next
/// conversion (the AI model's prompt state and scratch buffers), while the
/// keyboard is hidden. Does not load the converter.
pub fn release_memory() {
    if let Some(s) = CONV.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        s.conv.release_memory();
    }
}

/// The shared converter; `None` before `init` names the dictionary.
pub fn converter() -> Option<Arc<Converter>> {
    if let Some(s) = CONV.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return Some(s.conv.clone());
    }
    refresh_converter();
    CONV.read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|s| s.conv.clone())
}

/// Loads the converter, or loads it again when the model to use changed
/// (downloaded, removed, or AI conversion turned on or off), and applies
/// the settings.
pub fn refresh_converter() {
    let _ = refresh_converter_with_options();
}

fn refresh_converter_with_options() -> Option<sweet_engine::Options> {
    let dict = DICT_PATH.get()?;
    paths::apply_romaji_table();
    let o = paths::load_options();
    let zenz = wanted_zenz(o.neural);
    let nazuna = wanted_nazuna(o.nazuna);
    let nazuna_key = nazuna.as_ref().map(|(g, _)| g.clone());
    {
        let slot = CONV.read().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = slot.as_ref()
            && s.zenz == zenz
            && s.nazuna == nazuna_key
        {
            s.conv.apply_options(&o);
            if s.nazuna.is_some() {
                s.conv.configure(true, o.learning && !o.private_mode);
            }
            return Some(o);
        }
    }
    // Build outside CONV.write() so heavy model loading does not block readers.
    // A model that fails to load leaves the dictionary-only converter.
    let conv = build(
        dict,
        zenz.as_deref(),
        nazuna.as_ref().map(|(g, t)| (g.as_path(), t.as_path())),
    );
    let loaded = conv.as_ref().is_some_and(|c| c.reranker_loaded());
    if let Some(conv) = conv {
        let mut slot = CONV.write().unwrap_or_else(|e| e.into_inner());
        *slot = Some(Shared {
            conv: Arc::new(conv),
            zenz: zenz.filter(|_| loaded),
            nazuna: nazuna_key.filter(|_| loaded),
        });
    }
    Some(o)
}

/// Converts `hf_dir` (config.json, model.safetensors, vocab.json,
/// merges.txt from Hugging Face) or a GPT-2 `.gguf` file into the model file the IME loads, then
/// checks that it loads. Returns an error message on failure.
pub fn pack_zenz(hf_dir: &Path, out: &Path) -> Result<(), String> {
    let tmp = out.with_extension("swz.new");
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let result = (|| -> Result<(), String> {
        sweet_zenz::Zenz::pack(hf_dir, &tmp).map_err(|e| e.to_string())?;
        let z = sweet_zenz::Zenz::load(&tmp).map_err(|e| e.to_string())?;
        if z.generate(&sweet_zenz::Zenz::prompt("きょう", ""), 4)
            .is_empty()
        {
            return Err("the model produced no text".into());
        }
        drop(z);
        std::fs::rename(&tmp, out).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Thermal gate for neural inference, set from the Java side
/// (`PowerManager.OnThermalStatusListener`). When the device reports a
/// moderate-or-worse thermal status, live refinement is skipped entirely
/// and the dictionary candidates are used as-is (adaptive AI: never let
/// inference make typing slower or hotter than the dictionary path).
static THERMAL_THROTTLED: AtomicBool = AtomicBool::new(false);

/// Enables or disables the thermal gate. Called from JNI when the Android
/// thermal status changes.
pub fn set_thermal_throttled(on: bool) {
    THERMAL_THROTTLED.store(on, Ordering::Relaxed);
}

/// Whether neural refinement may run now (thermal headroom available).
/// The system-load gate lives in the engine (`Session::live_request`).
pub fn ai_allowed() -> bool {
    !THERMAL_THROTTLED.load(Ordering::Relaxed)
}

/// The best conversion of `reading` (with the model when loaded): runs on
/// a background thread for live conversion.
pub fn refine(reading: &str, left_context: &str) -> Option<String> {
    if !ai_allowed() {
        return None;
    }
    let conv = converter()?;
    let flag = Arc::new(AtomicBool::new(false));
    *REFINING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&flag));
    let surface =
        sweet_engine::cancel::with_flag(&flag, || conv.refine_live(reading, left_context));
    let mut refining = REFINING.lock().unwrap_or_else(|e| e.into_inner());
    if refining
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, &flag))
    {
        *refining = None;
    }
    surface.filter(|_| !flag.load(Ordering::Relaxed))
}

/// The cancellation flag of the running [`refine`].
static REFINING: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

/// Stops the running [`refine`] between model layers; it then returns `None`.
pub fn cancel_refine() {
    if let Some(flag) = REFINING.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        flag.store(true, Ordering::Relaxed);
    }
}

/// Points the per-user files at `files_dir` (the app's private storage)
/// and loads the dictionary at `dict`. Returns whether it loaded.
pub fn init(dict: PathBuf, files_dir: &str) -> bool {
    let _ = DICT_PATH.get_or_init(|| {
        let base = Path::new(files_dir).join("sweet-ime");
        paths::set_config_dir_override(base.clone());
        paths::set_data_dir_override(base);
        paths::set_cache_dir_override(Path::new(files_dir).join("cache").join("sweet-ime"));
        dict
    });
    converter().is_some()
}

pub struct Context {
    session: Session,
    /// Candidates shown before the suggestions while typing: the text as
    /// shown and its reading, each committed as is when tapped.
    typed: Vec<String>,
    cloud: Vec<String>,
    /// For each candidate after `typed` and `cloud`, its session list index.
    listed: Vec<usize>,
    /// The field is a password or asks not to be learned from (a private
    /// browser tab); the session learns nothing there if the option is on.
    private_field: bool,
    /// Per-kana-position flick alternatives reported by the Java side
    /// (gentle flick correction): for each hiragana position in the
    /// current reading, the kana the user nearly flicked. Parsed from the
    /// `setFlickAlts` description (`alt;alt;...`, empty segment = none).
    flick_alts: Vec<Vec<char>>,
    /// Converter surfaces from one-char flick substitutions of the
    /// reading, shown after the typed items. The original reading's
    /// candidates always keep their place; these only add options.
    flick_variants: Vec<String>,
    /// Cache key (reading + alternatives) the variants were built for.
    flick_cached_for: Option<String>,
    /// Whether flick alternatives may add candidates (user setting).
    flick_correction: bool,
    /// The field may contribute Alpha feedback (an ordinary text field), as
    /// the Java side judged from its input type.
    feedback_field: bool,
    /// The field's Android input type; 0 when no editor is focused.
    input_type: i32,
    /// The consent in effect for this field, read when the field started.
    feedback: Option<alpha_feedback::Consent>,
}

impl Default for Context {
    fn default() -> Self {
        Self::new()
    }
}

impl Context {
    pub fn new() -> Self {
        let mut session = Session::new();
        session.options = paths::load_options();
        Self {
            session,
            typed: Vec::new(),
            cloud: Vec::new(),
            listed: Vec::new(),
            private_field: false,
            flick_alts: Vec::new(),
            flick_variants: Vec::new(),
            flick_cached_for: None,
            flick_correction: false,
            feedback_field: false,
            input_type: 0,
            feedback: None,
        }
    }

    pub fn set_private(&mut self, on: bool) {
        self.private_field = on;
        self.session.private = on && self.session.options.private_fields;
        if on {
            self.cloud.clear();
            self.session.set_left_context("");
        }
        self.refresh_feedback();
    }

    pub fn private_mode(&self) -> bool {
        self.session.options.private_mode
    }

    /// Whether the new field is an ordinary text field that may send
    /// feedback; the consent file is read again here.
    pub fn set_feedback_field(&mut self, on: bool, input_type: i32) {
        self.feedback_field = on;
        self.input_type = input_type;
        self.refresh_feedback();
    }

    fn refresh_feedback(&mut self) {
        let consent = alpha_feedback::consent();
        let status = if consent.is_none() {
            "同意なし"
        } else if self.private_field {
            "対象外(パスワード欄か、学習しないよう求める欄)"
        } else if !self.feedback_field {
            "対象外(ふつうの文章以外の入力欄)"
        } else {
            "対象"
        };
        // A window without an editor (such as this settings screen) also
        // starts input; keep the last real field's status for the debug menu.
        if self.input_type != 0 {
            *FEEDBACK_FIELD.lock().unwrap_or_else(|e| e.into_inner()) =
                format!("{status} [inputType=0x{:x}]", self.input_type);
        }
        self.feedback = consent.filter(|_| self.feedback_field && !self.private_field);
        self.session.capture_feedback = self.feedback.is_some();
    }

    /// Queues the conversion just committed, if this field takes part and
    /// the consent has not been withdrawn since the field started.
    fn report_feedback(&self, commit: &str) {
        let Some(consent) = &self.feedback else {
            return;
        };
        if alpha_feedback::consent().as_ref() != Some(consent) {
            alpha_feedback::note_skip("入力欄を開いた後に同意が変わったため記録しませんでした");
            return;
        }
        match self.session.conversion_feedback(commit) {
            Some((reading, text, original)) => {
                alpha_feedback::enqueue(consent.clone(), reading, text, original)
            }
            None => alpha_feedback::note_skip(
                "変換を伴わない確定(ひらがなのまま・予測候補・クラウド候補など)のため記録しませんでした",
            ),
        }
    }

    pub fn key_of(code: i32) -> Option<Key> {
        Some(match code {
            KEY_BACKSPACE => Key::Backspace,
            KEY_ENTER => Key::Enter,
            KEY_SPACE => Key::Space,
            KEY_LEFT => Key::Left,
            KEY_RIGHT => Key::Right,
            KEY_ESCAPE => Key::Escape,
            KEY_KANA_VARIANT => Key::KanaVariant,
            KEY_KANA_SMALL => Key::KanaForm(KanaForm::Small),
            KEY_KANA_VOICED => Key::KanaForm(KanaForm::Voiced),
            KEY_KANA_SEMI_VOICED => Key::KanaForm(KanaForm::SemiVoiced),
            KEY_HALF_SPACE => Key::HalfSpace,
            KEY_UP => Key::Up,
            KEY_DOWN => Key::Down,
            KEY_DELETE => Key::Delete,
            KEY_TAB => Key::Tab,
            KEY_HOME => Key::Home,
            KEY_END => Key::End,
            KEY_PAGE_UP => Key::PageUp,
            KEY_PAGE_DOWN => Key::PageDown,
            KEY_SHRINK_SEGMENT => Key::ShrinkSegment,
            KEY_EXTEND_SEGMENT => Key::ExtendSegment,
            KEY_TO_HIRAGANA => Key::ToHiragana,
            KEY_TO_KATAKANA => Key::ToKatakana,
            KEY_TO_HALF_KATAKANA => Key::ToHalfKatakana,
            KEY_TO_FULL_ASCII => Key::ToFullAscii,
            KEY_TO_HALF_ASCII => Key::ToHalfAscii,
            c if c >= 0 && c & SHIFTED != 0 => {
                Key::ShiftedLetter(char::from_u32((c & !SHIFTED) as u32)?)
            }
            c if c >= 0 => Key::Char(char::from_u32(c as u32)?),
            _ => return None,
        })
    }

    /// Handles a key; `None` when the app should get it.
    pub fn key(&mut self, code: i32) -> Option<String> {
        let conv = converter()?;
        let conv = &*conv;
        if code == KEY_EXPAND {
            return self
                .session
                .expand_predictions(conv)
                .then(|| self.snapshot());
        }
        let key = Self::key_of(code)?;
        let typing = matches!(key, Key::Char(_) | Key::ShiftedLetter(_));
        if !self.session.is_active() && !typing && !matches!(key, Key::Space | Key::HalfSpace) {
            return None;
        }
        // With the list open, digits pick candidates on the desktop; on the
        // number row they type digits.
        let listed = self.session.candidate_list_kind() == Some(ListKind::Conversion);
        if listed && matches!(key, Key::Char(c) if c.is_ascii_digit()) {
            // The commit text stays queued for the snapshot.
            self.session.commit_all(Some(conv));
            self.session.handle(conv, key);
            return Some(self.snapshot());
        }
        if !self.session.handle(conv, key) {
            return None;
        }
        if key != Key::Space {
            self.cloud.clear();
        }
        // A touch keyboard shows the candidates as soon as it converts.
        self.session.open_candidates(conv);
        Some(self.snapshot())
    }

    pub fn symbol(&mut self, ch: char) -> Option<String> {
        let conv = converter()?;
        self.session.handle_symbol(conv.as_ref(), ch).then(|| {
            self.cloud.clear();
            self.snapshot()
        })
    }

    pub fn select(&mut self, index: usize) -> String {
        if let Some(text) = self.typed.get(index).cloned() {
            self.session.commit_as(&text);
            return self.snapshot();
        }
        let index = index - self.typed.len();
        if let Some(text) = self.flick_variants.get(index).cloned() {
            self.session.commit_as(&text);
            return self.snapshot();
        }
        let index = index - self.flick_variants.len();
        if let Some(text) = self.cloud.get(index).cloned() {
            if !self.private_field {
                self.session.commit_as(&text);
            }
            return self.snapshot();
        }
        let Some(&index) = self.listed.get(index - self.cloud.len()) else {
            return self.snapshot();
        };
        if let Some(conv) = converter() {
            self.session.select_candidate(conv.as_ref(), index);
            self.session.open_candidates(conv.as_ref());
        }
        self.snapshot()
    }

    /// What `typed` holds for the current state: nothing while converting
    /// or idle, else the preedit and (if it differs) the reading.
    fn typed_items(&self) -> Vec<String> {
        if self.session.is_converting() || !self.session.is_active() {
            return Vec::new();
        }
        let shown = self.session.preedit().text;
        if shown.is_empty() {
            return Vec::new();
        }
        let mut items = vec![shown];
        if let Some((reading, _)) = self.session.live_request()
            && !items.contains(&reading)
            && !reading.is_empty()
        {
            items.push(reading);
        }
        items
    }

    pub fn commit_all(&mut self) -> String {
        let conv = converter();
        self.session.commit_all(
            conv.as_deref()
                .map(|c| c as &dyn sweet_engine::ConverterApi),
        );
        self.snapshot()
    }

    /// Restores an idle composition after the editor verified the commit.
    pub fn undo_commit(&mut self, text: &str) -> Option<String> {
        self.take_back(text, Key::UndoCommit)
    }

    /// Whether Backspace should take back the last commit and delete its
    /// last key (とーkん typed as to-kn): see `Session::backspace_reopens`.
    pub fn backspace_reopens(&self) -> bool {
        !self.private_field && self.session.backspace_reopens()
    }

    /// Backspace on such a commit, after the editor verified it.
    pub fn reopen_commit(&mut self, text: &str) -> Option<String> {
        if !self.backspace_reopens() {
            return None;
        }
        self.take_back(text, Key::ReopenCommit)
    }

    fn take_back(&mut self, text: &str, key: Key) -> Option<String> {
        if self.private_field || self.session.undoable_commit() != Some(text) {
            return None;
        }
        let conv = converter()?;
        if !self.session.handle(conv.as_ref(), key) {
            return None;
        }
        self.session.take_undo();
        Some(self.snapshot())
    }

    pub fn reset(&mut self) {
        self.session.reset();
        self.session.take_commit();
        self.session.set_left_context("");
        self.typed.clear();
        self.cloud.clear();
        self.listed.clear();
        self.flick_alts.clear();
        self.flick_variants.clear();
        self.flick_cached_for = None;
    }

    /// Reads the settings file again (the settings screen wrote it).
    pub fn reload_options(&mut self) {
        self.session.options = refresh_converter_with_options().unwrap_or_else(paths::load_options);
        self.set_private(self.private_field);
    }

    /// The live conversion to refine in the background, when the model is
    /// loaded: (reading, left context).
    pub fn live_request(&self) -> Option<(String, String)> {
        if !ai_allowed() {
            return None;
        }
        converter().filter(|c| c.has_reranker())?;
        self.session.live_request()
    }

    /// Whether gentle flick correction may add candidates.
    pub fn set_flick_correction(&mut self, on: bool) {
        self.flick_correction = on;
        if !on {
            self.flick_variants.clear();
            self.flick_cached_for = None;
        }
    }

    /// Records the per-position flick alternatives from the Java side:
    /// segments separated by `;`, one per hiragana position of the reading
    /// in typing order, each holding the alternative kana characters (possibly
    /// empty). Alignment is validated against the reading when variants
    /// are built; a mismatch simply yields no variants.
    pub fn set_flick_alts(&mut self, desc: &str) {
        self.flick_alts = desc
            .split(';')
            .map(|segment| segment.chars().collect())
            .collect();
        self.flick_cached_for = None;
    }

    /// Builds variant candidates from the flick alternatives: substitute
    /// one kana at one position, convert with the dictionary, and keep the
    /// surface only when its cost is within a gentle margin of the
    /// original reading's best conversion. The original candidates are
    /// never replaced or reordered by this.
    fn refresh_flick_variants(&mut self) {
        if !self.flick_correction || self.private_field {
            self.flick_variants.clear();
            return;
        }
        let Some((reading, _)) = self.session.live_request() else {
            return;
        };
        let mut key = format!("{reading}\u{1}");
        for alts in &self.flick_alts {
            key.extend(alts.iter());
            key.push(';');
        }
        if self.flick_cached_for.as_deref() == Some(&key) {
            return;
        }
        self.flick_cached_for = Some(key);
        self.flick_variants.clear();
        let chars: Vec<char> = reading.chars().collect();
        if chars.is_empty() || chars.len() != self.flick_alts.len() {
            return;
        }
        let Some(conv) = converter() else {
            return;
        };
        let original_cost = conv.convert(&reading, &[], 1).first().map(|c| c.cost);
        for (pos, alts) in self.flick_alts.iter().enumerate() {
            for &alt in alts {
                if alt == chars[pos] || self.flick_variants.len() >= 6 {
                    continue;
                }
                let mut variant: Vec<char> = chars.clone();
                variant[pos] = alt;
                let variant: String = variant.into_iter().collect();
                let Some(best) = conv.convert(&variant, &[], 1).into_iter().next() else {
                    continue;
                };
                // Gentle gate: only surfaces whose dictionary cost is close
                // to the original reading's best are offered. A wrong flick
                // usually converts much cheaper than the mistyped reading;
                // unrelated substitutions cost far more and are dropped.
                if let Some(orig) = original_cost {
                    if best.cost > orig + 6000 {
                        continue;
                    }
                }
                let surface = best.surface();
                if !surface.is_empty() && !self.flick_variants.contains(&surface) {
                    self.flick_variants.push(surface);
                }
            }
        }
    }

    pub fn cloud_reading(&self) -> Option<String> {
        if self.private_field || self.session.options.private_mode {
            return None;
        }
        self.session.simeji_reading()
    }

    pub fn apply_cloud(&mut self, reading: &str, items: &str) -> Option<String> {
        if self.cloud_reading().as_deref() != Some(reading) {
            return None;
        }
        self.cloud.clear();
        for item in items.split(ITEM).take(24) {
            // The same check as desktop cloud candidates, for every source.
            if sweet_engine::simeji::acceptable(item) && !self.cloud.iter().any(|word| word == item)
            {
                self.cloud.push(item.to_owned());
            }
        }
        Some(self.snapshot())
    }

    pub fn live_commit_request(&self) -> Option<(String, String)> {
        converter().filter(|c| c.has_reranker())?;
        self.session.live_commit_request()
    }

    /// Commits the result only for the same reading and editor context.
    pub fn commit_refined_live(
        &mut self,
        reading: &str,
        left: &str,
        surface: &str,
    ) -> Option<String> {
        let (current, context) = self.session.live_commit_request()?;
        if current != reading || context != left || surface.is_empty() {
            return None;
        }
        self.session.commit_as(surface);
        Some(self.snapshot())
    }

    /// Shows the refined live conversion if the reading is still the one
    /// typed; `None` when nothing changed.
    pub fn apply_live(&mut self, reading: &str, surface: &str) -> Option<String> {
        self.session
            .apply_live(reading, surface)
            .then(|| self.snapshot())
    }

    /// Whether a conversion is shown (Space picks the next candidate).
    pub fn converting(&self) -> bool {
        self.session.candidate_list_kind() == Some(ListKind::Conversion)
    }

    pub fn set_left_context(&mut self, text: &str) {
        self.session.set_left_context(text);
    }

    /// The state for the Java side, fields joined by U+001F: commit text,
    /// preedit, caret, spans, candidate kind, selected candidate, then the
    /// candidates joined by U+001E and a flag for an undoable commit.
    /// While typing, the candidates start with
    /// the text as shown and its reading. Offsets are UTF-16 units; spans are
    /// `start,end,attr` joined by `;` (attr 0 input, 1 converted, 2
    /// focused); kind is 0 for conversion and 1 for predictions; the
    /// selected candidate is -1 for predictions.
    pub fn snapshot(&mut self) -> String {
        let commit = self.session.take_commit();
        if !commit.is_empty() {
            self.report_feedback(&commit);
        }
        let undoable =
            !self.private_field && self.session.undoable_commit() == Some(commit.as_str());
        if !self.cloud.is_empty() && (!commit.is_empty() || self.cloud_reading().is_none()) {
            self.cloud.clear();
        }
        if !commit.is_empty() {
            self.flick_alts.clear();
            self.flick_variants.clear();
            self.flick_cached_for = None;
        }
        self.refresh_flick_variants();
        self.typed = self.typed_items();
        let p = self.session.preedit();
        let u16_at = |byte: usize| p.text[..byte.min(p.text.len())].encode_utf16().count();
        let (kind, selected, session_items) = match self.session.candidates() {
            Some(list) => match list.kind {
                ListKind::Conversion => (0u8, Some(list.selected), list.items),
                ListKind::Suggestion => (1u8, None, list.items),
            },
            None => (1u8, None, Vec::new()),
        };
        self.listed.clear();
        self.listed.extend((0..session_items.len()).filter(|&i| {
            !self.typed.contains(&session_items[i])
                && !self.flick_variants.contains(&session_items[i])
                && !self.cloud.contains(&session_items[i])
        }));
        self.cloud.retain(|item| !self.typed.contains(item) && !self.flick_variants.contains(item));
        let items: Vec<&String> = self
            .typed
            .iter()
            .chain(&self.flick_variants)
            .chain(&self.cloud)
            .chain(self.listed.iter().map(|&i| &session_items[i]))
            .collect();
        let selected = selected
            .and_then(|index| session_items.get(index))
            .and_then(|item| items.iter().position(|shown| *shown == item))
            .map_or(-1, |index| index as i64);
        let push_clean = |out: &mut String, s: &str| {
            if !s.contains([FIELD, ITEM]) {
                out.push_str(s);
            } else {
                for ch in s.chars() {
                    if ch != FIELD && ch != ITEM {
                        out.push(ch);
                    }
                }
            }
        };
        use std::fmt::Write as _;
        let mut out = String::with_capacity(commit.len() + p.text.len() + items.len() * 12 + 32);
        push_clean(&mut out, &commit);
        out.push(FIELD);
        push_clean(&mut out, &p.text);
        out.push(FIELD);
        let _ = write!(out, "{}", u16_at(p.caret));
        out.push(FIELD);
        for (idx, &(a, b, attr)) in p.spans.iter().enumerate() {
            if idx > 0 {
                out.push(';');
            }
            let attr = match attr {
                SpanAttr::Input => 0u8,
                SpanAttr::Converted => 1u8,
                SpanAttr::Focused => 2u8,
            };
            let _ = write!(out, "{},{},{attr}", u16_at(a), u16_at(b));
        }
        let _ = write!(out, "{FIELD}{kind}{FIELD}{selected}{FIELD}");
        for (idx, item) in items.iter().enumerate() {
            if idx > 0 {
                out.push(ITEM);
            }
            push_clean(&mut out, item);
        }
        let _ = write!(out, "{FIELD}{}", u8::from(undoable));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_candidates_follow_the_current_public_reading() {
        let dict = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/system.dict"
        ));
        if !dict.exists() {
            return;
        }
        let dir = std::env::temp_dir().join("sweet-android-test");
        assert!(init(dict, dir.to_str().unwrap()));
        let mut context = Context::new();
        context.session.options.live_conversion = false;
        context.session.options.suggestions = false;
        for ch in "kao".chars() {
            context.key(ch as i32).unwrap();
        }
        assert_eq!(context.cloud_reading().as_deref(), Some("かお"));
        assert!(context.apply_cloud("かおう", "(^^)").is_none());
        // Duplicates and words with hidden characters (U+202E, U+FEFF) are dropped.
        let snapshot = context
            .apply_cloud("かお", "(^^)\u{1e}(^^)\u{1e}\u{202e}(^^)\u{1e}\u{feff}")
            .unwrap();
        assert_eq!(snapshot.split(FIELD).nth(6), Some("かお\u{1e}(^^)"));

        let snapshot = context.key(KEY_EXPAND).unwrap();
        let fields: Vec<_> = snapshot.split(FIELD).collect();
        let items: Vec<_> = fields[6].split(ITEM).collect();
        assert_eq!(fields[4], "0");
        assert_eq!(items[0], "(^^)");
        let selected: usize = fields[5].parse().unwrap();
        assert_eq!(items[selected], fields[1]);

        // A request can finish after the normal candidate list opens.
        let snapshot = context.apply_cloud("かお", "(・ω・)").unwrap();
        assert_eq!(
            snapshot.split(FIELD).nth(6).unwrap().split(ITEM).next(),
            Some("(・ω・)")
        );
        let snapshot = context.key(KEY_SPACE).unwrap();
        assert!(snapshot.split(FIELD).nth(6).unwrap().contains("(・ω・)"));
        let snapshot = context.select(0);
        assert_eq!(snapshot.split(FIELD).next(), Some("(・ω・)"));
        for ch in "かお".chars() {
            context.key(ch as i32).unwrap();
        }
        context.apply_cloud("かお", "(^^)").unwrap();
        let snapshot = context.key('う' as i32).unwrap();
        assert!(!snapshot.contains("(^^)"));
        context.session.options.private_fields = false;
        context.set_private(true);
        assert!(context.cloud_reading().is_none());
        assert!(context.apply_cloud("かおう", "(^^)").is_none());
    }

    #[test]
    fn key_codes_map_to_keys() {
        assert_eq!(Context::key_of('a' as i32), Some(Key::Char('a')));
        assert_eq!(
            Context::key_of('G' as i32 | SHIFTED),
            Some(Key::ShiftedLetter('G'))
        );
        assert_eq!(Context::key_of(KEY_SPACE), Some(Key::Space));
        assert_eq!(Context::key_of(KEY_HALF_SPACE), Some(Key::HalfSpace));
        assert_eq!(Context::key_of(KEY_KANA_VARIANT), Some(Key::KanaVariant));
        assert_eq!(Context::key_of(KEY_UP), Some(Key::Up));
        assert_eq!(Context::key_of(KEY_DOWN), Some(Key::Down));
        assert_eq!(Context::key_of(KEY_DELETE), Some(Key::Delete));
        assert_eq!(Context::key_of(KEY_TAB), Some(Key::Tab));
        assert_eq!(Context::key_of(KEY_HOME), Some(Key::Home));
        assert_eq!(Context::key_of(KEY_END), Some(Key::End));
        assert_eq!(Context::key_of(KEY_PAGE_UP), Some(Key::PageUp));
        assert_eq!(Context::key_of(KEY_PAGE_DOWN), Some(Key::PageDown));
        assert_eq!(
            Context::key_of(KEY_SHRINK_SEGMENT),
            Some(Key::ShrinkSegment)
        );
        assert_eq!(
            Context::key_of(KEY_EXTEND_SEGMENT),
            Some(Key::ExtendSegment)
        );
        assert_eq!(Context::key_of(KEY_TO_HIRAGANA), Some(Key::ToHiragana));
        assert_eq!(Context::key_of(KEY_TO_KATAKANA), Some(Key::ToKatakana));
        assert_eq!(
            Context::key_of(KEY_TO_HALF_KATAKANA),
            Some(Key::ToHalfKatakana)
        );
        assert_eq!(Context::key_of(KEY_TO_FULL_ASCII), Some(Key::ToFullAscii));
        assert_eq!(Context::key_of(KEY_TO_HALF_ASCII), Some(Key::ToHalfAscii));
        assert_eq!(Context::key_of(-100), None);
    }

    #[test]
    fn hardware_keyboard_conversion_and_transliteration_keys() {
        let dict = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/system.dict"
        ));
        if !dict.exists() {
            return;
        }
        let dir = std::env::temp_dir().join("sweet-android-test");
        assert!(init(dict, dir.to_str().unwrap()));
        let mut c = Context::new();
        c.session.options.live_conversion = false;
        c.session.options.suggestions = false;

        // While idle, navigation and transliteration keys pass through to the app.
        for key in [
            KEY_UP,
            KEY_DOWN,
            KEY_DELETE,
            KEY_TAB,
            KEY_HOME,
            KEY_END,
            KEY_PAGE_UP,
            KEY_PAGE_DOWN,
            KEY_SHRINK_SEGMENT,
            KEY_EXTEND_SEGMENT,
            KEY_TO_HIRAGANA,
            KEY_TO_KATAKANA,
            KEY_TO_HALF_KATAKANA,
            KEY_TO_FULL_ASCII,
            KEY_TO_HALF_ASCII,
        ] {
            assert_eq!(c.key(key), None, "idle key {key} should pass through");
        }

        // F6..F10 transliterate the current reading.
        for ch in "kanji".chars() {
            c.key(ch as i32).unwrap();
        }
        let kata = c.key(KEY_TO_KATAKANA).unwrap();
        assert_eq!(kata.split(FIELD).nth(1), Some("カンジ"));
        let half_kata = c.key(KEY_TO_HALF_KATAKANA).unwrap();
        assert_eq!(half_kata.split(FIELD).nth(1), Some("ｶﾝｼﾞ"));
        let full_ascii = c.key(KEY_TO_FULL_ASCII).unwrap();
        assert_eq!(full_ascii.split(FIELD).nth(1), Some("ｋａｎｊｉ"));
        let half_ascii = c.key(KEY_TO_HALF_ASCII).unwrap();
        assert_eq!(half_ascii.split(FIELD).nth(1), Some("kanji"));
        let hira = c.key(KEY_TO_HIRAGANA).unwrap();
        assert_eq!(hira.split(FIELD).nth(1), Some("かんじ"));
        let done = c.key(KEY_ENTER).unwrap();
        assert_eq!(done.split(FIELD).next(), Some("かんじ"));

        // Down / Up navigate conversion candidates.
        for ch in "kanji".chars() {
            c.key(ch as i32).unwrap();
        }
        let first = c.key(KEY_SPACE).unwrap();
        let first_sel: usize = first.split(FIELD).nth(5).unwrap().parse().unwrap();
        let second = c.key(KEY_DOWN).unwrap();
        let second_sel: usize = second.split(FIELD).nth(5).unwrap().parse().unwrap();
        assert_ne!(first_sel, second_sel);
        let back = c.key(KEY_UP).unwrap();
        let back_sel: usize = back.split(FIELD).nth(5).unwrap().parse().unwrap();
        assert_eq!(back_sel, first_sel);
        c.key(KEY_ESCAPE).unwrap();
    }

    #[test]
    fn flick_kana_stays_in_the_reading_and_can_be_edited() {
        let dict = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/system.dict"
        ));
        if !dict.exists() {
            return;
        }
        let dir = std::env::temp_dir().join("sweet-android-test");
        assert!(init(dict, dir.to_str().unwrap()));
        let mut c = Context::new();
        c.session.options.live_conversion = false;
        c.session.options.suggestions = false;
        c.session.options.halfwidth_space = false;
        let idle_space = c.key(KEY_SPACE).unwrap();
        assert_eq!(idle_space.split(FIELD).next(), Some("\u{3000}"));
        let shifted_space = c.key(KEY_HALF_SPACE).unwrap();
        assert_eq!(shifted_space.split(FIELD).next(), Some(" "));
        c.session.options.halfwidth_space = true;
        let idle_space = c.key(KEY_SPACE).unwrap();
        assert_eq!(idle_space.split(FIELD).next(), Some(" "));
        assert_eq!(c.key(KEY_KANA_VARIANT), None);
        assert_eq!(c.key(KEY_KANA_SMALL), None);
        for kana in "かつはう".chars() {
            c.key(kana as i32).unwrap();
        }
        let state = c.key(KEY_BACKSPACE).unwrap();
        assert_eq!(state.split(FIELD).nth(1), Some("かつは"));
        for expected in ["かつば", "かつぱ", "かつは"] {
            let state = c.key(KEY_KANA_VARIANT).unwrap();
            assert_eq!(state.split(FIELD).nth(1), Some(expected));
        }
        for (key, expected) in [
            (KEY_KANA_SEMI_VOICED, "かつぱ"),
            (KEY_KANA_VOICED, "かつば"),
            (KEY_KANA_VARIANT, "かつぱ"),
            (KEY_KANA_VARIANT, "かつは"),
        ] {
            let state = c.key(key).unwrap();
            assert_eq!(state.split(FIELD).nth(1), Some(expected));
        }
        assert_eq!(c.key(KEY_KANA_SMALL), None);
        c.key(KEY_LEFT).unwrap();
        assert_eq!(c.key(KEY_KANA_SEMI_VOICED), None);
        let voiced = c.key(KEY_KANA_VOICED).unwrap();
        assert_eq!(voiced.split(FIELD).nth(1), Some("かづは"));
        let state = c.key(KEY_KANA_SMALL).unwrap();
        assert_eq!(
            state.split(FIELD).take(3).collect::<Vec<_>>(),
            ["", "かっは", "2"]
        );
        c.key(KEY_RIGHT).unwrap();
        c.key(KEY_BACKSPACE).unwrap();
        c.key('こ' as i32).unwrap();
        let state = c.key('う' as i32).unwrap();
        assert_eq!(state.split(FIELD).nth(1), Some("かっこう"));
        let state = c.key(KEY_SPACE).unwrap();
        let fields: Vec<_> = state.split(FIELD).collect();
        assert_eq!(fields[4], "0");
        assert!(!fields[6].is_empty());
        assert_eq!(c.key(KEY_KANA_VARIANT), None);
        assert_eq!(c.key(KEY_KANA_VOICED), None);
        let state = c.key(KEY_ENTER).unwrap();
        assert_eq!(state.split(FIELD).next(), Some(fields[1]));

        c.key('ゔ' as i32).unwrap();
        let small = c.key(KEY_KANA_SMALL).unwrap();
        assert_eq!(small.split(FIELD).nth(1), Some("ぅ"));
        c.key('ぢ' as i32).unwrap();
        assert_eq!(c.key(KEY_KANA_SMALL), None);
        assert_eq!(c.snapshot().split(FIELD).nth(1), Some("ぅぢ"));
        c.key(KEY_ESCAPE).unwrap();

        c.session.options.suggestions = true;
        c.set_left_context("シオン");
        for kana in "なかぐろ".chars() {
            c.key(kana as i32).unwrap();
        }
        let state = c.snapshot();
        let items = state.split(FIELD).nth(6).unwrap();
        let halfwidth_dot = items.split(ITEM).position(|item| item == "･").unwrap();
        assert_eq!(c.select(halfwidth_dot).split(FIELD).next(), Some("･"));
    }

    #[test]
    fn types_and_commits_with_the_dictionary() {
        let dict = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/system.dict"
        ));
        if !dict.exists() {
            return;
        }
        let dir = std::env::temp_dir().join("sweet-android-test");
        assert!(init(dict, dir.to_str().unwrap()));
        let mut c = Context::new();
        c.session.options.live_conversion = false;
        c.session.options.suggestions = false;
        c.session.options.undo_commit = true;
        let mut last = String::new();
        for ch in "kana".chars() {
            last = c.key(ch as i32).unwrap();
        }
        let fields: Vec<&str> = last.split(FIELD).collect();
        assert_eq!(fields[..3], ["", "かな", "2"]);
        let done = c.key(KEY_ENTER).unwrap();
        assert!(done.starts_with("かな\u{1f}\u{1f}0"));
        assert_eq!(done.split(FIELD).nth(7), Some("1"));
        assert!(c.undo_commit("別の文字").is_none());
        let restored = c.undo_commit("かな").unwrap();
        assert_eq!(
            restored.split(FIELD).take(3).collect::<Vec<_>>(),
            ["", "かな", "2"]
        );
        assert!(c.undo_commit("かな").is_none());
        c.reset();
        // Backspace right after committing とーkん (トークン typed as to-kn)
        // edits the reading again without its last key.
        for ch in "to-kn".chars() {
            c.key(ch as i32);
        }
        c.key(KEY_ENTER);
        assert!(c.backspace_reopens());
        let reopened = c.reopen_commit("とーkん").unwrap();
        assert_eq!(reopened.split(FIELD).nth(1), Some("とーk"));
        let completed = c.key('u' as i32).unwrap();
        assert_eq!(completed.split(FIELD).nth(1), Some("とーく"));
        c.reset();
        // Space converts and shows the candidates at once; a digit then
        // commits and types the digit.
        for ch in "kisya".chars() {
            c.key(ch as i32);
        }
        let shown = c.key(KEY_SPACE).unwrap();
        let fields: Vec<&str> = shown.split(FIELD).collect();
        assert_eq!(fields[4], "0");
        assert!(fields[6].split(ITEM).count() > 1, "{shown}");
        let typed = c.key('1' as i32).unwrap();
        let fields: Vec<&str> = typed.split(FIELD).collect();
        assert!(!fields[0].is_empty() && fields[1] == "1", "{typed}");
        c.reset();
        // Nothing to compose: the app gets Enter.
        assert_eq!(c.key(KEY_ENTER), None);
        // While typing, the text as shown and its reading come first and
        // commit as they are.
        c.session.options.live_conversion = true;
        for ch in "kawaii".chars() {
            c.key(ch as i32);
        }
        let typing = c.snapshot();
        let fields: Vec<&str> = typing.split(FIELD).collect();
        let items: Vec<&str> = fields[6].split(ITEM).collect();
        assert_eq!(items[0], fields[1], "{typing}");
        assert_eq!(items[1], "かわいい", "{typing}");
        let done = c.select(1);
        assert!(done.starts_with("かわいい\u{1f}\u{1f}0"), "{done}");
        assert_eq!(done.split(FIELD).nth(7), Some("1"));
        assert!(c.undo_commit("かわいい").is_some());
        c.reset();

        for ch in "kikai".chars() {
            c.key(ch as i32);
        }
        c.key(KEY_SPACE).unwrap();
        let done = c.select(0);
        let fields: Vec<_> = done.split(FIELD).collect();
        assert_eq!(fields[7], "1", "{done}");
        c.set_private(true);
        assert!(c.undo_commit(fields[0]).is_none());
        c.set_private(false);
        let restored = c.undo_commit(fields[0]).unwrap();
        assert_eq!(restored.split(FIELD).nth(1), Some("きかい"));
        c.reset();

        for ch in "kana".chars() {
            c.key(ch as i32);
        }
        c.key(KEY_ENTER).unwrap();
        c.reset();
        assert!(c.undo_commit("かな").is_none());
    }

    #[test]
    fn confirms_neural_result_for_the_current_reading() {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data");
        let Ok(dict) = Dictionary::open(data.join("system.dict")) else {
            return;
        };
        let mut conv = Converter::new(dict);
        let model = sweet_zenz::Zenz::load(data.join("zenz-v3.1-xsmall.swz")).ok();
        let has_model = model.is_some();
        if let Some(model) = model {
            conv = conv.with_reranker(Box::new(sweet_zenz::ZenzReranker::new(model)));
        }
        let mut ctx = Context::new();
        ctx.session.options = sweet_engine::Options::default();
        ctx.session.set_left_context("資料を探しています。");
        for ch in "kinounokaiginoshiryou".chars() {
            ctx.session.handle(&conv, Key::Char(ch));
        }
        let (reading, left) = ctx.session.live_commit_request().unwrap();
        assert_eq!(reading, "きのうのかいぎのしりょう");
        let surface = if has_model {
            conv.refine_live(&reading, &left).unwrap()
        } else {
            "昨日の会議の資料".into()
        };
        assert_ne!(ctx.session.preedit().text, surface);
        assert!(
            ctx.commit_refined_live(&reading, "別の文脈", &surface)
                .is_none()
        );
        let snapshot = ctx.commit_refined_live(&reading, &left, &surface).unwrap();
        assert_eq!(snapshot.split(FIELD).next(), Some("昨日の会議の資料"));
        assert_eq!(snapshot.split(FIELD).nth(7), Some("1"));
        assert!(ctx.commit_refined_live(&reading, &left, &surface).is_none());

        for ch in "kouen".chars() {
            ctx.session.handle(&conv, Key::Char(ch));
        }
        assert_eq!(ctx.session.live_request().unwrap().0, "こうえ");
        assert_eq!(ctx.session.live_commit_request().unwrap().0, "こうえん");
        ctx.session.handle(&conv, Key::Space);
        assert!(ctx.session.live_commit_request().is_none());

        ctx.reset();
        for ch in "kouen".chars() {
            ctx.session.handle(&conv, Key::Char(ch));
        }
        let (preview, _) = ctx.session.live_request().unwrap();
        let (reading, left) = ctx.session.live_commit_request().unwrap();
        assert!(ctx.commit_refined_live(&preview, &left, "公演").is_none());
        let snapshot = ctx.commit_refined_live(&reading, &left, "公演").unwrap();
        assert_eq!(snapshot.split(FIELD).next(), Some("公演"));
    }

    #[test]
    fn nazuna_trigger_and_override_logic() {
        // Close top-2 costs trigger; a clear lattice winner does not.
        assert!(needs_nazuna(&[1000, 1500], 0));
        assert!(!needs_nazuna(&[1000, 9000], 0));
        // Inner disagreement always triggers.
        assert!(needs_nazuna(&[1000, 9000, 9500], 2));
        assert!(!needs_nazuna(&[1000], 0));
        // Override only on a clear Nazuna win over the inner pick.
        assert_eq!(nazuna_override(&[-5.0, -1.0, -9.0], 0), Some(1));
        assert_eq!(nazuna_override(&[-1.2, -1.0, -9.0], 0), None);
        assert_eq!(nazuna_override(&[-1.0, -5.0], 0), None);
        assert_eq!(nazuna_override(&[-5.0, -1.0], 1), None);
    }

    struct StubPick(usize);

    impl Reranker for StubPick {
        fn choose(
            &self,
            _reading: &str,
            _left_context: &str,
            _candidates: &[Conversion],
        ) -> Option<usize> {
            Some(self.0)
        }
    }

    fn fabricated(surface: &str, cost: i32) -> Conversion {
        Conversion {
            segments: vec![sweet_engine::Segment {
                reading: "はし".to_string(),
                surface: surface.to_string(),
                words: vec![sweet_engine::Word {
                    reading: "はし".to_string(),
                    surface: surface.to_string(),
                    lid: 0,
                    rid: 0,
                    cost,
                    learned: false,
                    user: false,
                }],
            }],
            cost,
        }
    }

    /// End-to-end: Nazuna as post-check over a stub inner reranker.
    /// Runs only when the real model files are provided (CI downloads them).
    #[test]
    fn nazuna_postcheck_overrides_on_low_confidence() {
        let (Ok(gguf), Ok(tok)) = (
            std::env::var("SWEET_NAZUNA_GGUF"),
            std::env::var("SWEET_NAZUNA_TOKENIZER"),
        ) else {
            return;
        };
        let scorer = Arc::new(sweet_nazuna::NazunaScorer::load(gguf, tok).unwrap());
        let composite = CompositeReranker {
            inner: Some(Box::new(StubPick(0))),
            nazuna: Some(scorer),
            // Debug builds are far slower than release; widen the deadline
            // so this test exercises the pick logic, not the timeout.
            deadline_ms: 60_000,
        };
        let candidates = vec![
            fabricated("橋", 1000),
            fabricated("箸", 1500),
            fabricated("端", 5000),
        ];
        // Dining context + close top-2 costs: low confidence -> Nazuna wins.
        assert_eq!(
            composite.choose("はし", "お腹が空いたので、ご飯を食べるために必要なのは", &candidates),
            Some(1)
        );
        // River context: Nazuna agrees with the lattice top (no override).
        assert_eq!(
            composite.choose("はし", "向こう岸へ行きたい。川を渡るために必要なのは", &candidates),
            Some(0)
        );
        // Clear lattice winner: Nazuna is not consulted at all, even in a
        // dining context.
        let clear = vec![
            fabricated("橋", 1000),
            fabricated("箸", 9000),
            fabricated("端", 9500),
        ];
        assert_eq!(
            composite.choose("はし", "お腹が空いたので、ご飯を食べるために必要なのは", &clear),
            Some(0)
        );
    }

    #[test]
    fn thermal_gate_blocks_refinement() {
        set_thermal_throttled(true);
        assert!(!ai_allowed());
        assert!(refine("きょう", "").is_none());
        set_thermal_throttled(false);
        assert!(ai_allowed());
    }

    #[test]
    fn flick_alt_description_parses_per_position() {
        let mut context = Context::new();
        context.set_flick_alts("ぐ;ほ;ぽ");
        assert_eq!(
            context.flick_alts,
            vec![vec!['ぐ'], vec!['ほ'], vec!['ぽ']]
        );
        context.set_flick_alts(";う;");
        assert_eq!(context.flick_alts, vec![vec![], vec!['う'], vec![]]);
    }

    #[test]
    fn flick_variants_add_but_never_replace_candidates() {
        let dict = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../data/system.dict"
        ));
        if !dict.exists() {
            return;
        }
        let dir = std::env::temp_dir().join("sweet-android-flick-test");
        assert!(init(dict, dir.to_str().unwrap()));
        let mut context = Context::new();
        context.set_flick_correction(true);
        for ch in "kao".chars() {
            context.key(ch as i32).unwrap();
        }
        // Near-flick: お typed, う nearly flicked (same key's other direction).
        context.set_flick_alts(";う");
        let snapshot = context.snapshot();
        assert!(
            !context.flick_variants.is_empty(),
            "variant of かう should be offered: snapshot={snapshot:?}"
        );
        let items = snapshot.split(FIELD).nth(6).unwrap_or("").to_string();
        for variant in &context.flick_variants {
            assert!(items.contains(variant), "variant {variant} shown");
        }
        // The original reading (かお) and its live conversion (顔) are still
        // offered, and every variant comes after them: nothing replaced.
        let pos = |needle: &str| items.split(ITEM).position(|i| i == needle);
        assert_eq!(pos("顔"), Some(0), "live surface first: {items}");
        assert_eq!(pos("かお"), Some(1), "typed reading second: {items}");
        for variant in &context.flick_variants {
            assert!(pos(variant).unwrap() > 1, "variant after originals: {items}");
        }
        // Misaligned alternatives (2 positions for a 2-kana reading after
        // one more kana is typed) yield no variants.
        context.set_flick_alts("あ;い;う");
        let _ = context.snapshot();
        assert!(context.flick_variants.is_empty());
        context.set_flick_correction(false);
        let _ = context.snapshot();
        assert!(context.flick_variants.is_empty());
    }
}
