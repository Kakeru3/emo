# G02 の本人記録を再配送する参照検査

T06g、D-T06g-01、`REFERENCE_ONLY`。v2 の [VAL-007 C03](../../docs/11_acceptance_matrix.csv)、[INT-005・006・008・009](../../docs/09_interfaces_and_invariants.md)、[C-057](../../docs/02_affective_core.md) に対応する。比較対象は新しい再生個体での受付・適用・状態確定と操作参照の一度限りの請求。元試行の [G02 判定](../../docs/ai-dev/implementation/acceptance-runs/G02-reference.json) と正式 C03 の判定は変更しない。

## 実行

Linux でプロジェクトの Rust ツールチェーン、オフラインの依存、GNU tar、gzip、PostgreSQL 17 の `initdb` と `pg_ctl` を使用する。リポジトリ直下から一般ユーザーで実行する。下の `EMO_C03_PG_BIN` には信頼する PG17 の bin ディレクトリを指定する。出力先は既存の書込み可能なディレクトリとする。

```sh
export EMO_C03_PG_BIN="$HOME/.local/state/emo-development/postgres17/bin"
export EMO_C03_OUTPUT="$(mktemp -d)"
export CARGO_TARGET_DIR="$(mktemp -d)"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo fmt -p reference-run -- --check
cargo clippy --locked --offline -p reference-run --example c03-g02-replay -- -D warnings
cargo test --locked --offline -p reference-run --example c03-g02-replay -- --nocapture
env -u EMO_DATABASE_URL cargo run --locked --offline -p reference-run --example c03-g02-replay -- prove
```

`prove` は出力先に新規の `c03-<pid>-<ns>`、ソケット用に同名の `/tmp` 配下のディレクトリをそれぞれモード 0700 で作る。両方の絶対パスを冒頭に表示する。資料のハッシュ、採用順、条件と実行物の SHA-256 を `plan.json` に保存してから、新しい PG17 クラスタを作る。PG の子プロセスへ接続環境変数を引き継がず、TCP を無効にする。接続文字列は専用の Unix ソケットから組み立てる。データディレクトリ、サーバー版、クラスタ名、DB 名、TCP 無効と fsync 有効を照合する。

3 DB の処理後に PG を停止・再起動し、別プロセスから読取専用の取引で監査する。監査は writer を取得せず、状態遷移、請求、再送を行わない。終了コード 0、末尾の完了表示と資料を合わせて確認する。成功時にこの PG だけを停止し、ログを残して一時クラスタを撤収する。失敗時は標準エラーと出力先の `failure.txt`、途中の資料、専用ディレクトリを調べる。停止済みの旧 DB や世界を起動する工程はない。

## 原資料からの投影

[公開アーカイブ](../../docs/ai-dev/implementation/acceptance-runs/G02-native-captures.tar.gz) の SHA-256 は `97a3d58383bf392dff6402404872378c28e012d5236565d000e77e6aeb7f7d23`。そこから `historical/native-capture.tar.gz` だけを読み、`32d465faece34adb92e5da0039cd4cfbd7ad00d799f3244f49d7c243e1e3a1d1` と照合する。内側の読取対象は封印、登録、下表の4ファイルに固定した。両 tar はハッシュを確認した同じバイトから必要なメンバーだけを標準出力に抽出する。dump、世界、別試行は使用しない。

元実装 `1627b201c4f9dba3dddfe5d6f93501195196425c` の [G02 保存処理](../minecraft-probe/src/g02_trial.rs) は入力一覧を空にして確定していた。下の元 ID は本人 `G02Resident` の **commit ID** である。今回の `record_id` は元 ID に `c03.` を付けた新しい event ID。元の配送番号・回数は不明である。

| 再生版 | 元の版 | 元 ID | ファイル | 行番号（先頭は1） | 段階 | 本人に残す記録 |
|---|---|---|---|---:|---|---|
| 1 | 2 | acquire.before | acquire.jsonl | 2 | ready | 0 個 |
| 2 | 3 | acquire.pickup | acquire.jsonl | 3 | received | 3 個の取得と在庫 |
| 3 | 4 | eat.before | eat.jsonl | 2 | ready | 3 個 |
| 4 | 5 | eat | eat.jsonl | 3 | proposal | eat、直後の観測は欠測 |
| 5 | 7 | transfer.before | transfer.jsonl | 2 | ready | 別接続で 2 個 |
| 6 | 9 | transfer | transfer.jsonl | 3 | proposal | drop、直後の観測は欠測 |
| 7 | 11 | reconnect.absolute | resident_final.jsonl | 2 | ready | 別接続で 1 個 |

