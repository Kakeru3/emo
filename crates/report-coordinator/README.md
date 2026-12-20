# 1 パスの自己説明を一度だけ私有提示する

`reference-report-delivery` 1、D-T10c-01、emotion-ai-2026-12-08-v2、schema_version 2。Linux の単一ホスト上で使う **REFERENCE_ONLY / NOT_QUALIFIED** の経路。確定済みの行為結果と OnePass の自己推定から発行する。Core への再注入、学習、信用、世界への送信、出生、資格、LIVE、正式な C17 判定は行わない。

## 配備

Linux、Rust 1.100.1、専用の新しい PG17.12 raw Store、私有 Unix socket と SCRAM-SHA-256 を使う。全ログインの接続をこの socket に限定し、`listen_addresses=''`、`fsync`・`synchronous_commit`・`full_page_writes` は on にする。旧 PGDATA、anchored-v1、登録済みの過去の生活への後付けには対応しない。

ルートから一つの私有 `CARGO_TARGET_DIR` へビルドする。以降の `bin` はその `debug` ディレクトリ。独立した manifest と lock を使い、通常試験で両 lock の全外部 package の名前、版、source、checksum を照合する。

```sh
cargo build --locked --offline -p reference-run -p emo-workspace-core -p episode-memory -p worker-rpc --bins
cargo build --locked --offline -p worker-rpc --example lab-pki
cargo build --manifest-path crates/report-coordinator/Cargo.toml --locked --offline --bin report-coordinator
```

1. 管理者、actor、publisher、speaker、receiver、worker を別ログインにする。業務用ログインは LOGIN NOINHERIT、他 role への所属なし、非所有者、管理権限なし。専用 DB の PUBLIC から TEMPORARY を取り除く。管理者だけがインストール、登録、捕捉、Core 操作を行う。秘密を引数やログへ入れない。各 CLI は該当ログインだけの `EMO_DATABASE_URL` を受け取る。接続指定は絶対パスの Unix socket 一つ。
2. 管理者で `reference-run init AGENT BRANCH --frame-storage raw` を実行し、`crates/observer/annotation`、`crates/post-reflection/sql`、`crates/episode-memory/sql`、`crates/worker-rpc/sql`、`crates/report-coordinator/sql` の順に各 `install.sql` を `psql -X -v ON_ERROR_STOP=1 -f` で一度だけ設置する。次に [episode-memory](../episode-memory/README.md) の `sql/enroll.sql` で生活を登録する。登録から専用権限設定まで、旧 report を実行させない。
3. 管理者で `reference-run step AGENT BRANCH REQUEST` を確定する。現在の settled 版を REV として `emo-workspace-core derive AGENT BRANCH one-pass REV` と `episode-memory capture AGENT BRANCH RUN REV` を通す。publisher は `episode-memory material REV` で元の認可材料を照合できる。入力を手で組み立てない。
4. 新しい専用 CA と鍵を [worker-rpc の手順](../worker-rpc/OWNERSHIP.md) で用意する。管理者が同じ手順の `worker-rpc/sql/enroll.sql` で worker のログイン、DER leaf の SHA-256、agent、**派生** branch を登録する。localhost のサーバーはその CA の一つに限定し、worker が認める coordinator の証明書も対応させる。
5. 管理者が次の登録を実行する。本人の単独 offer を取り消し、捕捉済みで未発行の 1 生活 1 版だけを有効にする。操作は既存の保存行の再検査を残す。旧バイナリ、別の submit、別 worker の並走は禁止。

```sh
psql -X -v ON_ERROR_STOP=1 -v publisher="$publisher" -v worker="$worker" -v revision="$rev" -f crates/report-coordinator/sql/enroll.sql
```

publisher は本人の episode 投影と配送記録に限定される。Core の head 比較とロック、最終 offer は検索パスを固定した専用関数から行い、同じ session_user に束縛する。管理者、配備、publisher プログラムと同一 OS 利用者を信頼する。SQL は役割・範囲・一意性・保存済みの原文との対応を守る。発話候補の意味と単調時計の検査は Rust の責務。publisher の資格を任意の SQL クライアントや worker に渡さない。

## 通常操作

publisher が `prepare` を実行する。既存ディレクトリは拒否する。生成するのは task、view、intent、control の 4 JSON だけ。返された id を以下の `report` に使う。

```sh
"$bin/report-coordinator" prepare "$inputs"
```

