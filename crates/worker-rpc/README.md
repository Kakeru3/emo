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