[読取処理](examples/c03_g02_replay/archive.rs) は封印の SHA-256 と内部のファイルハッシュを照合する。行全体を型付きで検査し、重複キーや未知欄を拒否する。改行を除いた原行の SHA-256 と、末尾の `value` オブジェクトの原バイトを区別する。後者を元の本人 frame の ID・版・epoch・SHA-256 に結び、提案は元 action の payload SHA-256、UNKNOWN、閉鎖も確認する。登録の元版1、欠測の6・10、再照合の8・12は、登録と本人の許可行から再構成したハッシュを封印と照合する。これらの版、行の時計、接続開始、相手、送出、管理応答、食後・譲渡後に監督側だけが保管した標本は再生入力に含めない。

各接続内で本人のメニュー全46枠、各枠の受信番号、在庫版、受信上限、取得順を検査する。提案直前の主手は hotbar 0、メニューの slot 36。提案の数量欄はその時点の在庫である。受信番号を別接続間で大小比較しない。再生用 source は `(c03.replay, 1, historical.v1, own.log, 元の接続ID, 行番号)`。再生用時計は 0 から毎版 100 ms 進め、当時の世界時刻や本人の論理時刻には換算しない。

## 期待する確定効果

個体 `replay.resident`、分岐 `c03.historical.v1`、raw Store、writer epoch 1、入力の採用順と期待する前版 0〜6 を揃える。条件名・反復番号は入力に入れない。

| DB | 各入力の確定前 | 各入力の確定後 | 正例の ingest 合計 | 重複 ACK 合計 |
|---|---:|---:|---:|---:|
| arm1 | 1 | 0 | 7 | 0 |
| arm2 | 1 | 1 | 14 | 7 |
| arm100 | 99 | 1 | 700 | 693 |

- 毎回 `Store::ingest` を呼び、初回だけ新規、同一入力の再送は同じ受付番号の重複 ACK を求める。採番には欠番があり得る。DB 間で受付番号の一致は要求しない。
- 各入力の確定前は pending 1 件。DB から pending の ID、原入力、直前の確定状態を読み、[候補状態](examples/c03_g02_replay/state.rs) を作る。入力適用・記憶索引・最後に観測した在庫・欠測・Core と信用台帳・該当する outbox を単一の `Store::commit` に渡す。確定後は再送を含め pending 0 件。
- 2提案の outbox には私有の参照文字列と原バイトのハッシュを置く。実行命令を生成しない。確定後に各1回だけ `claim` し、再請求には `AlreadyClaimed` を求める。実送出の許可（dispatch_admissions）の取得、ゲーム接続、実送信、`confirm` は行わない。
- 再生版4・6では直前の在庫を最終既知値として再観測を待つ。次の別接続の絶対観測で在庫を更新し、元の欠測記録と新しい観測の参照を結ぶ。どちらの提案も UNKNOWN のまま残す。候補なし、既定 signals、再生 context で `ReferenceCore::commit` を使い、提案時に `CreditLedger` へ測定なし・帰属除外・全軸対象外・信用なしの結果を渡す。
- arm1 の正例終了後に別個体・別分岐 `control/isolated` で同一 ID の異バイトと同じ source の別 ID を隔離する。既適用 ID を新しい commit ID、正しい前版1で再適用し、`23505` と `applied_inputs_pkey` を求める。拒否前後の SQL 全行と再起動後の再読が一致し、版2も追加 outbox もないことを確認する。対照は表の件数に含めない。

## 保存資料の照合

[監査処理](examples/c03_g02_replay/audit.rs) は投影を原資料から読み直し、候補生成を使わずに各版までの入力から期待する記憶・在庫・欠測・結果を検査する。各 DB の全7確定フレームを、状態バイト・commit ID・版・epoch・入力列・操作参照を含めて比較する。

| 出力 | 照合先 |
|---|---|
| `plan.json` | 元資料、原行と frame の対応、実行物、再生条件 |
| `warm.json`、`cold.json`、`server.log` | 同じ PG システム識別子、別の開始時刻と実行 PID、読取専用設定、停止・再起動、対照の拒否 |
| `delivery-<回数>.json` | 各 input の全 ACK、確定前後、pending 件数、状態 SHA-256、請求と再請求 |
| `sql-<回数>.json` | 正例の9表、読取 SQL。引数は個体と分岐。bytea は JSON 復号後の `\x` に続く16進表現 |
| `state-<版>.json` | arm1 の状態原バイト。SHA-256 を3条件の `core_frames.state_digest` に照合できる |
| `controls.json` | 別対照の隔離 ID、再適用要求、制約名、拒否前後の SQL 行 |
| `summary.json` | 別プロセスの照合後に集計した件数、状態 SHA-256 列、全版の一致 |

各条件の本人記憶索引は5件、未知結果2件、操作参照と請求は各2件。適用された測定軸、結果信用、対象別の意味形成の根拠、比重更新、実送出の許可、確定受領は各0件を求める。原観測は記憶の event ID と SHA-256 から `input_journal.payload`、投影の元 frame、元の行まで辿れる。

この検査から、実サーバーへの重複作用の有無、当時の配送回数、正の結果信用・意味形成の一度限りの適用、全自伝的記憶や学習 head の重複防止は判定できない。在庫差から成功を推定せず、他の試行を合算しない。
