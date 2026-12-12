# Loopback language Worker RPC trial

See [the PostgreSQL ownership gate](OWNERSHIP.md) for the guarded launch and C02 trial. The original `serve` command performs no database authorization check.

The Rust coordinator starts an asynchronous unary call to a separate Rust worker that runs the pinned T08v local Qwen model. While the call is pending a 25 ms scheduler continues to tick. The coordinator verifies the returned candidate as input to later review. Both binaries use the Worker service generated from `docs/14_rpc_contract.proto`. The server registers Execute and Cancel only.

## Reproduce

Use a Linux host with the T08v llama.cpp executable and model installed per `crates/language-worker/README.md`. Set `EMO_LLAMA_COMPLETION` and `EMO_VERBAL_MODEL` to their absolute paths. From the workspace root run the following in one shell.

```sh
set -eu
lab=$(mktemp -d)
cargo run --locked -p worker-rpc --example lab-pki -- "$lab/keys"
cp -r crates/language-worker/fixtures "$lab/inputs"
mkdir "$lab/blobs"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --locked -p worker-rpc
binary="$CARGO_TARGET_DIR/debug/worker-rpc"
"$binary" serve --listen 127.0.0.1:53718 --keys "$lab/keys/worker" \
  --inputs "$lab/inputs" --blobs "$lab/blobs" \
  --llama-completion "$EMO_LLAMA_COMPLETION" --model "$EMO_VERBAL_MODEL" \
  >"$lab/server.out" 2>"$lab/server.log" &
worker_pid=$!
trap 'kill "$worker_pid" 2>/dev/null || true' EXIT
"$binary" submit --address 127.0.0.1:53718 --keys "$lab/keys/coordinator" \
  --inputs "$lab/inputs" --blobs "$lab/blobs" --timeout-ms 8000
"$binary" cancel --address 127.0.0.1:53718 --keys "$lab/keys/coordinator" \
  --inputs "$lab/inputs" --request-id stop.1 --generation 1
```

`cargo test --locked -p worker-rpc` checks protocol helpers, CA-signed unauthorized role rejection, and pre-Execute cancellation using two processes. With the model variables set, run `cargo test --locked -p worker-rpc --test process_rpc -- --ignored --test-threads=1 --nocapture` for inference, concurrent duplicate delivery, cancellation, changed dependencies and deadline expiration. Each scenario creates a temporary CA, separate leaf keys, a new loopback port and isolated working files. The output text is model-generated and may depend on the local inference build.

## Authority and failure boundaries

The worker CA-validates its client and compares the authenticated leaf with the installed coordinator role binding for its agent/branch. The client verifies a CA-signed server certificate for the configured localhost endpoint. The lab CA issues one server identity and independent client identities. Deploy each process with its role's key directory. The example creates private directories and discards the signing key.

The coordinator supplies only the task and the two registered view/intent blobs. Each side verifies exact payload bytes, pinned schema and digest, scope and dependencies. The coordinator retrieves the proposed utterance through a digest-derived local path, verifies the output reference against the task's expected schema and independently compares task, attempt, model, dependency, intent and state fields. The result contains original state, model digest, an explicit prohibition on dispatch and a count of scheduler ticks. The worker's read access is limited by deployment to these inputs, model and executable. The coordinator owns control-file writes. The worker writes candidate blobs and its own temporary files. Run both processes as a trusted OS user for the trial. Cross-user isolation requires corresponding filesystem permissions. No world credentials or action-dispatch endpoint are configured.

Within one worker boot duplicate requests attach to the same inference and original expiry; repeated terminal responses reuse exact result bytes. A retry can shorten the wait. The caller rechecks its own monotonic deadline and current dependency snapshot at receipt. Deadline, cancellation, dependency mismatch and semantic validation failures produce an error or a no-output terminal record. Each cancel ID is bound locally to its target, epochs and generation. The coordinator advances the generation under a file lock with atomic rename and fsync before sending Cancel. The worker acknowledges a stop request, a terminal attempt or a pre-Execute tombstone. Its process-bound attempt/cache state has one active slot and is intended for short bounded trials.

