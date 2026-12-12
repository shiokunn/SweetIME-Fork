//! Prototype scorer for Nazuna (KazumaNaka/nazuna), an on-device Japanese
//! IME bidirectional context *reranker* — as opposed to zenz, which is a
//! neural kana-kanji *converter*.
//!
//! Nazuna scores a finite candidate list by conditional log-probability,
//! `score(c) = log P(c + right | BOS, style, left)`, exactly as described
//! in its model card. The left prefix is evaluated once and shared across
//! candidates through a cloned KV cache; each candidate then branches.
//!
//! Tokenization is SentencePiece Unigram (16k pieces for xsmall), *not*
//! the 6k BPE used by zenz: this crate loads the Hugging Face
//! `tokenizer.json` vocab/scores and does Viterbi segmentation itself.
//! The normalizer mirrors the tokenizer.json rules (prepend `▁`, spaces
//! become `▁`); BOS (`<s>`) is prepended by the post-processor.
//!
//! Verified against the real `nazuna-xsmall-q8_0.gguf` in tests that run
//! only when `SWEET_NAZUNA_GGUF`/`SWEET_NAZUNA_TOKENIZER` point at local
//! files. Since the Nazuna integration, the Android IME loads this scorer
//! as a low-confidence post-reranker behind zenz (see
//! `CompositeReranker` in `crates/android`).

use std::collections::HashMap;
use std::path::Path;

use sweet_zenz::Model;

/// Style tags from the Nazuna model card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// `[表記:標準]` — balanced modern spelling.
    Standard,
    /// `[表記:硬め]` — kanji-heavy / formal.
    Formal,
    /// `[表記:かな]` — kana-heavy / soft.
    Kana,
    /// No style prefix; context only.
    #[default]
    None,
}

impl Style {
    pub fn tag(self) -> &'static str {
        match self {
            Style::Standard => "[表記:標準]",
            Style::Formal => "[表記:硬め]",
            Style::Kana => "[表記:かな]",
            Style::None => "",
        }
    }
}

/// SentencePiece Unigram tokenizer over a Hugging Face `tokenizer.json`.
pub struct UnigramTokenizer {
    pieces: Vec<String>,
    scores: Vec<f32>,
    index: HashMap<String, u32>,
    unk_id: u32,
    max_piece_chars: usize,
}

impl UnigramTokenizer {
    /// Loads `model.vocab` (`[[piece, score], ...]`) and `model.unk_id`.
    pub fn from_tokenizer_json(text: &str) -> Result<Self, String> {
        let root: serde_json::Value =
            serde_json::from_str(text).map_err(|e| format!("tokenizer.json: {e}"))?;
        let model = root
            .get("model")
            .ok_or_else(|| "tokenizer.json: missing model".to_string())?;
        if model.get("type").and_then(|t| t.as_str()) != Some("Unigram") {
            return Err("tokenizer.json: model type is not Unigram".to_string());
        }
        let unk_id = model
            .get("unk_id")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let vocab = model
            .get("vocab")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "tokenizer.json: missing vocab".to_string())?;
        let mut pieces = Vec::with_capacity(vocab.len());
        let mut scores = Vec::with_capacity(vocab.len());
        let mut index = HashMap::with_capacity(vocab.len());
        let mut max_piece_chars = 0usize;
        for (id, entry) in vocab.iter().enumerate() {
            let pair = entry
                .as_array()
                .ok_or_else(|| "tokenizer.json: bad vocab entry".to_string())?;
            let piece = pair
                .first()
                .and_then(|v| v.as_str())
                .ok_or_else(|| "tokenizer.json: bad piece".to_string())?;
            let score = pair
                .get(1)
                .and_then(|v| v.as_f64())
                .ok_or_else(|| "tokenizer.json: bad score".to_string())? as f32;
            max_piece_chars = max_piece_chars.max(piece.chars().count());
            index.insert(piece.to_string(), id as u32);
            pieces.push(piece.to_string());
            scores.push(score);
        }
        Ok(Self {
            pieces,
            scores,
            index,
            unk_id,
            max_piece_chars: max_piece_chars.max(1),
        })
    }

    /// Encodes one text segment the way the model card concatenates
    /// segments: with `leading_sp`, a dummy `▁` is prepended (SentencePiece
    /// trusted behavior for a segment starting a text); spaces always
    /// become `▁`. Unknown characters become single `<unk>` tokens.
    pub fn encode(&self, text: &str, leading_sp: bool) -> Vec<u32> {
        let normalized: String = if leading_sp {
            std::iter::once('▁')
                .chain(text.chars().map(|c| if c == ' ' { '▁' } else { c }))
                .collect()
        } else {
            text.chars().map(|c| if c == ' ' { '▁' } else { c }).collect()
        };
        self.viterbi(&normalized)
    }

    pub fn piece(&self, id: u32) -> &str {
        self.pieces.get(id as usize).map(String::as_str).unwrap_or("")
    }

    pub fn unk_id(&self) -> u32 {
        self.unk_id
    }

    fn viterbi(&self, text: &str) -> Vec<u32> {
        let chars: Vec<char> = text.chars().collect();
        let n = chars.len();
        if n == 0 {
            return Vec::new();
        }
        // best[i] = best score for chars[..i]; prev[i] = (start, token id).
        let mut best = vec![f32::NEG_INFINITY; n + 1];
        let mut prev: Vec<(usize, u32)> = vec![(0, self.unk_id); n + 1];
        best[0] = 0.0;
        // Unknown-character penalty, in line with SentencePiece defaults:
        // clearly worse than any single known piece.
        let unk_score = -20.0f32;
        let mut window = String::new();
        for end in 1..=n {
            window.clear();
            let start_min = end.saturating_sub(self.max_piece_chars);
            for start in (start_min..end).rev() {
                let piece: String = chars[start..end].iter().collect();
                if let Some(&id) = self.index.get(&piece) {
                    let cand = best[start] + self.scores[id as usize];
                    if cand > best[end] {
                        best[end] = cand;
                        prev[end] = (start, id);
                    }
                }
                // One unknown char as a fallback step.
                if end == start + 1 {
                    let cand = best[start] + unk_score;
                    if cand > best[end] {
                        best[end] = cand;
                        prev[end] = (start, self.unk_id);
                    }
                }
            }
        }
        let mut ids = Vec::new();
        let mut at = n;
        while at > 0 {
            let (start, id) = prev[at];
            ids.push(id);
            at = start;
        }
        ids.reverse();
        ids
    }
}

