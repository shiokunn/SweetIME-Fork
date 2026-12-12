# ライセンス一覧（SweetIME Fork）

「MIT」で全構成要素を代表させないための一覧。配布前に各行の条件を確認すること。
詳細なライセンス全文は `assets/licenses/` と各依存先リポジトリにある。

## 本体・辞書

| 対象 | ライセンス | 備考 |
|---|---|---|
| SweetIME / SweetIME Fork のソースコード | MIT（`LICENSE`） | 著作権表示・許可文の保持が条件。上流は frost-1256/sweet-ime |
| Mozc OSS 辞書（`dictionary_oss`） | Mozc ライセンス（BSD系） | ピン留めリビジョン `1527a4cd1217cec4611cd4bc8d46f8c66ea79e6a` のライセンスファイルで再確認すること |
| SudachiDict 語彙 | Apache-2.0（`assets/licenses/sudachidict.txt`） | 表示同梱済み |

## データ・素材（`assets/licenses/` に全文同梱）

| 対象 | ライセンス |
|---|---|
| 絵文字ショートコード（gemoji / emoji-data） | MIT |
| 英単語リスト（SCOWL / ESDB） | 無償使用許可（同梱テキスト参照） |
| Lucide アイコン | ISC |
| Wayland プロトコル定義 | MIT系（同梱テキスト参照） |
| libcrux ML-DSA（署名検証用） | Apache-2.0 |

## AI モデル（いずれも APK 非同梱。ユーザーが明示的に取得する）

| 対象 | ライセンス | 配布方針 |
|---|---|---|
| zenz v3.1 xsmall（Miwa Keita） | CC BY-SA 4.0 | **非同梱**（Hugging Face からの取得を維持） |
| sweet-zenz v1.2 small | CC BY-SA 4.0 | **非同梱**。ShareAlike のため MIT への再ライセンス・改変版の自由配布は不可 |
| Nazuna xsmall / small（KazumaNaka） | Apache-2.0 | 非同梱を既定とする（同梱もライセンス上は可能）。`NOTICE` を同梱すること |

## Rust / Android 依存ライブラリ

- Rust クレート群（`fst`、`memmap2`、`jni`、`rayon`、`serde`、`sha2` 等）は各クレートのライセンス（多くは MIT/Apache-2.0 デュアル）に従う。`Cargo.lock` が依存の正本。
- Android SDK / NDK のツールとライブラリは Android SDK License Agreement に従う（ビルド環境のみで使用し、APK には `libsweet_android.so` 等の自ビルド成果物のみ含まれる）。

## 継続監査メモ

- モデルを追加する場合は、この表にライセンス・取得元・同梱可否を先に追記してから組み込むこと。
- ライセンス不明のモデルは配布しない（代替案を調査する）。
