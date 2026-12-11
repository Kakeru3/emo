# F-HOME-02 reference pilot

This Rust CLI exercises the history-by-significance contrast in VAL-009. The discrete bench world is a controlled simulator. It does not connect to Minecraft, run a language model, or qualify an individual for LIVE. The ordinary-memory comparator is an indexed receipt predictor. B0 in the design additionally requires a language model. The official R09 status remains **NOT_RUN**.

## Running

Use the workspace toolchain and lockfile. Each registration requires a fresh directory. Publish the returned digest before acquiring outcomes, then pass the independently held digest to the runner. Keep incomplete attempts.

```sh
cargo test --locked -p home-study -p value-formation
cargo clippy --locked -p home-study -p value-formation --all-targets -- -D warnings
cargo run --locked -p home-study -- register /tmp/home-pilot pilot
cargo run --locked -p home-study -- pilot /tmp/home-pilot <published-registration-sha256>
```

Registration binds the phase, seed schedule, protocol, runner, credit/scoring source and workspace lockfile. An integrated workspace with a different lockfile produces its own registration. The external digest commitment provides a byte-identity check. Ownership of a signing key is outside this tool.

The 24 pairs generate 144 history/identity artifacts with four policy decisions each. Each contains the full observed sequence, final current state, retrievals, grounding lineage, scored alternatives, action costs and the receipts after carrying out the selected action. Local event IDs resolve inside their world/history/identity artifact. Each of the four decisions branches from that artifact's prechoice log. Its three subsequent local event IDs resolve inside that decision's result. The artifact manifest hashes the raw JSON bytes. Cosmetic renaming regenerates the entire history with different IDs and mapped display names. The replacement worker enters following the inherited history. All three identity variants get an observation at the same logical instant.

Each shift costs the same time and fatigue. A closed delivery shutter produces zero completed units; an open one produces one unit per worker. In a parallel shift each bench releases its own panel. At a common bench the receipt depends on both locally observed fitting events. Peer contact alone provides no contribution to the actor's delivery. Consecutive shifts vary the recurring bench assignment and the shutter schedule. At evaluation the runner replays all three choices on clones to check availability, work, material gain, time, final position and body cost. The actual selected choice advances an independent branch and updates its ordinary memory, credit ledger and any enabled target records. The request identifies an available job and confers no consent or commitment.

The ordinary predictor consumes at most three receipts per target. The C-075 signed estimate enters as the quality-weighted prior for the same predictor, with a constant denominator rule across arms. The eight-axis C-050 chooser sees outcomes for the project dimension. The data contain no independent relationship-axis outcome, subjective measurement, or objective proxy for another person’s inner state. Raw history stays available in the significance ablation. The uniform-prior intervention suppresses the weight gate from birth and preserves grounding, salience and credit. The observation source IDs exported for audit do not enter the model as additional retrievals. Reported wall time includes file I/O; the equal decision budget is expressed in logical time, candidates, tokens and indexed reads. These engineering arms establish neither predictor calibration nor psychological validity.

## External intake

A confirmation registration reserves a separate schedule of 40 world histories and three evaluation seeds, disjoint from the pilot. A confirmation registration without evidence may be created for planning. Row intake requires an actual model registry at registration time.

```sh
cargo run --locked -p home-study -- register /tmp/home-confirm confirmation --qualification-registry /archive/verified-systems.json
cargo run --locked -p home-study -- verify-import /tmp/home-confirm <published-registration-sha256> /archive/study-bundle
```

The registry is an object with an independent authority name and an arms map containing the exact keys T, B2-no-significance, B2-fixed-prior and B3-v1. Each arm pins its kind, model, config, implementation and independent qualification artifact. An asset reference has a relative path and raw SHA-256. B2 branches share the T model. B3-v1 requires original, separately authenticated legacy software, weights and configuration. A renamed v2 run cannot stand in for that old system.

The bundle carries every referenced asset and a `rows.json` array of 960 original-identity first choices. The current importer checks the producer's exact registration digest and all four arm artifact digests on each decision. It joins the scheduled world/evaluation, history condition, measured scene, execution ID and selected slot to the original source event. It recomputes material gain, elapsed time and body cost from the captured before/after measurements. Shared recording files may supply distinct events to multiple rows. The v2 field names and reuse rules are in [the registered intake protocol](CONFIRMATION_V2.md). The [v3 bench measurements](BENCH_MEASUREMENTS_V3.md) bind both absolute endpoints to the actual scene, original history and selected native opportunity.

`inspect-registration DIRECTORY PUBLISHED_SHA256` reads an immutable v1, v2, v3 or v4 preregistration and its registry digest. It reports whether the current runner matches the frozen sources. Continue to use the original pilot and receipt manifest for an archived study. Exact historical execution uses the archived runner and lockfile. New registrations use F-HOME-02/4 and get a new digest. Earlier confirmation rows require new prospective evidence before they can enter this profile. The read-only command does not migrate or rerun an old study.

The following Rust test executes the ordinary registration and import commands with two fixture registries. It uses separately executed bench-world actions and two sets of 960 generated receipts. Its artifacts exercise structural verification only. Point the output variable at a fresh directory.

```sh
cargo build --release --locked -p home-study
EMO_HOME_STUDY_CHECK_BIN="${CARGO_TARGET_DIR:-target}/release/home-study" \
EMO_HOME_STUDY_CHECK_OUT=/tmp/home-intake-check-new \
cargo test --locked -p home-study external::tests::full_structural_intake_and_rejections
```

The independent evaluator must establish recorder authenticity, actual use of the declared systems, independent qualification, preregistration timing, appropriate ablations and auxiliary identity/transfer trials. Successful intake keeps official R09 at NOT_RUN. The study follows design documents 02 (C-050, C-057, C-075, C-090), 04 (VAL-009) and 11 (R09). GR-D01 and GR-D03 allow interest to arise without a fixed contact reward. GR-D04 requires separate evidence for accepted commitments. GR-D06 through GR-D08 retain independent qualification and LIVE restrictions.

The [v4 paired-history contract](PAIRED_HISTORIES_V4.md) checks full native event trajectories, physical work relationships and matched exposure. A successful report includes both original raw and typed digests for each world. Original pilot and earlier preregistration files retain their respective published versions.
