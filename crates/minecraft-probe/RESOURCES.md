# Ordinary survival resource trial

A fresh protocol-777 Pumpkin world supplies a lit platform and one oak log. The fixture owner sets the spawn point above the log, enables ordinary survival mining there with `spawn_protection = 0`, saves the world and restarts the server. A separate setup account loads the chunk. `ResourcePlayer` first joins after setup and uses the pinned Azalea client with automatic respawn disabled. The survival player receives its own inventory, first-surface sight and locally relevant game packets. Only the controller receives the PostgreSQL connection or server console.

Build the ordinary probe and the project's existing Rust store CLI. Supply a private local PostgreSQL database, an unused port for each run and a fresh output directory.

```sh
cargo build --locked -p persistence
cargo +nightly-2026-12-09 build --manifest-path crates/minecraft-probe/Cargo.toml --locked --bins
export EMO_DATABASE_URL='host=/path/to/pg-socket port=55433 dbname=resource_trial'
PROBE=/absolute/probe-target/debug/gateway-trial
STORE=/absolute/core-target/debug/emo-store
"$PROBE" resources /absolute/pumpkin "$STORE" /new/output/success 25829
"$PROBE" resources-interrupt /absolute/pumpkin "$STORE" /new/output/interrupted 25830
"$PROBE" resources-read "$(cat /new/output/interrupted/scope.txt)"
```

The three possible steps are `break`, `grid` and `take`. The player looks down at one visible log and verifies the crosshair, living survival body, current empty inventory and unexpired grant inside the ECS write guard. It starts ordinary mining with Azalea's forced targeting disabled. Confirmation requires a newer server block update to air, an item entity spawned in that block, its one-log metadata, a pickup packet for that entity by this player and a one-log inventory delta. A fresh login observes the acquired log before crafting.

The player swaps its occupied hotbar slot into slot 1 of its own 2×2 crafting menu. It waits for a complete menu with one log in the grid and four oak planks in the result. A separate authorized shift-click on the result must yield four stored planks and remove the input and output stacks. Each receipt retains the packet watermark at enqueue and the subsequent inventory revision. The controller stops and restarts the server once more. A separate ordinary login rereads the resulting stock, with a count-only console query as an independent oracle on the successful branch.

Each intent is committed on the trial's original `(ResourcePlayer, resources-…)` PostgreSQL branch using its stable step ID. A successful one-time claim precedes each local input. The lifecycle admission service rechecks the current writer, exact claim bytes and unused operation for that same branch over the acting player's inherited private socket. The takeover mutex covers the final local ECS enqueue and acknowledgment. Independent Core revisions can advance on the same branch during this handoff. World observation, inventory pickup and durable receipts run outside it. A second Core frame can therefore be committed between two resource revisions. The controller retries a revision conflict while the unpublished proposal is fresh, and cold inspection follows the ordered immutable resource frames across intervening revisions. The read-only setup and cold readers receive no private admission socket. Linux same-host assumptions and explicit abandoned-ticket recovery are described in RESPAWN.md. The player checks its body generation and deadline again before enqueue. A later writer can fence a still-outstanding receipt, leaving its claim unresolved. The controller journals the ordinary receipt and confirms the exact bytes. Cold inspection uses the existing store schema in a read-only transaction and checks the committed payload, claim, receipt and physical observations.

The interruption case terminates the player process after the server's grid result appears and before the player emits a receipt or requests the result click. The controller acquires a new epoch and checks that a second claim yields no payload. The fresh login reports the actual inventory independently of the unresolved click. The retained status stays UNKNOWN.

The packet and slot checks cover one survival account, one visible oak log and this two-click vanilla recipe on private local hosts. Training, general crafting, concurrent players altering the fixture, and distributed failure recovery require separate evidence.
