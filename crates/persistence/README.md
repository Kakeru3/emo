# PostgreSQL 状態保存

`persistence` と `emo-store` で、一つの個体・branch の入力受領から revision 確定、配送状態の照会、保存値の読出しまでを実行できる。読出す状態は呼出側が直列化した原本と同じバイト列である。既定の raw 保存では各 revision を完全な形で保存する。新しい専用 DB では anchored-v1 を選べる。

## 準備

PostgreSQL 17 のローカル Unix ソケットと専用の空データベースを用意する。接続ロールに初回の schema 作成権限が必要。測定時の組合せは Rust 1.100.1 と PostgreSQL 17.12。たとえばローカルサーバーのソケットが `/run/postgresql` にある場合、リポジトリ直下から以下を実行する。

```sh
createdb -h /run/postgresql emo_store_demo
export EMO_DATABASE_URL='host=/run/postgresql dbname=emo_store_demo'
```

## 操作例

各コマンドは新しいプロセス・DB 接続で実行される。新しい agent 名で繰り返せる。

```sh
set -eu
store() { cargo run --quiet --locked -p persistence --bin emo-store -- "$@"; }
work=$(mktemp -d)
agent="demo-$(basename "$work")"
branch=main
printf '{"tick":1}\n' > "$work/event"
printf '\000\377state\n' > "$work/state"
printf 'synthetic-step' > "$work/action"
printf 'synthetic-receipt' > "$work/receipt"

store init
epoch=$(store acquire "$agent" "$branch")
store ingest "$agent" "$branch" "$epoch" r1 world 0 boot1 eyes eye-boot1 1 "$work/event"
store ingest "$agent" "$branch" "$epoch" r1 world 0 boot1 eyes eye-boot1 1 "$work/event"
store pending "$agent" "$branch"
hash=$(sha256sum "$work/state" | cut -d' ' -f1)
store commit "$agent" "$branch" "$epoch" 0 tx1 "$work/state" "$hash" --input r1 --message "step1=$work/action"
store lookup "$agent" "$branch" tx1
store replay "$agent" "$branch" 1 > "$work/replayed"
cmp "$work/state" "$work/replayed"
store input "$agent" "$branch" r1 > "$work/recovered-input"
cmp "$work/event" "$work/recovered-input"

store outbox "$agent" "$branch" step1
store claim "$agent" "$branch" "$epoch" step1 > "$work/claimed"
cmp "$work/action" "$work/claimed"
store outbox "$agent" "$branch" step1
store confirm "$agent" "$branch" "$epoch" step1 "$work/receipt"
store outbox "$agent" "$branch" step1
```

2 回の ingest は同じ ingest_seq を返し、2 回目の duplicate は true になる。入力は commit が確定した時に pending から外れる。同じ record_id または同じ世界・送信元の 6 項目 tuple に別の内容が届くと、原本を保持したまま到着 bytes と tuple を隔離テーブルへ記録する。ingest_seq には rollback や再送で欠番が生じる。

`commit` の先頭の版番号は期待する前 revision。1 回の取引で最大 32 入力の適用順、state bytes と SHA-256、message ID と payload、head 更新を記録する。Rust API の `frame` は commit ID と関連入力・message ID も返す。応答が失われた場合は同じ commit ID を `lookup` し、元の revision を読む。最新状態の読出しは `replay AGENT BRANCH` を使う。読出しでは再計算や外部送信を実行しない。

配送の照会結果は順に PENDING、UNKNOWN、CONFIRMED になる。claim は DB に取得を確定してから payload を返す。標準出力への書込みや後続の送信に失敗しても UNKNOWN が残り、2 回目の claim を拒否する。confirm には照合を行った呼出側が根拠 bytes を渡す。同一根拠は再受領でき、異なる根拠への書換えは拒否する。照合できない間は UNKNOWN のまま保持する。

`acquire` は再起動・引継ぎのための明示操作で、実行のたびに旧 token を失効させる。取得前に確定済みの UNKNOWN は新 writer から照合できる。旧 epoch の PENDING は記録を残し、古い命令の claim を拒否する。Gateway の世代合意と再検証、照合の根拠収集、実際の送信は後続統合の範囲にある。

## 実 PostgreSQL 試験

専用 DB に対し、接続ロール自身の試験用 backend を切断する。各試験が一意の agent を作る。以下は用意済みの使い捨て DB を指定する例。

```sh
export EMO_TEST_DATABASE_URL='host=/run/postgresql dbname=emo_store_test'
cargo test --locked -p persistence --test postgres -- --ignored
```

