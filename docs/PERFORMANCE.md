# 性能測定記録（SweetIME Fork）

測定は「測定日・端末・ビルド・条件」ごとに記録する。実測でない数値は実測値として扱わない。

## 2026-12-12: arrows Alpha（Dimensity 8350 / MT6897, Android 16）上の Termux ホストビルド

- 端末: arrows Alpha（adb で `ro.product.model=M08`, `ro.soc.model=MT6897`, arm64-v8a を確認）
- ビルド: Termux 上の `cargo build --release`（ホスト = aarch64-linux-android）。NDK ビルドの APK とは同一シリコン上のネイティブ実行だが、リンカ/sysroot が異なる点に注意
- rustc: 1.96.0 + `RUSTC_BOOTSTRAP=1`（NEON dotprod の一時許可。CI/APK ビルドは rustc 1.100.1）

### 辞書変換（sweet-cli, `data/system.dict`、1,970,815エントリ）

- 辞書ロード: 17–47ms（2回計測）
- 個別変換の例: 245–418µs（`きょうはいいてんきですね` → 280µs 等、4例）
- `eval/everyday.tsv`（207件）: 平均 1.12ms / 最大 18.89ms、top-1 一致 206/207 (99.5%)

### Nazuna xsmall Q8_0 プロトタイプ（`crates/nazuna/examples/bench.rs`）

- モデル: `KazumaNaka/nazuna` xsmall Q8_0 GGUF（34.2MiB、revision `100e7793…`）、tokenizer は HF `tokenizer.json`（Unigram 16k）
- 条件: K=4候補、左文脈＋スタイルタグ付き prefix を共有、release ビルド、80回計測
- 結果: **P50 67.3ms / P95 93.5ms**（min 47.5ms、max 108.8ms）、モデルロード 65ms
- 比較参考（公表値、別条件）: Pixel 6 / Tensor G1 で K=8 P50 33.7ms（作者公表）。本計測は Termux 経由・別スレッド条件のため単純比較はできない

### 所見

- 辞書変換はサブミリ秒級であり、AI は入力直後の同期経路に置くべきでない（既存設計どおり、背景スレッド＋デバウンス＋キャンセル）。
- Nazuna xsmall の K=4 スコアリングは数十ms級。Adaptive に「低確信度・文脈が効く場面のみ」へ限定すれば実用範囲だが、確定時待ち（上限500ms）との両立は実機での更なる計測が必要。
- 温度・バッテリーの長時間計測は未実施（Phase 2 相当の継続課題）。

## 測定の再現方法

```sh
# 辞書変換
cargo run --release -p sweet-cli -- data/system.dict bench
cargo run --release -p sweet-cli -- data/system.dict eval eval/everyday.tsv

# Nazuna プロトタイプ（モデルと tokenizer が必要）
SWEET_NAZUNA_GGUF=/path/to/nazuna-xsmall-q8_0.gguf \
SWEET_NAZUNA_TOKENIZER=/path/to/tokenizer.json \
cargo run --release -p sweet-nazuna --example bench
```