/// Scores Nazuna candidates with a shared left-context prefix.
pub struct NazunaScorer {
    tokenizer: UnigramTokenizer,
    model: Model,
    bos_id: u32,
}

impl NazunaScorer {
    /// Loads the GGUF weights (via the sweet-zenz Llama forward pass) and
    /// the Hugging Face `tokenizer.json`.
    pub fn load(gguf: impl AsRef<Path>, tokenizer_json: impl AsRef<Path>) -> Result<Self, String> {
        let (model, _, _) = Model::load_gguf(gguf.as_ref()).map_err(|e| e.to_string())?;
        let text = std::fs::read_to_string(tokenizer_json.as_ref()).map_err(|e| e.to_string())?;
        let tokenizer = UnigramTokenizer::from_tokenizer_json(&text)?;
        let bos_id = model.cfg.bos_token_id.unwrap_or(1);
        Ok(Self {
            tokenizer,
            model,
            bos_id,
        })
    }

    /// Tokens for `[BOS] + style + left`, with the left context clipped to
    /// its last 64 characters (model-card specification).
    fn prefix_tokens(&self, left: &str, style: Style) -> Vec<u32> {
        let left: String = left.chars().skip(left.chars().count().saturating_sub(64)).collect();
        let mut tokens = vec![self.bos_id];
        if !style.tag().is_empty() {
            tokens.extend(self.tokenizer.encode(style.tag(), true));
        }
        tokens.extend(self.tokenizer.encode(&left, true));
        tokens
    }

    /// Scores every candidate: `log P(candidate + right | prefix)` in nats.
    /// The shared prefix is forwarded once; candidates branch from a
    /// cloned KV cache.
    pub fn score_batch(
        &self,
        left: &str,
        right: &str,
        candidates: &[&str],
        style: Style,
    ) -> Vec<f32> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3600);
        self.score_batch_deadline(left, right, candidates, style, deadline)
            .unwrap_or_else(|| vec![f32::NEG_INFINITY; candidates.len()])
    }

    /// Like [`score_batch`](Self::score_batch), but gives up as soon as the
    /// deadline passes or the engine's cooperative cancellation flag is
    /// set (checked between candidates; one candidate's forward pass is
    /// the atomic unit). Returns `None` on timeout/cancel so callers can
    /// keep the previous ranking untouched.
    pub fn score_batch_deadline(
        &self,
        left: &str,
        right: &str,
        candidates: &[&str],
        style: Style,
        deadline: std::time::Instant,
    ) -> Option<Vec<f32>> {
        let prefix = self.prefix_tokens(left, style);
        let mut prefix_cache = self.model.new_cache();
        let logits = self.model.forward(&prefix, &mut prefix_cache, false);
        let has_left = !left.is_empty() || !style.tag().is_empty();
        let mut scores = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            if std::time::Instant::now() > deadline || sweet_engine::cancel::is_cancelled() {
                return None;
            }
            let mut cache = prefix_cache.clone();
            let mut cur = logits.clone();
            let mut score = 0.0f32;
            let mut tail: Vec<u32> = self.tokenizer.encode(candidate, !has_left);
            if !right.is_empty() {
                tail.extend(self.tokenizer.encode(right, false));
            }
            for &tok in &tail {
                score += log_prob(&cur, tok);
                cur = self.model.forward(&[tok], &mut cache, false);
            }
            scores.push(score);
        }
        Some(scores)
    }

    /// The candidate with the highest score (first on ties).
    pub fn best(&self, left: &str, right: &str, candidates: &[&str], style: Style) -> usize {
        let scores = self.score_batch(left, right, candidates, style);
        scores
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
            .unwrap_or(0)
    }
}

