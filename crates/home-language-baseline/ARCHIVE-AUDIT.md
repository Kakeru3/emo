# Checking a frozen trial from the joined workspace

Run the Rust tests and strict Clippy from the workspace root. All commands below use a populated offline Cargo cache. The archival reader runs without the model or a Minecraft connection.

```sh
cargo test --locked --offline -p home-language-baseline --all-targets
cargo clippy --locked --offline -p home-language-baseline --all-targets -- -D warnings
```

The independent Rust reader checks the published registration, three T12f archive roots, 192 request identities and schedules, reference choices and retrieval costs, role-conditioned memory from the original observations, prompt bytes, decoder outputs, deadlines, token counters, action and time receipts, denominators, missingness bounds and matched control counts. The original producer's `verify` command additionally reconstructs every world, rendered input and three-event physical receipt in its original checkout.

The audit was added after registration and leaves the study inputs intact. It checks byte identity and internal consistency of local evidence. Independent treatment qualification and official R09 evidence remain pending.

## Separate acquisitions

Use the original T12f pilot for `T12F_PILOT`. Set `FIRST_TRIAL` to the interrupted archive root and `REPEAT_RECORDS` to the directory containing its inventory, repeat declaration and `replication/`. The first attempt has no summary or terminal clock. Its pre-replication inventory has SHA-256 `f22552042fa578a9b7849605d659ec93fa264ba86c847cd02eff6797f65a684e`. The repeat declaration has SHA-256 `bc094d7790a4e9405f77b7fc43e4350ca69e1d7f380924299580f8e13efec2ec`. The acquisitions share a registration and keep separate evidence and denominators.

```sh
pin=bb577b78ea10e12652c590f17ef9680bf45c7c7cfecd3cb27f770e75f5d78184
cargo run --locked --offline -p home-language-baseline --example audit-trial -- interrupted-original "$T12F_PILOT" "$FIRST_TRIAL" "$REPEAT_RECORDS" "$pin"
cargo run --locked --offline -p home-language-baseline --example audit-trial -- same-source-repeat "$T12F_PILOT" "$REPEAT_RECORDS" "$pin"
cargo run --locked --offline -p home-language-baseline --example audit-trial -- interruption-negatives "$T12F_PILOT" "$FIRST_TRIAL" "$REPEAT_RECORDS"
```

The first mode returns a JSON disposition for every scheduled input. It checks each completed result against decoder bytes and a physical receipt, and each interrupted input against its prompt and preserved files. Unstarted rows require registered inputs and no acquisition artifacts. Open and unstarted rows omit elapsed time, token counts, slot and consequence. The second mode verifies the repeat including its terminal receipt and clock.

The third mode verifies the original first, then checks eight rejection cases. It uses disposable copies for altered decoder bytes, an invented row, fabricated open-row and summary files, missing completed evidence and a changed declaration. It also tests a wrong pin and presenting the interruption as complete. An unexpected rejection reason fails the check.

## Full trials

For a new registration from the joined producer, use the digest published before that acquisition. The joined mode rejects the frozen registration and runs the joined producer's `verify` with Cargo against the same locked workspace.

```sh
cargo run --locked --offline -p home-language-baseline --example audit-trial -- joined "$T12F_PILOT" "$JOINED_TRIAL" "$JOINED_REGISTRATION_SHA256"
```

The legacy full-archive mode checks a completed trial from the frozen producer. For a repeat, also run the explicit mode above to check its acquisition declaration.

```sh
cargo run --locked --offline -p home-language-baseline --example audit-trial -- "$T12F_PILOT" "$COMPLETE_FROZEN_TRIAL" "$pin"
```
