# Local reference life

`emo-local-runner` schedules the existing synthetic energy-world loop in `reference-run` and opens the actual `emo-observer` for its fixed individual and branch. Startup, status, and recovery report `REFERENCE_ONLY`. This profile runs on a single Linux host with PostgreSQL 17 and a local Unix socket.

## Prepare the two database connections

Use a dedicated database and an operator login that can create the reference schemas. Create a separate login for the observer with SELECT on the Core tables. For example, after creating a fresh database and configuring socket authentication for both local logins, run the following with the operator connection. Configure the observer login with your local database administrator if it already exists.

```sh
cargo build --locked -p persistence -p observer -p emo-local-runner --bins
export EMO_DATABASE_URL='host=/run/postgresql dbname=emo_local_life user=life_operator'
./target/debug/emo-store init
psql "$EMO_DATABASE_URL" -c 'CREATE ROLE life_observer LOGIN'
psql "$EMO_DATABASE_URL" -c 'GRANT USAGE ON SCHEMA emo_store TO life_observer'
psql "$EMO_DATABASE_URL" -c 'GRANT SELECT ON ALL TABLES IN SCHEMA emo_store TO life_observer'
export EMO_OBSERVER_DATABASE_URL='host=/run/postgresql dbname=emo_local_life user=life_observer'
```

Supply connection passwords through your local secret-management setup when using SCRAM. Both connection strings must resolve to the same socket directory, port and database. The runner checks the observer role and probes its immutable genesis export before advertising the UI. Keep the two compiled executables `emo-local-runner` and `emo-observer` in the same directory.

## Start, inspect, stop and resume

Use a new directory outside the checkout with an existing private parent. The first command stays in the foreground. Use a second terminal with the operator connection and the same state path for status and stop.

```sh
mkdir -p -m 700 "$HOME/.local/state/emo-runs"
life="$HOME/.local/state/emo-runs/reference-01"
bin=./target/debug/emo-local-runner
"$bin" start "$life" demo reference --steps 3 --interval-ms 1000
```

```sh
life="$HOME/.local/state/emo-runs/reference-01"
bin=./target/debug/emo-local-runner
"$bin" status "$life"
"$bin" stop "$life"
"$bin" resume "$life"
```

Open the loopback address from the startup message or `status.observer_url`. The observer serves the actual PostgreSQL frame and source bytes at `/export/state/REV`, `/export/command/MESSAGE`, `/export/input/ID` and `/export/receipt/MESSAGE`. The individual, branch and request ID are visible in the selected frame. The UI remains available after the configured number of steps. Stop from the operator CLI or send SIGINT or SIGTERM to the foreground owner. Reopening a completed budget reopens observation and preserves the same terminal revision.

A budget is 1–128 logical requests per life. The 50–60000 ms interval starts after the preceding operation completes. There is one outstanding logical operation at a time. A UUID assigned in PostgreSQL binds the private state directory, source version, database identity and budget to the life. Each ordinal uses that UUID for one stable request ID. A private file lock and a database session lock exclude a second runner. Different branches keep independent progress. Status reports the source fingerprint, source base, executable digest, actual accepted frame count, head digest, outstanding request, outbox delivery and current observer URL. The runner persists no database credentials in its files.

## Recovery

On cold resume the runner checks the persisted scope, release and database identity, verifies its last locally accepted revision, and checks each stored transition and digest from genesis. The current code accepts runner configuration version 1 with its recorded source fingerprint. The observer child exits with the owner, including abrupt owner loss. A new owner uses a new ephemeral observer port and stop-generation token. Control uses only the account-owned 0700 state directory. Read-only access to the observer URL does not grant a stop command.

For a repeatable interruption drill choose `--pause-after selection`, `claim`, or `effect` on a fresh start. The operator can inspect the selected frame, stop or terminate that process, and resume from another. `resume` invokes the existing reference recovery operation with its original request. A PENDING selection stays pending. A claim without a matching world receipt stays UNKNOWN and blocks later steps. A matching recorded world effect is reconciled once and advances the same budget. These cases preserve the existing reference world's recovery semantics.

Run the separate-process integration tests with the operator and observer connection strings pointing to a disposable database provisioned as above.

```sh
cargo build --locked -p observer -p emo-local-runner --bins
cargo test --locked -p emo-local-runner --test process -- --ignored
```

This profile covers a dedicated local reference life, including the synthetic action, recorded outcome, and read-only observation. Learned-model execution, Minecraft, multi-host failover, and LIVE birth require their own profiles.

The reference base identifies the source revision used to start development of this profile. The source fingerprint identifies the built runner and the reference-run, persistence and value-formation sources, including the SQL migrations, package manifests, workspace lockfile and pinned toolchain. Paths and original bytes are hashed in deterministic order. The runtime also records the SHA-256 of each running executable. Keep the original build to resume a life if its recorded fingerprint differs.

同じ個体のT11r反省履歴・研究者注釈をブラウザー内で読む場合は、既存の `EMO_OBSERVER_DATABASE_URL` に加えて `EMO_REFLECTION_READER`、`EMO_REFLECTION_PASSWORD`、`EMO_REFLECTION_RUN` を起動またはresume時に設定する。観測子プロセスが同じDBの登録済み読取loginで問い合わせる。通常の「履歴」で版を開き、「振り返りと注釈」を選ぶ。これらの環境変数はlife.json・runtime.json・個体の入力には保存されない。スキーマ、権限、時点指定の詳細は `crates/observer/README.md` に記載した。