fn log_prob(logits: &[f32], tok: u32) -> f32 {
    let t = tok as usize;
    if t >= logits.len() || logits.is_empty() {
        return f32::NEG_INFINITY;
    }
    let max = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let sum: f32 = logits.iter().map(|&l| (l - max).exp()).sum();
    logits[t] - max - sum.ln()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny_tokenizer() -> UnigramTokenizer {
        let json = r#"{"model": {"type": "Unigram", "unk_id": 0, "vocab": [
            ["<unk>", -10.0], ["<s>", -10.0],
            ["▁", -5.0], ["▁か", -1.0], ["か", -2.0], ["お", -2.0], ["▁お", -1.5],
            ["に", -2.0], ["ほ", -2.0], ["ん", -2.0], ["▁に", -1.5]
        ]}}"#;
        UnigramTokenizer::from_tokenizer_json(json).unwrap()
    }

    #[test]
    fn unigram_encode_uses_dummy_prefix() {
        let tok = tiny_tokenizer();
        // "かお" with leading ▁ segments as ▁か + お.
        assert_eq!(tok.encode("かお", true), vec![3, 5]);
        // Without the dummy prefix, か is its own piece.
        assert_eq!(tok.encode("かお", false), vec![4, 5]);
        assert_eq!(tok.encode("", true), vec![2]);
    }

    #[test]
    fn unigram_encode_unknown_falls_back() {
        let tok = tiny_tokenizer();
        let ids = tok.encode("かxお", false);
        assert!(ids.contains(&0), "unknown char becomes <unk>: {ids:?}");
    }

    /// A deadline in the past must abort scoring (returns None).
    #[test]
    fn nazuna_deadline_aborts_scoring() {
        let (Ok(gguf), Ok(tok)) = (
            std::env::var("SWEET_NAZUNA_GGUF"),
            std::env::var("SWEET_NAZUNA_TOKENIZER"),
        ) else {
            return;
        };
        let scorer = NazunaScorer::load(gguf, tok).unwrap();
        let past = std::time::Instant::now() - std::time::Duration::from_millis(1);
        assert!(
            scorer
                .score_batch_deadline("文脈", "", &["橋", "箸"], Style::None, past)
                .is_none()
        );
        let future = std::time::Instant::now() + std::time::Duration::from_secs(30);
        assert!(
            scorer
                .score_batch_deadline("文脈", "", &["橋", "箸"], Style::None, future)
                .is_some()
        );
    }

    /// End-to-end on the real xsmall GGUF when the files are provided:
    /// with a river-crossing left context, 橋 must beat 箸 for はし.
    #[test]
    fn nazuna_reranks_with_real_model() {
        let (Ok(gguf), Ok(tok)) = (
            std::env::var("SWEET_NAZUNA_GGUF"),
            std::env::var("SWEET_NAZUNA_TOKENIZER"),
        ) else {
            return;
        };
        let scorer = NazunaScorer::load(gguf, tok).unwrap();
        let scores = scorer.score_batch(
            "向こう岸へ行きたい。川を渡るための",
            "",
            &["橋"],
            Style::None,
        );
        assert!(scores.iter().all(|s| s.is_finite()), "{scores:?}");
        let best = scorer.best(
            "向こう岸へ行きたい。川を渡るための",
            "を使う",
            &["橋", "箸", "端"],
            Style::Standard,
        );
        assert_eq!(best, 0, "橋 should win in a river-crossing context");
        let best = scorer.best(
            "お腹が空いたので、ご飯を食べるために",
            "を持つ",
            &["橋", "箸", "端"],
            Style::Standard,
        );
        assert_eq!(best, 1, "箸 should win in a dining context");
    }
}