This is a single-host REFERENCE_ONLY language path using a shared local input/artifact directory, one registered intent, one agent/branch, a pinned model and one worker boot. Scheduler ticks demonstrate concurrency in the coordinator client. Durable cross-boot attempt deadlines, a transactional cluster task/result journal, Core adoption, a production scheduler, replicated blob ACLs and worker enrollment/rotation remain separate integration work. The trial does not qualify the model or enable external dispatch.

The coordinator and worker validate the original live-control bytes with the R3 contract on admission and cancellation. During inference the T08v watcher reads the same atomically replaced control file through a private Linux symlink. An RPC stop can replace that private link with a stop record while the coordinator retains ownership of the source. An admitted job reporting a failed or cancelled result returns its schema-checked empty output list and last validated simulation time. Candidate delivery also checks a fresh valid control and the original wall deadline. Exact JSON Schema integer equivalence applies to the clock, state, read set, counts and fences. Artifact hashes still bind the original bytes.

The process suite also exercises an equivalently spelled decimal clock, a correctly bound future view, invalid control on Cancel, and invalid, regressed or expired clocks after inference starts. Run the ignored suite with the two model environment variables and one test thread. The reported ticks belong to the trial coordinator loop.

Each attempted publication preserves the last validated simulation clock. A cached proposal retains its original wall deadline. Reusing it requires the current control to cover its original creation time and every later validated admission/publication time for that worker attempt. The worker verifies that the utterance and its provenance have the same creation clock as the result envelope. Its language backend returns the final validated control time separately, because the last control read can follow candidate creation. The coordinator independently checks its admission, initial review and final release snapshots, including reads made after content-addressed blob validation. A numerical rollback suppresses that proposal on the current call. A later compatible control can retrieve the same immutable candidate within its original lifetime. Failed or cancelled results carry zero output references and their original validated time.

The focused regression obtains a real Qwen result through the loopback mTLS service, replays it against ordered valid control files during review, and calls Execute directly across clock changes. Build the worker binary and set the two model variables documented above, then run:

```sh
cargo build --locked -p worker-rpc --bin worker-rpc
cargo test --locked -p worker-rpc --lib real_cached_execute_and_final_coordinator_read_both_require_monotone_clocks -- --ignored --nocapture
```

## Local plan review

`review-plan` runs one synthetic `propose_plan` attempt entirely in process. From the workspace root, with the locked Rust dependencies already cached, run

```sh
inputs=crates/worker-rpc/fixtures/plan
for final in advanced danger
do
  cargo run --locked --offline -p worker-rpc --bin worker-rpc -- review-plan \
    --source "$inputs/source.json" --received "$inputs/received.json" \
    --before-use "$inputs/$final.json"
done
cargo test --locked --offline -p worker-rpc --test plan_guard -- --nocapture
```

Both examples start at state revision 100. The coordinator receives the result at revision 101. In `advanced.json` the state and Workspace advance to 102 with unchanged dependencies. The final disposition is `needs_forecast`. In `danger.json` the local hazard becomes true at the same resource revision. The final disposition is `rejected`, with stage `before_use` and reason `danger`. Each valid disposition prints one JSON record to stdout and exits 0. Malformed or inaccessible input and an invalid starting state exit nonzero with a JSON error on stderr.

### Local snapshot format v1

[Source](fixtures/plan/source.json) and [receipt](fixtures/plan/received.json) show the complete field sets. The last snapshot has the same shape as receipt. All members are required, all objects are closed and each UTF-8 JSON document or encoded Envelope is limited to 8 MiB. Duplicate keys, non-finite numbers and nesting at depth 128 are rejected. IDs use the v2 identifier pattern. Counters are exact integers from 0 through 9007199254740991 regardless of decimal spelling. Digests use `sha256:` followed by 64 lowercase hex digits.