試験は二重取得、同じ前版の競合、二重 claim、入力競合の隔離、制約違反による取引の rollback、outbox 書込み待機中の backend 切断、再接続時の UNKNOWN と入力の一度限り適用、過去版の exact bytes を検査する。通常の `cargo test` では上記の実 DB 試験を明示的に ignore する。

## 統合に残る範囲

v1 SQL migration は専用 schema `emo_store` を作り、適用した SQL の SHA-256 を検査する。全 revision・入力・意図・receipt は追記保存する。現段階ではローカルの信頼済み coordinator が、入力の認証・schema 検証と安定した message ID の割当てを担う前提である。typed Core と信用台帳、外部 blob の参照閉包、Parquet、実世界を含む checkpoint、v1→v2 の個体移行、mTLS/権限分離、LIVE 時の復旧・性能評価は今後の統合項目である。

## Exact frame storage profiles

A schema’s frame storage profile is fixed during its first initialization. For `anchored-v1`, create a dedicated PostgreSQL 17 database and run the initializer before other services set up their schemas. A stock database with the default empty `public` schema and PL/pgSQL is ready. A pre-existing application schema (even an empty one), table, view, function, type, additional extension, or large object causes initialization to return the database name and an existing object. Keep that database intact and point `EMO_DATABASE_URL` at a newly created database. Use `createdb -T template0 emo_anchored` if your site's default template includes application objects.

Concurrent store initializers serialize their profile choice. Other services can create their objects after the first initialization. The default creates the original raw schema. An explicit conflicting profile returns an error. Reopening with the argument omitted detects the installed profile. The original shared migration SQL and the raw table are preserved. The optional profile registers its own SQL digest independently of the common migration sequence.

A logical replication subscription assigns its receiving database to a service as soon as the subscription is created. For example, a disabled warehouse subscription in the selected database prevents first-time `anchored-v1` initialization even before it receives any rows. The check reads the subscription name and database ID from public catalog metadata. A subscription in another database on the same server permits initialization here. A replication slot tracks a consumer's position and can be provisioned ahead of time for a new dedicated database. A slot alone permits initialization.

```sh
export EMO_DATABASE_URL='host=/run/postgresql dbname=emo_anchored'
cargo run --locked -p persistence --bin emo-store -- init --frame-storage anchored-v1
cargo run --locked -p reference-run -- init resident main
cargo run --locked -p reference-run -- step resident main first
cargo run --locked -p persistence --bin emo-store -- replay resident main 2 > frame-2.bin
```

Alternatively initialize both the store and reference branch with `reference-run init resident main --frame-storage anchored-v1`. Use `--frame-storage raw` to explicitly require the original profile. Take a PostgreSQL backup of the whole store using the ordinary backup/restore tools. A logical export that selects only `core_frames` contains just frames; full recovery also needs head, journal, outbox, receipts, profile DDL, access grants and other application data.

### Physical representation and compatibility

The primary physical key is still agent, branch and revision. The first revision of every 64-revision group is stored in full. Other frames may use a literal byte stream and ordered pairs of signed start and positive length. A nonnegative start indexes the full anchor. A negative start encodes a literal offset as `-1-start`. Each delta pins the original anchor revision and full raw SHA-256. The SQL constraint binds it to that branch and the scheduled full anchor. A historical read requires at most the target and one full anchor. The Store uses a full frame if either input falls outside the 16-byte to 8-MiB indexing window, no smaller recipe is found, or encoding reaches the 4,096-span budget. The full representation retains PostgreSQL's existing bytea size limit.

The public SQL relation `emo_store.core_frames` has the same columns, in the same order, with full original `state_bytes` and SHA-256 `state_digest`. The SQL reconstruction checks copy ranges, raw size, actual anchor SHA-256 and the complete materialized digest. The insert trigger validates each record inside the head-locked Store transaction before publishing head, consumed inputs or outbound messages. Existing claims, receipts and writer acquisition retain their original ownership and transaction rules. Unchanged metadata-only queries can read writer epoch and commit identity without constructing the byte payload. The observer, reference-run, ordinary replay and the separate Parquet exporter can issue their existing logical reads.

The optional profile implements this public relation as a view. DDL that needs a table, such as a foreign key target, uses the actual physical key `emo_store.anchor_frames_v1(agent_id,branch_id,revision)`. The supplied annotation installer handles each profile. Database tools should measure physical size on that table, including its index and TOAST, and include `frame_storage_registration` when reporting total size. The regular read role only needs its existing schema and public-relation grants. The normal anchored Store writer also needs `INSERT` on the physical table and `SELECT(agent_id,branch_id,revision,literal_bytes,state_digest,raw_size)` there. Existing head/journal/outbox privileges still apply. The schema and profile registration remain operator-owned. Simple direct inserts of original state bytes through the view require both view and underlying insert privileges and store one full frame. Use the current Store API for automatic recipe encoding. Existing raw databases retain their original table and grants. Application grants, triggers and policy settings are never copied into a new database implicitly.

