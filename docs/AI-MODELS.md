# AI変換モデル調査と採用方針

## 役割の区別

- **Zenzai / zenz 系**: ニューラルかな漢字変換モデル（読み＋左文脈 → 漢字かな交じり文を生成）。SweetIME は既存の `crates/zenz`（自前Rust推論）で、ラティス候補の再評価＋読みガード付き生成を行う。
- **Nazuna 系**: 候補**再評価**モデル。辞書が出した有限候補集合を双方向文脈で順位付けするだけで、文章を生成しない（`log P(候補+右文脈 | 左文脈, スタイル)`）。

## 比較表（一次情報で確認した範囲）

| 項目 | Nazuna xsmall | Nazuna small | zenz v3.1 xsmall | sweet-zenz v1.2 small（既存） |
|---|---|---|---|---|
| 役割 | 再評価 | 再評価 | 生成＋再評価（Zenzai） | zenz追加学習版 |
| パラメータ | 33.4M（6層/16k語彙） | 83.1M（12層/32k語彙） | 25.6M | 約90M |
| サイズ | GGUF Q8_0 34.2MiB / Q4_K_M 20.9MiB | Q8_0 85.0MiB / Q4_K_M 51.3MiB | safetensors 約100MB（`.swz`換算） | `.swz` 約380MBと記載（GGUF Q8_0 は約99MB、表記差は要確認） |
| ライセンス | **Apache-2.0** | Apache-2.0 | CC BY-SA 4.0 | CC BY-SA 4.0 |
| tokenizer | SentencePiece Unigram 16k | Unigram 32k | BPE 6k（文字レベル） | BPE 6k |
| 推論形式 | GGUF (llama.cpp `t5`) / ONNXデモ | 同左 | GGUF/safetensors → 自前Rust | GGUF Q8_0 → `.swz` |
| 公表精度 | AJIMEE 73.0%（3層統合評価） | AJIMEE 72.5% / Anthy双方向 90.61% | AJIMEE-Bench 66.5%（Zenzai論文） | AJIMEE-Bench 89.0%（完全一致、単体生成） |
| 公表速度 | Pixel 6, K=8 P50 33.7ms, +49.7MB PSS | Pixel 6, K=8 P50 48.1ms, +116.2MB | — | — |
| 本プロジェクトでの実測 | **P50 67.3ms（K=4, Dimensity 8350上のTermux release、docs/PERFORMANCE.md）** | 未測定 | CI（x86_64）で動作確認 | 同左 |

## 採用方針と現状

1. **既存 zenz 経路はそのまま維持**する（辞書＋zenz は Phase 1 から安定動作。AI が使えなくても辞書だけで入力可能）。
2. **Nazuna はプロトタイプとして実装済み**（`crates/nazuna`）: Unigram tokenizer（HF `tokenizer.json` の Viterbi 分割）を新規に実装し、sweet-zenz の Llama forward を再利用して候補採点を行う。実モデルで「橋/箸」の文脈判別が動作することをテストで確認し（CI でも実行）、Dimensity 8350 上でレイテンシを実測した。
3. **本組み込み済み**（`feat/nazuna-integration`）: Android 経路の `CompositeReranker` が zenz の後段で Nazuna を起動する。条件は「候補間マージン小（コスト差 <3000）または内部判定と辞書順位の不一致」の低確信度時のみ、K≤8、300ms 締切＋協調キャンセル、スコアマージン 1.0 nat 以上のときだけ上書きし、失敗時は既存順序を保持する。モデル管理UI（ダウンロード/削除/ON切替）も設定画面に追加した。実機計測は `docs/PERFORMANCE.md` 参照。なお **zenz モデル未導入では Nazuna の推論が起動しない**ことを実機で観察した（zenz 導入後に動作確認）。現行構成では zenz モデルの導入が実用上の前提となる。
4. モデルは APK に同梱しない。Nazuna は Apache-2.0 のため同梱も可能だが、サイズ（20–85MB）と「ユーザーが選ぶ」設計の一貫性から、zenz と同様にダウンロード方式を推奨する。CC BY-SA モデル（zenz/sweet-zenz）は引き続き非同梱を維持する。

## tokenizer 互換性について

zenz の tokenizer は BPE 6k、Nazuna は Unigram 16k/32k で互換性がない。流用せず、`crates/nazuna` に専用実装を置いた。GGUF ローダ（`crates/zenz/src/model/gguf.rs`）は merges を持たない Unigram GGUF（Llama系）を受け付けるよう最小変更済み（GPT-2 zenz では従来どおり merges 必須）。