[guarded 起動](../worker-rpc/OWNERSHIP.md) を独立プロセスで行う。worker 専用の空の作業領域、入力、専用鍵、blob 出力先だけを用意する。専用 Unix socket と worker 本人のパスワード用パイプを起動認可に使い、余分な環境と FD を除く。登録済みの worker 別プロセスであることを PID、`worker_role_verified`、登録枝、leaf、起動時 DB 切断、loopback 待受けで確認する。mTLS の成功だけでは起動時の権限を証明できない。実モデルを使う運用は下記の後続登録が前提。

publisher が次を一つずつ別プロセスで実行できる。address はその listener、coordinator_keys は coordinator だけの専用鍵、blobs は同じ worker の候補ディレクトリ。入力パスと内容は発行後も維持する。

```sh
"$bin/report-coordinator" issue "$report" "$inputs"
"$bin/report-coordinator" dispatch "$report" "$address" "$coordinator_keys" "$blobs"
"$bin/report-coordinator" decide "$report"
"$bin/report-coordinator" inspect "$report"
```

| 操作 | 確定すること |
| --- | --- |
| prepare | 発行材料の準備。配送権なし |
| issue | Publication を再認可。両枝の実 head と各確定行の writer、出典、登録、依存を照合。元の発行材料・Envelope・入力 bytes・時刻を含む依頼を一意に記録 |
| dispatch | 配送権を消費し、確定応答を確認して再読。DB 取引の外で通常の Worker.Execute を最大一回呼ぶ。実応答または通信不成立を別取引で記録 |
| decide | 保存した受領を再検査。根拠付き自己推定の逐語的な Unicode 区間だけを既存の offer と採否の同一取引で提示 |
| inspect | 本人の登録と確定列を再検査。過去の提示、受領原文、archive、別列、実受領の矛盾はエラー |
| recover | 応答があれば同じ採否処理。未消費で有効な依頼は保留。消費済みで応答不明の場合は提示なしで閉じる |

端末出力の `decision=offered` は提示確定。`heard` は相手の実受領行の有無。receiver 本人の別の接続で、次の順に一覧照会と受領を行う。履歴上の実受領は一度。旧 `episode-memory report` は保存済みの提示を再読でき、保存行がない専用 publisher の初回ローカル推論は拒否する。

```sh
"$bin/episode-memory" inbox
"$bin/episode-memory" inbox "$report"
```

取消時は publisher が未使用の取消 ID と安全な正整数の世代を使う。一つの依頼に一つの取消し。対象、ID、世代を PG で確定してから残余内で Cancel を試みる。取消しを確定した取引から task、view、intent、control の発行原文を引き継ぐ。配布先の確認後も、`control.lock` を取得して 4 ファイルの原文を照合し、同じバッファから対象と世代を検査して通知を組み立てる。ロック競合や対象の不一致なら取消 ID ファイルの作成、control 更新、送信を行わない。

`cancellation` は確定済み世代。`cancel_rpc` は照合済み ACK があれば true、通知失敗なら false、通知結果が未記録なら null。ACK の request ID、task、attempt、世代は PG の依頼と取消しに照合し、処分と空でない worker 起動 ID も保存前と再読時に検査する。通信失敗や古い control で権利は戻らない。同じ取消しの再読は再送しない。決定後の取消しは過去の提示を消さない。

```sh
"$bin/report-coordinator" cancel "$report" "$cancel_id" "$generation" "$address" "$coordinator_keys"
"$bin/report-coordinator" recover "$report"
```

## 復旧と証拠

