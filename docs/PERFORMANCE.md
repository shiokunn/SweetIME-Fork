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

## 2026-12-12: arrows Alpha 実機（Android 16, Dimensity 8350）での Nazuna 本組み込み計測

- 対象: CI 製 APK（`feat/nazuna-integration`、commit `e123c63` 系）＋ zenz xsmall モデル＋ Nazuna xsmall Q8_0 モデルを端末内にダウンロード済み状態
- 重要観察: **zenz モデルが未導入の状態では Nazuna の推論（refine）が起動しなかった**。zenz モデルを導入してから、zenz＋Nazuna の複合経路として動作することを確認した（原因の完全な切り分けは未実施。少なくとも現行構成では zenz モデル導入が実用上の前提）。
- ライブ変換の refine 所要時間（`SweetIME` ログ、`refine elapsedMs`、zenz＋Nazuna 複合）: 短文の連続入力で **126–192ms** が中心（8回計測。直後の2回は 2ms = キャッシュ/即時応答）。Nazuna 単体の締切は 300ms に設定しており、範囲内。
- メモリ（`dumpsys meminfo io.github.sweetime` の TOTAL PSS）:
  - モデルなし（辞書のみ）: 約 **112.8 MB**
  - Nazuna モデル配置・トグルON直後: 約 **126.3 MB**
  - 入力継続後（Nazuna ロード済み）: 約 **163–174 MB**
  - zenz＋Nazuna 両モデル導入・連続入力直後: 約 **306–317 MB**（314–324MB で変動）
- 温度（`dumpsys thermalservice`、短時間の連続入力前後）: CPU 41.4→39.3°C、SOC 40.3→38.3°C、SKIN 32.7→32.3°C、BATTERY 30.0°C（変化なし）。短時間計測では発熱の上昇は観測されなかった（むしろ低下は端末アイドル化の影響とみられる）。長時間計測は未実施。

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
