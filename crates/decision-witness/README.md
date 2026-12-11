# Decision witness v1

`decision-witness` projects direct, evidenced participant positions on one named proposal at a decision's actual read revision or an explicitly chosen receipt prefix. It reads an operator-pinned file and writes JSON to standard output. All inputs and outputs are offline research records. The output carries no operation to alter terms, authorize a successor, settle an obligation or award credit. T04p remains blocked after four attempts. Its R1–R4 journals can be examined as historical reports.

## Query

```sh
cargo build --locked -p decision-witness
target_dir="${CARGO_TARGET_DIR:-target}"
"$target_dir/debug/decision-witness" --case "$CASE" --sha256 "$CASE_SHA256" \
  --agent agent --branch main --body 7 --proposal ask --decision 5
```

Use a separately recorded lowercase SHA-256 over the entire original input. Use `--at 4` to ask about receipt revision 4 directly. A native decision must be signed by the individual, name an earlier read revision, bind the digest of that exact readset and identify a feasible selected candidate. Output separates its archived answer, alternatives and selection from the new projection. A later arrival can change the answer to a later query. The selected action and its earlier readset stay reproducible. The enclosing case digest changes when more receipts are appended.

## Input contract

The case kind is `decision_witness_case`, version 1. The operator's pin vouches for the acquisition context, original roster and identity-to-key bindings. Supply a separate unique Ed25519 public key, in hex, per named original participant or witness. It is the operator’s responsibility to establish those identities and the completeness of the original party roster. Do not take a replacement pin or roster from an untrusted case. The scope includes agent, branch, run, world, world boot, world epoch, body generation and commitment identity. The pinned charter contains the original parent reference, original terms and participant roster.

Each ordered receipt has a consecutive positive revision, both receipt clocks, the raw UTF-8 JSON `event` token, and a `proof` with its SHA-256 and hex Ed25519 signature. The signature covers the ASCII prefix `emo.decision-witness.event.v1`, one zero byte, and the exact event bytes. Whitespace within the event is significant. Each event contains the full scope, event ID, actual actor, origin, evidence reference and occurrence clocks. Receipt clocks are pinned acquisition metadata. The run reads and verifies the evidence used by the query. Exact repeated evidence is preserved as a duplicate; conflicting reuse of an ID or evidence reference fails.

Native statements are `proposal`, `position`, `decision` and `observation`. A proposal names the exact original parent and terms, proposed terms, roster and optional timing policy. Version 1 covers a deadline on world or agent time and a named milestone. Each position names the proposal’s raw digest, the principal and one of assent, decline, defer and withdraw. For a direct position, the verified actor and named principal must match and its origin must be `direct_statement`. A sender's receipt, proxy statement or unrelated outcome stays in the evidence table. The implementation recognizes no implicit proxy grants, terminal veto, forgiveness, cancellation, fallback winner or retroactive settlement rule.

The signed decision's `readset_sha256` is obtained by running the prefix query; it hashes the compact JSON tuple of interpretation version, typed scope, ordered key map, typed charter and ordered (revision, received clock, raw event digest) entries. A producer can reproduce the tuple from the published Rust types. Read revision 0 is empty. Native `decision_trace` statements include `read_revision`, `readset_sha256`, candidates (action, feasibility, forecast reference, optional completion time), selected action and optional prior answer. A synthetic signed example can be generated with the proof runner below.

In the native charter, proposal original terms and proposal revised terms, `milestone_id` must be a v2 Identifier of 1–128 ASCII characters. It starts with a letter or digit and may also contain underscore, period, colon and hyphen. The CLI rejects malformed native terms. A decision’s event ID and evidence reference must identify the same original bytes wherever they occur in its readset. A redelivery of the original decision retains its recorded read revision.

## Interpreting the output

An event precedes another only when both occurrence coordinates are no later and one is earlier. The signed response's reference identifies its exact proposal. A vote provably predating that proposal is contradictory. Equal coarse clock pairs and crossed clocks can yield either within-group order. The result enumerates joint alternatives of the latest direct positions and the first event at which everyone’s latest expression was assent, with complete supporting vote IDs. IDs in a map or output list are lookup keys. A refusal, a deferral and missing evidence remain distinguishable in the lineage. The read revision determines knowledge; receipt order supplies no vote precedence.

`mutual_assent` reports concurrence in all orders, some orders or none witnessed. `effective_boundaries` is available only for the registered native `direct-first-concurrence-v1` convention and a correctly bound roster and parent. For a realized boundary all necessary parties signed the same proposal bytes, including that convention. The returned clock is an actual witness clock. A null member means a surviving interpretation has no boundary. When timing policy or authority is missing, the field itself is null. Declines and withdrawals describe positions, not anyone else’s continuing duties. Simultaneous competing proposals can be queried separately and stay in the evidence lineage. This projection does not adjudicate exclusive succession.

Bounds are 2 MiB per original input, 256 known receipts, 64 required parties, 128 keys, width-independent streaming of a fully ordered set, and at most 12 ballots in a non-total set. Exact enumeration permits 20,000 visited prefixes and 256 distinct joint alternatives. The output budget for a projection is 4 MiB. If complete enumeration exceeds a bound, the answer says `unassessed_budget` and emits no partial alternatives or concurrence. Oversize input and structural/integrity failures exit nonzero with a diagnostic.

When the receipt, original roster or key bound prevents verification of the readset, the response has mode `unassessed_prefix` and `decision: null`. A decision is included only after the reader checks its source identities against the receipt prefix and, for native data, verifies its signed readset digest. A later limit on enumerating vote orders may leave that verified decision available alongside an unassessed projection.

## Historical archives and independent replay

For a v1 `commitment_journal`, pass `--body unrecorded`. The exact archive pin and raw event digests identify the reported originals. These journals do not attest body generation, public keys, or an effective-time convention. Their mode is `historical_reported_unverified`. A separate previous CLI answer can accompany a query using `--historical-view FILE --historical-pin SHA`. Its `historical_commitment_view.v1` envelope binds case SHA, scope, read revision, readset SHA and SHA of the full original answer in `answer_utf8`, including its final newline. The prior output is retained verbatim with provenance. An absent historical answer stays absent.

```sh
cargo build --locked -p decision-witness --bin decision-witness --example proof
EVIDENCE_ROOT="${EVIDENCE_ROOT:-$HOME/.local/state/emo-development}"
PATH="$target_dir/debug:$PATH" "$target_dir/debug/examples/proof" "$EVIDENCE_ROOT" "$NEW_OUTPUT"
cargo test --locked -p decision-witness
```

The proof process generates only synthetic test signatures in its own output directory. It launches the operator CLI against original R1–R4 files, independently pinned expected sets and native controls. A separate exhaustive three-ballot permutation/filter test checks exact lineages for 1,080 histories. GR-D04 and INT-009 remain the source of project intent.

The proof writes native boundary cases and their expected outcomes to `$NEW_OUTPUT/r2-boundaries.json`. To inspect the first over-limit decision after generating the cases, run the following commands. The source has 257 known receipts and the decision is receipt 258.

```sh
case_file="$NEW_OUTPUT/decision-receipt-limit.json"
case_pin=$(sha256sum "$case_file" | cut -d' ' -f1)
"$target_dir/debug/decision-witness" --case "$case_file" --sha256 "$case_pin" \
  --agent agent --branch main --body 7 --proposal ask --decision 258
```