- `emo_delivery.events` は追記専用。各段階を生活ごとに一度、別取引で記録する。本人の `emo_delivery.my_events` を seq 順に読む。body の正本は UTF-8 JSON の bytea。payload は送受信した Envelope の payload_utf8_json、blob は実際に読めた出力の bytes。残りの Envelope 3 項目と長さ、SHA-256、由来、状態と理由、観測した head・時刻を別に追える。候補の再取得はしない。RPC にない lineage とラッパーは認可済み Job からの再構成で、推論の実行証明には使えない。
- 通常の receive では body に `observed` と `evidence` がある。Envelope ありの `observed.rejection` は明示した null または文字列。通信不成立は `transport_error` だけを記録する。cancel_rpc では `acknowledged` に対応する `ack` または失敗診断の `reason` を記録する。提示条件に使う `offered` は decide の処分だけ。
- 実際の U+0000 を含む場合に限り、receive の上記 2 項目、または cancel_rpc の ack か reason を内側の JSON オブジェクトにまとめ、body の `rpc_metadata_json` に文字列として保存する。文字通りの 6 文字 `\u0000` だけなら通常形を保つ。payload・blob は常に元のバイト列を別列に保持する。各 SHA は保存した bytes を対象にする。再読時は内側も復号し、再符号化が保存 bytes と一致することを確認する。欠落、両形式の併存、余分な情報、非正規形、原文や処分との矛盾を拒否する。
- 発行取引前の Linux CLOCK_MONOTONIC の ns から 8,000,000,000 ns を加算する。機器、boot、time namespace と offset が同じ範囲だけを比較し、取得不能、回帰、範囲違い、加算不能は安全側に倒す。再接続や PG 再起動で開始点を動かさない。worker 経過も発行側経過も 8,000 ms **未満**。論理期限は両方とも上端を含み、実際の確定状態から読む。身体・目的の世代は 1、取消世代の初期値は 0。
- 保存順の各 check と同一操作中に実際に得た標本を隣接比較する。同値を許し、終了端ちょうどで失効する。読取失敗の null や一度検出した回帰からは残余を復活させない。別プロセスの未保存の ACK を推定しない。時計の値は保存時の観測であり、単独で時刻の外部証明には使えない。
- receive の `dispatch` には消費時の check に続く 4 標本を保存する。`consume_ack` は CLI 出力の `consume_ack.at`、`submission` は送信前の再照合、`submission_ack` はその読取取引の確定応答、`deadline.read` は残余を計算した実測値。その次に受領時の check を比較する。配送中に別操作で取消や採否が確定した場合は両操作の進行順を仮定せず、受領時点で両方と比較する。送信前の失効なら Execute を行わず、送信後の回帰なら応答原文を保存して提示を拒否する。
- cancel の check は取消直前の保存済み check と比較する。決定済みなら decide も対象になる。cancel_rpc の `notification` は続く `cancel_ack`（CLI 出力の `cancellation_ack.at`）と `deadline.read` を持つ。残余不明なら通知せず、取消世代と通知失敗を残す。両操作とも期限の実読前に止まった場合は `deadline` が文字列 `not_reached`、実読に失敗した場合は `{"read":null}` となる。
- 生活、次に双方の head を branch 順にロックし、READ COMMITTED で再読する。受領と採否の両方で審査し、受領時に失効した提案の昇格を許さない。提示の仮挿入後も時計と配布原本を照合し、失効なら仮挿入と採否を戻して不採用を記録する。期限の評価点は取引内の最終照合。DB 確定応答の観測は CLI の commit_ack、実受領の観測は receiver 側で別に記録する。確定応答や受領までの実時間は保証しない。
- 仮提示を戻した decide は仮提示前の検査値を `tentative`、最終照合を `check` に記録する。再読でも受領時、仮提示前、最終照合の順に検算する。確定した offered 行の `check` は仮提示前の検査値。成功時の最終標本は別途保存されない。
- 発行 ACK 不明なら元の ID で inspect する。未確定なら配送不可。未消費で有効なら同じ issue を照合してから dispatch できる。消費後の再送はしない。配送プロセスが生きている間の照会には inspect を使う。recover は応答不明の配送を不可逆に閉じる場合がある。後着は原文を保持して提示を拒否する。採否 ACK 不明なら inspect または recover で同じ確定を確認する。矛盾した行の自動修復は行わない。

## 検査

通常の検査では通信と PG を起動しない。試験専用の標本列で、同値、正常上昇、逆転、終了端の前後、取得失敗、異なる時計領域を検査する。例えば受領 1 秒、仮提示前 7 秒、最終 5 秒では、保存形を経た再読でも仮提示の巻戻しと不採用を確認する。実時計に故障を起こす試験は含まない。

```sh
cargo fmt --manifest-path crates/report-coordinator/Cargo.toml --all -- --check
cargo clippy --manifest-path crates/report-coordinator/Cargo.toml --workspace --all-targets --locked --offline -- -D warnings
cargo test --manifest-path crates/report-coordinator/Cargo.toml --workspace --locked --offline -- --nocapture
```

専用検査は登録済みの独立した 1 件だけ。通常試験の ignored、対象 0 件、未実施、未回収は合格に数えない。指定 SSD の新規私有先、PG17.12 の bin、同じ私有 CARGO_TARGET_DIR の事前ビルド、接続・モデル変数を除いた登録環境でのみ次を実行する。

```sh
cargo test --manifest-path crates/report-coordinator/Cargo.toml --locked --offline --lib pg17::private_publication -- --ignored --exact --nocapture --test-threads=1
```

