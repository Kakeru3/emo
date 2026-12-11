# Ordinary player actions on the private Pumpkin fixture

The researcher runs a fresh, loopback-only world and two ordinary offline accounts. The fixture seeds a platform, one luminous target, and three stone and three apples for ActPlayer. The owner controls only setup and read-only server checks. The action subprocess receives its own inventory, local sight and an approved intent on stdin. ReceivePlayer has a separate client process and sees its own inventory. The experiment owner has operating-system access to all audit files.

From the project root, build the store, then build the independent probe with its pinned toolchain. Use a disposable directory that does not yet exist, an unused loopback port, and a local PostgreSQL database that the experiment may write.

```sh
cargo build --locked -p persistence --bin emo-store
cd crates/minecraft-probe
cargo +nightly-2026-12-09 build --locked --bins
EMO_DATABASE_URL="host=$PGSOCKET port=$PGPORT dbname=$PGDATABASE" \
  "$PROBE_TARGET/debug/gateway-trial" actions "$PUMPKIN" "$EMO_STORE" "$NEW_TRIAL_DIR" 25761
```

Use `CARGO_TARGET_DIR=$PROBE_TARGET` for the probe build. Pumpkin is revision `78a398a077bf4dbc74e42f718a9b042478a47a65`, and Azalea is `d9735f79bb9837503eb4e72af2090d8c1ed2aee7`. Both speak Java protocol 777. A complete trial writes `report.json`, exact input and receipt bytes, private evidence files, console commands, server output, binary hashes, and a store scope for subsequent inspection.

| Action | Precondition and player input | Required evidence |
|---|---|---|
| Place one stone | Own hotbar has stone. A luminous cube appears in the filtered sight frame. The ordinary crosshair hits its north face immediately before right-click. | The isolated server's block check changes from air to stone at [8,201,7]. A fresh actor login counts two remaining stones. |
| Drop one apple to the waiting player | Own hotbar has apples. ActPlayer faces the fixture's receiver and sends one ordinary Q-key drop. | Sender reconnects with two apples. The receiving ordinary session moves from zero to one apple and records a personal pickup event of amount one between its two inventory revisions. A further receiver login and the server's count-only query both find one apple. |
| Connection lost after a second drop | The owner commits and claims another ID, then the player disconnects after a single Q input. | A second claim returns no bytes. A fresh inventory is recorded and the store retains UNKNOWN. |

The coordinator stores each intent and the associated state in one PostgreSQL commit, claims the exact bytes, checks UNKNOWN, and only then writes to the player's stdin. The three-second deadline starts before the proposal is printed. After the claim returns, the actor holds one ECS write lock while it verifies the current world, observed inventory revision, selected slot and exact item stack. Placement also verifies filtered sight and the crosshair under that lock. Each branch checks the original monotonic deadline immediately before enqueuing its ordinary input. The drop uses Azalea’s normal outbound packet command with the write guard already held. Successful reconciliation writes an audit evidence object and commits only a reduced receipt, with writer and embodiment epochs, action and step IDs, resource status and the evidence reference. Full receiver inventory and server commands stay in researcher files. Per-session inventory revisions are client packet sequences. A reconnect supplies a new session and revision. The initial sender sample after Q can remain stale, and a placement can invalidate the cached menu. The fresh-login inventory measures both independently.

This reference profile covers fixture placement, dropped-item pickup and disconnect uncertainty. Mining, crafting, food use, general recipient selection, multiwriter or concurrent movement reconciliation, death/respawn and production gateway authentication remain outside its measured scope. The reduced receipt format and the per-trial store branch support this experiment. Full 05/09 records, world clocks and production coordinator integration require their own paths. Client output and the store receipt provide separate data from the researcher's `report.json`.

## Recorded run

The trial on port 25761 used store branch `world-actions-1796988008378724444`. The server confirmed air then stone. Its count-only queries returned two stones and later two apples for ActPlayer, and one apple for ReceivePlayer. After the lost response the actor reconnected holding one apple. The second drop remained UNKNOWN, including after reconnect. The tested Pumpkin binary SHA-256 was `220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9`. The report SHA-256 was `fe38b871b890bc3acbd91a64976d14fce2e26dfb0d2cc7669c8a3de46ad8e1b2`.

The harness also runs a negative placement case in the same private world. The owner applies Blindness before the actor selects a target. The actor must end with an empty proposal stream, and the server must still observe air before the ordinary positive placement. If a sight restriction arrives while an already proposed action is awaiting its store claim, the client resamples filtered sight, checks the crosshair and submits its right-click under one ECS lock.

The receiving area has a west wall behind ReceivePlayer. Pumpkin applies a small random horizontal and vertical velocity to a thrown item and a 40-tick pickup delay. The wall keeps ordinary drops in the receiver's reach while those ticks elapse.
