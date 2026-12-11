# Ordinary death and explicit respawn

Both Azalea client entry points install the standard pinned client and bot plugin groups with AutoRespawnPlugin disabled. The ordinary RespawnPlugin remains installed. The dedicated lifecycle connection records its own death, holds the dead body and sends one PerformRespawnEvent only after the coordinator receives the exact claimed PostgreSQL outbox payload.

The probe uses an isolated loopback Pumpkin world, an offline player and the reference PostgreSQL store. It extends the committed ordinary-action gateway and has no body-life or meal-runner dependency. Choose a new output directory. The port must be unused. Install the pinned Azalea toolchain and build the existing emo-store and emo-contracts binaries from the stable workspace first.

```sh
cargo +nightly-2026-12-09 test --locked
cargo +nightly-2026-12-09 clippy --locked --all-targets -- -D warnings
cargo +nightly-2026-12-09 build --locked --bins
export EMO_DATABASE_URL='host=/path/to/pg-socket port=55433 dbname=emo_reference_demo'
target/debug/gateway-trial respawn /absolute/pumpkin /absolute/emo-store /absolute/emo-contracts /absolute/new-trial 25831
target/debug/gateway-trial respawn-read /absolute/emo-store "$(cat /absolute/new-trial/scope.txt)"
```

The reader takes the PostgreSQL agent and branch from the fixed player profile and supplied scope. It reads immutable historical frames, resolves their input observations, compares the predeath episode to the initial observed inventory and position, and reports outbox delivery states. Its result is usable in a fresh process with the store and scope alone. The observer process receives no database credentials. The fixture controller owns the console and PostgreSQL writer. Console use consists of initial inventory provisioning, inducing the two test deaths, querying independent entity data, and clean shutdown.

The experiment records a single source session and disjoint embodiment epochs. An own combat-kill packet, own SetHealth zero or own protocol-777 living metadata health zero can mark death. The dead gate rejects stale ordinary actions. A live body rejects respawn. On the observed death the coordinator commits a new body epoch. After a two-second dead hold the gateway grants one bounded dispatch window for that death. Re-reading the grant preserves its original limit. The controller validates the v2 ActionIntent against the registered schema and commits it with immutable input and outbox bytes. The final enqueue compares session, actor, branch, writer, body epoch, source event and original tick/wall window under the ECS write guard. Respawn and post-respawn look use standard local player messages.

A clientbound Respawn advances the epoch again while the body remains fenced. Release requires a newer own absolute position packet, positive absolute own health, and a complete 46-slot inventory from the current body. The health source is recorded independently of nutrition and saturation. Pumpkin can send its health reset through protocol-777 own living metadata index 9. An observer's health, a schema default or a previous body's SetHealth does not satisfy resynchronization. A packet gap fences earlier admissions. The existing ordinary placement and drop helpers check the body gate under their final ECS guard. Those independent single-action fixtures use their birth epoch. Any future meal dispatcher must apply the same body-epoch guard in its final enqueue lock before it can be joined. The lifecycle scenario also selects an ordinary look on the readmitted body and checks the server's rotation before confirming it.

The first request gets a confirmed receipt from attributable post-request evidence. For the second request a separate coordinator process claims the outbox, flushes the player command and exits with status 75 before receiving the result. Recovery starts the read-only reader, acquires a new database writer epoch and attempts the original store claim. PostgreSQL refuses to issue it a second time. Fresh own observations can re-establish the current body's state while delivery of the lost request remains UNKNOWN. The retained server logs and database frames distinguish that state from confirmation. The durable predeath episode and identity survive both cycles. The full resident learner, complete autobiographical store, process loss of both sides, multiplayer policy and broader official G05 acceptance remain outside this experiment.

The gateway independently counts the ordinary outbound PerformRespawn packets for its local client entity. The two holds require cumulative counts of zero and one, respectively. The corresponding server responses require counts of one and two. The additional normal look uses the ordinary rotation packet with direction derived from the local eye position and the target, and local movement flags. Its server rotation oracle must agree within 0.1 degrees. The two earlier local-look variants returned zero server rotation and are retained as failed trials. They establish no physical look execution.

### Writer admission and abandoned local enqueues

The lifecycle coordinator gives its own player a private Unix datagram endpoint. A dispatch on the ordinary stdin channel asks the controller to verify the current PostgreSQL writer for the same individual and branch, the exact claimed intent bytes and message ID, and the absence of a previous admission or receipt. The controller reserves a durable, single-use ticket on a second local connection, then sends a permit while retaining the branch's takeover mutex. The acting player checks its original tick and monotonic expiry and its current ECS body under the write lock. Its permit also expires 600 ms after the request began. The player acknowledges the local queue boundary before returning its result. World observation and reconciliation run outside this interval. An independent Core commit on this branch can advance while a takeover is waiting.

The authority waits up to 750 ms for acknowledgment. If the response is lost, it signals the owned process through a Linux pidfd and waits up to one second for exit. A dead database session, failed termination or interrupted supervisor can leave the ticket open. A replacement writer then fails closed. An existing Core writer can continue committing independent state. The receipt remains UNKNOWN until separately attributable evidence exists. To close an abandoned interlock after shutting down the owned player, run the local recovery command and acquire a fresh writer.

```sh
emo-store recover-enqueue RespawnPlayer "$scope" "$action_id"
emo-store acquire RespawnPlayer "$scope"
emo-store outbox RespawnPlayer "$scope" "$action_id"
```

Recovery checks the recorded machine, boot, PID namespace, user, PID and process start ticks before accepting exit or PID reuse. This supports a private Linux host with a stable unique machine ID, trusted procfs, fixed host identity and the same unprivileged account. Acquisitions use the database trigger installed by schema migration 2, including the legacy INSERT/UPSERT route. Shut down legacy actuator programs before upgrading. Migration 2 excludes every already claimed legacy operation from future admissions. Historical delivery and read APIs remain available. The resource, placement and drop dispatchers need their own integration with this authority.