| Members | Meaning and constraints |
| --- | --- |
| `version`, `cancelled` | Integer 1 and a Boolean. A cancelled attempt is ineligible. |
| `identity`, `state`, `clock`, `task_id`, `attempt_id`, `embodiment_epoch`, `goal_epoch`, `cancellation_generation` | [05 WorkerTask](../../docs/05_contracts.schema.json) fields. The state and identity name the same agent and branch. The local model bundle names the reference artifact. The source config digest binds the bytes of [06](../../docs/06_reference_config.json). |
| `workspace` | A local reference with `workspace_id`, `source_state` equal to this snapshot's state, and `logical_sim_time_ms` equal to its AI clock. |
| `observation` | One synthetic event of kind `agent_observation` with `observer_id` equal to the agent. Its four resources are the agent's `body` with Boolean `can_act`, an `inventory` item with counter `quantity`, a `known_map` area with Boolean `danger` and a `world_entity` table with Boolean `available`. |
| `goal`, `model` | A goal with Boolean `active` and `requested_quantity` in 1–64, and the pinned reference model with `digest`. All six resources have a `resource_id` and `revision` counter. |
| Source only | `budget_ms` in 1–600000 and the inclusive AI deadline `valid_until_sim_time_ms`. |

The worker needs complete evidence. A live snapshot may report a missing resource as `null`, or an unknown Boolean fact, inventory quantity or model digest as `null`. These prevent use. The candidate requires an available table. Its single step requires sufficient stock of the selected item and cancels on local danger. The body must be able to act and the goal must be active. The worker uses the smaller of the requested quantity and the four-unit cap from [the reference rules](src/plan/rules.json). Insufficient stock prevents issuance. Only future evidence could establish completion or success.

### Rust boundary and audit record

`worker_rpc::plan::Registration::issue` takes a contract registry and the original source bytes. Pass only `task()` and `input()` to `plan::propose` with that registry. The worker receives a v2 WorkerTask Envelope and one `selected_beliefs` blob containing version, observation and goal. Its [local definition](src/plan/selected.schema.json) and the rules have pinned byte digests. Rust checks the local fields explicitly. The synthetic event ID hashes the compact JSON object containing identity, state, clock, embodiment epoch and observation. All transport digests use the original payload bytes. The two source roles are fixed in process.

`verify_request` compares a delivered request against the registration. `review` consumes the registration's one chance to submit an arbitrary WorkerResult Envelope and raw output. A failed or cancelled response must supply no output. For proposals, the callback provides independent live bytes at `Stage::Received` and, only after a successful first review, `Stage::BeforeUse`. The coordinator checks the [08 PlanOutput](../../docs/08_core_payloads.schema.json), original evidence, exact ordered dependencies and current conditions. Changed resource revisions and changed facts at unchanged revisions both invalidate the proposal. State revision, core step, AI time, game tick and world time cannot regress. UTC receipt timestamps are audit metadata. The worker's reported elapsed time and the coordinator's elapsed time from the original `Instant` must each stay strictly below budget.

The JSON report includes the source, task, raw digests, `arrival.result` and any validated `arrival.plan`. The proposal is audit material even on rejection. Each reached stage records the snapshot, Workspace, observed facts, predicate comparisons, elapsed time and `passed`. Unreached stages are null. Read `disposition`, `stage` and `reason` for the final decision. A positive result only permits consideration for a new forecast. No scoring, intention, command, evidence credit or persistent state update is issued.

This REFERENCE_ONLY exercise uses one reference candidate and synthetic observations. It supplies no trained model qualification, service authentication, durable deduplication across registrations, cycle replay, live Workspace, prediction, selection, database transaction or Minecraft/Gateway check. C04 remains NOT_RUN. The language RPC and guarded launch are separate.