The schema uses PostgreSQL’s existing per-value TOAST storage for the literals, span arrays and anchors. The cross-revision saving comes from storing unchanged spans once per anchor. SQL functions run with caller privileges and a fixed search path. No server-side extension is required. [PostgreSQL 17 TOAST](https://www.postgresql.org/docs/17/storage-toast.html) · [Views and permissions](https://www.postgresql.org/docs/17/sql-createview.html) · [Binary aggregation](https://www.postgresql.org/docs/17/functions-aggregate.html) · [ALTER TABLE](https://www.postgresql.org/docs/17/sql-altertable.html)

### Reproduce the storage comparison

Use two fresh disposable destination databases, the same source agent/branch and the same committed revision count. The Rust measurement example copies only frame payloads and original writer/commit identities so that journal population cannot confound frame-size comparisons. Its source transaction is read-only repeatable-read. Load refuses an existing destination store. Verify compares every raw byte, SHA-256 and writer/commit identity through the public SQL surface and samples 64 independent client connections. Example numbers below are a single local release-build run at 1,025 revisions, 347,254,474 source bytes. Ordered tests of complete reference lives separately exercise inputs, outbox and crash recovery.

```sh
export EMO_FRAME_SOURCE_URL="host=/run/postgresql dbname=reference_history options='-c default_transaction_read_only=on'"
export EMO_TEST_DATABASE_URL='host=/run/postgresql dbname=empty_anchored'
cargo run --release --locked -p persistence --example measure_frames -- load anchored-v1 profile reference 1025 > writes.csv
cargo run --release --locked -p persistence --example measure_frames -- verify anchored-v1 profile reference 1025 > reads.csv
cmp writes.csv reads.csv
```

| PostgreSQL 17.12, local Unix socket | Raw | Anchored v1 |
| --- | ---: | ---: |
| Physical frame table, TOAST and all frame indexes (bytes) | 41,443,328 | 8,257,536 |
| All store user tables and sequences, including indexes/TOAST (bytes) | 41,705,472 | 8,552,448 |
| Synchronous commit p50 / p99 (ms) | 8.195 / 25.653 | 9.251 / 18.015 |
| Verified single revision on fresh client, p50 / p99 (ms) | 4.819 / 8.440 | 10.317 / 16.825 |

The anchored history used 17 full anchors and 1,008 one-hop deltas, with no extra full fallbacks. The random-read samples exclude connection establishment and follow the sequential verification pass. A separate read of revision 1,013 used a fresh server and client, with OS file cache retained. Write samples include head lock through synchronous commit; load ran without intentional contention. Timing varies with host workload. These measurements cover one synthetic frame corpus, exclude WAL, catalogs, backup files and other databases, and do not establish P06 or physical-world recovery.

Use `EMO_TEST_ANCHORED_DATABASE_URL` for the focused `cargo test -p persistence --test anchored -- --ignored --nocapture` test. The existing persistence and reference-run PostgreSQL tests can also use a dedicated preinitialized database of either profile via `EMO_TEST_DATABASE_URL`.

The Rust encoder looks up nearby anchor positions using a partition search over ordered offsets. The measurement program explicitly starts a read-only repeatable-read source transaction with the pinned PostgreSQL client. [Rust slice partition search](https://doc.rust-lang.org/std/primitive.slice.html#method.partition_point) · [rust-postgres transaction builder](https://docs.rs/postgres/latest/postgres/struct.TransactionBuilder.html)

## 物理受信者を一度だけ予約する検証用 DB

通常の `init` と `init_with_frame_storage` は従来の 2 件の登録を使う。
新しい私有 PG17 DB で、無害な局所信号の実験に限って
`Store::init_with_receiver_reservation(FrameStorage::Raw)` または
`Store::init_with_receiver_reservation(FrameStorage::AnchoredV1)` を選べる。
空の確認、既存 2 件、選択した保存形式、0003 の登録と制約を共通の初期化ロック内で一括確定する。
選択済みの保存形式の変更や通常 DB からの変換には対応しない。
専用 DB では `claim`、`confirm`、従来のローカル投入の経路を閉じる。
新しい専用 DB での照会・退役は
[受信者の予約と検証手順](../receiver-reservation/README.md) を参照。
旧 `recover-enqueue` が閉鎖済みの境界を読んで成功しても物理的な保持は残り得る。
