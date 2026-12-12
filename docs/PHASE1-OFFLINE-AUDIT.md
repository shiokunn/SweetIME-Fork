# Phase 1 外部通信機能・権限監査

出典で確認した範囲（2026-12-12 時点、上流 `626ee44` ベース）。
本監査では**機能を削除していない**。各項目の「削除した場合の影響」は推定であり、削除は別 Phase で判断する。

## 1. Alpha Feedback（変換データの任意送信）

| 項目 | 内容 |
|---|---|
| 実装箇所 | `crates/engine/src/alpha_feedback.rs`（同意管理・送信キュー・`endpoint()`） |
| Android側の呼び出し | `crates/android/src/ffi.rs:607,667-760`（JNI: `feedback*`）、`crates/android/src/lib.rs:293-327`（確定時の記録） |
| 依存関係 | ビルド時環境変数 `SWEET_IME_ALPHA_FEEDBACK_URL`（`alpha_feedback.rs:41-42` の `option_env!`）。**未設定ならエンドポイントは `None` となり、同意・記録・送信はすべて無効化される** |
| 削除した場合の影響 | エンジン側の記録経路（`lib.rs` の `note_skip`/`enqueue`）と JNI 互換シンボルを同時に消す必要があり、スコープが大きい。機能的には変換動作への影響はない |
| オフライン化への効果 | **ビルド時に環境変数を設定しないだけで無効化できる**（Phase 1 の `.github/workflows/android-build.yml` と `android/build.sh` は設定しない）。ただしコードと設定UIは残るため、「コードに送信経路がない」ことの証明にはならない |

## 2. Simeji クラウド変換（顔文字候補）

| 項目 | 内容 |
|---|---|
| 実装箇所 | `android/app/src/io/github/sweetime/SimejiCloud.java`（`https://cloud.simeji.me/py?...`） |
| Android側の呼び出し | `SweetIme.java`（`cloudWorker`、`requestCloud()`、`cloudReading()`）、設定 `Prefs.SIMEJI_CLOUD`（**既定 off**）、エンジン設定 `simeji_cloud` |
| 依存関係 | INTERNET 権限。プライベート／パスワード欄では無効化される設計 |
| 削除した場合の影響 | ツールバーのクラウドボタンと設定トグルを外すだけ。変換エンジン本体への影響なし（候補は `Native.applyCloud` で後付けされる） |
| オフライン化への効果 | 既定 off であり、リスクは「設定を有効にしたユーザーの読みが外部送信される」点に限られる |

## 3. Google クラウド候補（transliterate）

| 項目 | 内容 |
|---|---|
| 実装箇所 | `android/app/src/io/github/sweetime/GoogleCloud.java`（`https://www.google.com/transliterate?langpair=ja-Hira\|ja&text=`） |
| Android側の呼び出し | `SweetIme.java:1535-1545`、設定 `Prefs.GOOGLE_CLOUD`（**既定 off**） |
| 依存関係 | INTERNET 権限。`SweetIme.java:764-765,828-829` で各入力開始時に設定を再読込 |
| 削除した場合の影響 | Simeji と同規模。候補追加経路（`applyCloud`）の利用者が1つ減る |
| オフライン化への効果 | 既定 off。Simeji と合わせて「クラウド候補ゼロ」が完全オフラインの条件になる |

## 4. アップデーター（GitHub Releases確認・APK取得）

| 項目 | 内容 |
|---|---|
| 実装箇所 | `android/app/src/io/github/sweetime/Updater.java`、`UpdateController.java`、`UpdateJob.java` |
| Android側の呼び出し | `SettingsActivity` の更新画面、毎日の自動確認ジョブ |
| 依存関係 | INTERNET / `REQUEST_INSTALL_PACKAGES` / `POST_NOTIFICATIONS` / `RECEIVE_BOOT_COMPLETED` |
| Phase 1 での変更 | `Updater.REPO` を上流 `frost-1256/sweet-ime` からフォーク先 `shiokunn/SweetIME-Fork` に変更（フォークが上流リリースで上書きされないため）。その他のリンク（ソース表示・Issue URL）は上流のまま保持 |
| 削除した場合の影響 | 自動更新を失う。APK はフォークのリリースから手動取得する運用になる |
| オフライン化への効果 | モデルの初回ダウンロード（次項）と並ぶ、定期的な外部通信源。設定で自動確認 off が可能 |

## 5. AIモデルの初回ダウンロード

| 項目 | 内容 |
|---|---|
| 実装箇所 | `android/app/src/io/github/sweetime/SettingsActivity.java:1213-1400` 付近（Hugging Face からの取得、SHA-256固定） |
| 依存関係 | INTERNET 権限。モデルはアプリ非同梱（CC BY-SA 4.0 の再配布条件回避を含む設計） |
| 判断 | **削除しない**。ユーザーが明示操作した場合のみ通信する「取得機能」として存続させる（Phase 1 完了条件どおり）。完全オフライン化しても初回取得時だけ通信する設計が望ましい |

## 6. 権限（`android/app/AndroidManifest.xml`）

| 権限 | 用途 | オフライン化での扱い |
|---|---|---|
| `INTERNET` | モデル取得・アップデーター・クラウド候補・Alpha Feedback | クラウド2機能と Alpha Feedback をビルドから外し、モデル取得のみ残す設計にすれば「明示操作時のみ通信」になる。権限自体はモデル取得のために存続 |
| `ACCESS_NETWORK_STATE` | 通信可否判定 | 同上 |
| `REQUEST_INSTALL_PACKAGES` | アップデーターのAPKインストール | アップデーター存続中のみ必要 |
| `RECEIVE_BOOT_COMPLETED` | 更新確認ジョブの再登録 | 同上 |
| `POST_NOTIFICATIONS` | 更新通知 | 同上 |

## 7. 結論（Phase 1 時点）

- **現状のまま「既定で完全オフライン」は主張可能**（変換・学習は端末内、クラウド系は既定 off、Alpha Feedback はビルド時変数未設定で無効）。
- ただし INTERNET 権限と送信コードは存在するため、「コードレベルで通信不能」を標榜するには別 Phase での除去作業が必要。
- 推奨順序（別 Phase）: ①Alpha Feedback のビルド除外を標準化（済み）→ ②クラウド候補2機能の削除可否を UX 上判断 → ③アップデーターの送信先と権限の扱いを判断。