検査は 34 生活を作り、発行前の拒否 1 件、採否 33 件、提示と実受領各 3 件、イベント 149 行を照合する。各生活の独立した登録と SHA、DB 行、取引 ID、候補、私有受領、業務表の比較を確認する。追加の 12 件はすべて提示・実受領 0。表の番号はディレクトリと `residentN` に対応する。ケース 23 をケース 1 と同じ再起動で検査するため、DB の生活キーは登録順に 1 が 1、23 が 2、2–22 が 3–23、24 以降は同番になる。`steps.jsonl` に `case_number` と `life` の対応を残す。

| ケース | 検証対象 |
| --- | --- |
| 1 | 権限拒否、発行・配送の競合、通常 guarded の実 mTLS Execute 一回。存在しない専用ファイルで failed と出力 0 を確認。受領確定後・判定前に同じ PGDATA を再起動し別プロセスで復旧 |
| 2 | 実 CLI で発行中の停止、未確定、発行前の差替え、ACK 未利用と復旧。発行後の 4 入力 × dispatch・issue だけは同一 publisher 接続と構築済みの契約を使い、8 回の通常操作を個別取引で拒否する。各拒否理由、原本復元、別接続での行の不変を確認。応答の重複と衝突、判定 INSERT 失敗と提示のロールバック、同時決定、元の 8 秒以内の提示、逐語区間の実受領、旧保存行の再読 |
| 3–6 | 配送中の保留、実 Core 前進、受領の前後と両枝の writer 交代 |
| 7–9 | 実 Cancel、取消し失敗、旧 control、異なる ID・世代・生活、決定後の取消しと再読 |
| 10–14 | 消費後の不明、後着、通信不成立、出力欠落、区間なし、受領時失効後の原本復元 |
| 15–19 | 元の壁時計期限、提示の仮挿入前後の原本変更、未消費失効、発行前の writer 交代 |
| 20–22 | 取消し優先、決定優先で実 Core 前進、更新中の head を待つ決定 |
| 23 | U+0000、文字通りの `\u0000`、非 ASCII を含む合成 failed。実 PG 再起動の前後で原文と理由を照合、at_receive.failed |
| 24–26 | schema_id、schema_digest、payload_sha256 を個別に破損。payload を保存し blob なし、at_receive.invalid_response |
| 27–28 | 提案の取得済み blob と拒否理由、同一受領と 4 種の単独改変、at_receive.rpc_rejected。通信診断のみの at_receive.no_response |
| 29 | 外側照合の直後に別 attempt の整合する task・control に交換。対象不一致を送信前に検出。復元後も PG 取消しを維持 |
| 30–33 | 取消通知結果の合成入力。U+0000 入り失敗診断、文字列 offered、U+0000 入り起動 ID の ACK、誤った attempt の ACK。対応する ACK だけを成功とする |
| 34 | control.lock 競合。29–34 の採否はすべて cancelled |

正常提案の値はテスト専用の独立した v2 入力。合成入力のケースも実際の取引、送信前照合、期限算出を通し、その標本を保持する。標本自体から RPC の実行は推定しない。受領以後は通常の検査・PG・採否・inbox を通す。配送の保留は消費確定と受領の間で行う。実提案、実推論中の重なり、資格の証拠には数えない。専用検査が開始する実通信は当該 guarded worker の loopback だけ。実モデル、代用デコーダー、外部送信は使わない。

EMO_REPORT_ROOT 内の新規ディレクトリを開始時に表示する。steps.jsonl、commands、executables.json、各生活の journal.json と原本、停止済み PGDATA を非公開で保存し、最後に complete.json を確認する。検査開始から停止・回収・記録まで 1,200 秒以内、1 回 2 GiB、4 回合計 8 GiB。途中でも時間、容量、空きを確認し、1,060 秒または 1,536 MiB で余裕を残して停止する。起動した子だけを回収する。上限、回収不明、同因 2 回は設計へ戻す。ビルド増加は別途 16 GiB 以内。

## 実提案を確認する後続条件

T10c の採用済み同一 commit で、別の変更なし feature を事前登録する。通常実行物と両 lock、実効環境、専用 SSD・PG、回数と時間、保存先、推論と通信の重なりを独立に観測できる条件と実コマンドを固定する。登録済み Qwen GGUF は 491400032 bytes、SHA-256 は `74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db`、llama-completion は `b1d24dcab32f1e1fcdf4f76b74c12554d98d942f95041f5e7bb2dba8a99f3fb0`。実提案の私有受領、別の依頼で Execute 中の同じ生活の前進と旧版拒否、受領後・決定前の PG 再起動、重複時の再読を元の 8 秒で確かめる。F07goal と実行枠、入力、測定、結果は共有しない。旧試行、封印、保留、正式判定は維持する。
