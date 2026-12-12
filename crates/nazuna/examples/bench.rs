//! Times Nazuna xsmall candidate scoring on the host machine.
//! Usage: SWEET_NAZUNA_GGUF=... SWEET_NAZUNA_TOKENIZER=... cargo run --release -p sweet-nazuna --example bench
use std::time::Instant;
use sweet_nazuna::{NazunaScorer, Style};

fn main() {
    let gguf = std::env::var("SWEET_NAZUNA_GGUF").expect("SWEET_NAZUNA_GGUF");
    let tok = std::env::var("SWEET_NAZUNA_TOKENIZER").expect("SWEET_NAZUNA_TOKENIZER");
    let t0 = Instant::now();
    let scorer = NazunaScorer::load(gguf, tok).expect("load nazuna");
    println!("load: {} ms", t0.elapsed().as_millis());
    let cases: Vec<(&str, &str, Vec<&str>)> = vec![
        ("向こう岸へ行きたい。川を渡るための", "を使う", vec!["橋", "箸", "端", "正"]),
        ("お腹が空いたので、ご飯を食べるために", "を持つ", vec!["橋", "箸", "端", "正"]),
        ("昨日の会議の資料を", "見せてください", vec!["確認", "資料", "今日", "昨日"]),
        ("新しいスマートフォンを", "買いました", vec!["購入", "買いました", "新品", "新型"]),
    ];
    let rounds = 20;
    let mut samples = Vec::new();
    for _ in 0..rounds {
        for (left, right, cands) in &cases {
            let t = Instant::now();
            let scores = scorer.score_batch(left, right, cands, Style::Standard);
            samples.push(t.elapsed().as_secs_f64() * 1e3);
            std::hint::black_box(scores);
        }
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = samples.len();
    let p50 = samples[n / 2];
    let p95 = samples[(n as f64 * 0.95) as usize];
    println!(
        "Nazuna xsmall Q8_0 score_batch K=4: n={n} P50={p50:.1}ms P95={p95:.1}ms min={:.1}ms max={:.1}ms",
        samples[0],
        samples[n - 1]
    );
}
