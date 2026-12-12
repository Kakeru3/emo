# F-HOME-02 local language baseline

This CLI runs the local Qwen language model on the actual 24 paired pilot histories frozen by `home-study`. It measures the general language-plus-memory explanation of the observed first choice in the simulated bench world. The primary endpoint for this supplement is the original-identity B0 shared-minus-parallel difference in selecting the recurring bench. R09's history-by-significance interaction is a separate, unexecuted confirmatory comparison. [VAL-009](../../docs/04_observability_and_validation.md) · [T12f reference pilot](../home-study/PROTOCOL.md) · [Prospective protocol](PROTOCOL.md)

## Replay and verification

The input is the original T12f pilot directory containing its registration, manifest, full 144 artifacts and summary. Supply the T08v GGUF with SHA-256 `74a4da8c9fdbcd15bd1f6d01d621410d31c6fc00986f5eb687824e7b93d7a9db`. This reproducibility profile also requires the registered Linux Nix llama.cpp binary and closure. The pilot command writes only local files and invokes the local decoder on the saved prompt. A legal selection subsequently advances the isolated T12f bench simulator. There is no verbalization worker authorization, network download, account or game-server interaction.

```sh
cargo test --locked --offline -p home-language-baseline --all-targets
cargo clippy --locked --offline -p home-language-baseline --all-targets -- -D warnings
cargo run --locked -p home-language-baseline -- register "$T12F_PILOT" "$NEW_STUDY_DIR"
cargo run --locked -p home-language-baseline -- run "$T12F_PILOT" "$NEW_STUDY_DIR" "$PUBLISHED_SHA256" "$QWEN_GGUF" "$LLAMA_COMPLETION"
cargo run --locked -p home-language-baseline -- verify "$T12F_PILOT" "$NEW_STUDY_DIR" "$PUBLISHED_SHA256"
```

Registration requires a fresh path and prints the digest to publish before decoding. The frozen study registered all prompt bytes, ordering and 192 role/action mappings under `bb577b78ea10e12652c590f17ef9680bf45c7c7cfecd3cb27f770e75f5d78184`. It binds the source and workspace lockfile. An integrated checkout with a different lockfile requires a fresh registration. Invocations create a single-use attempt; decoder timeouts, refusals, malformed responses and incomplete attempts retain their evidence. Verification reconstructs the frozen simulator observations and retrieval, parses saved raw output and metrics, and replays any selected action.

Each manifest row has a source name and SHA-256, actual receipt query IDs and unique receipts shown, legal three-action order, current-state digest, prompt bytes and their digest. The model receives the prompt file only. Each attempt row records the intent, raw stdout and stderr, source-linked decision lineage and consequence events from its own simulated branch. Decoder token numbers are llama.cpp's own timing counters; reports use the total-token count less the prompt count for the generated-token estimate. Missing counters stay absent in individual rows. Aggregate token and compute totals cover observed counters; all 192 deadlines and wall times count.

The fixed reference uses the same observation sequence, three candidates, material outcomes and up to three most recent receipts in each of six lookups. The local language model also sees preselected descriptive fields of the recalled events and a rendering of the current worker and benches. Semantic labels and decoder computation distinguish it from the language-free C-050 reference. The seeded action order is shared. Surface names change under cosmetic renaming; the replacement worker has a different actual history. The no-memory arm receives the same prompt framing and simulation with an empty history section. This changes the compute needed for prompt processing. T12f exposes complete-study elapsed time instead of decision-specific wall or CPU measurements.

Only this candidate language model has a pinned GGUF. T12f used zero language tokens for its reference treatment. Matching a language model or a language compute budget to a qualified integrated T has no evidence here. The authentic historical B3-v1 is unavailable. Results from this pilot, including technically successful simulated actions, cannot qualify the initial LIVE system.

The original registered acquisition was interrupted. All 22 legal choices observed in its 86 terminal decision records came from the no-retrieval control. The eight scheduled groups and four open rows are documented in [the original observation record](ORIGINAL-OBSERVATIONS.md). Each acquisition has a [separate Rust verification procedure](ARCHIVE-AUDIT.md).

## 固定した192条件での実測

最初の取得は途中でプロセスが終了した。完了は86件で、内訳は合法な選択22件と時間切れ64件。4件は要求を開始したが判断を保存できず、102件は未開始だった。合法な選択はすべて記憶を提示しない対照で生じた。各行の元の状態とファイルを維持している。[元試行の監査](ARCHIVE-AUDIT.md)

同じモデル・質問・実行順で全192件を最初から取り直すことを、応答を取得する前に別の試行として記録した（宣言SHA-256 `bc094d7790a4e9405f77b7fc43e4350ca69e1d7f380924299580f8e13efec2ec`）。この試行は1,370.969秒で終了し、合法な選択50件と時間切れ142件を得た。記憶を提示する144件で合法な選択は2件。本人が以前に会った相手を同じ名前で提示した主条件では0/48件のため、共有・並行生活史の選択差は推定できなかった。記憶なしは48/48件で選択し、作業台を選んだ回数は共有・並行とも9/24だった。各要求の制限は30秒。提示文の長さと同時負荷が期限内に応答できる割合に影響し得る。最初の取得・この再取得・異なるビルドでの試行はそれぞれ別に集計する。再取得の保存済み集計SHA-256は `5cb710f1af62ce92328d0e7e30a1de65189fe405eeb53e10e1b8be81517b64e9`。

### 計測時刻と seed の読み方

新しい統合版の試行では各プロセスの終了を確認した時点の経過ミリ秒で判断を確定する。正常に終了して選択肢を返しても、30,000ミリ秒以上なら時間切れとし、選択とその帰結を補わない。集計の `process_receipts` にモデルの照合と準備の時間、準備後の全体経過時間、各レーンの推論時間の合計、`setup.json` と `clock.json` のSHA-256を保存する。`verify` はモデルの照合値・時間記録・集計を再検査する。4レーンは並行して進むため、各レーン内の累積時間が全体経過時間以下かを個別に確認する。記録の照合だけで計測機の時計の正確さは立証できない。中断した初回と同一ソースでの再取得は旧形式のまま、別の監査手順を使う。

入力ごとの `evaluation % 4294967295` は `--seed` に渡す値を表す。保存済みの同一ソース再取得では全192件の `decoder.stderr` が `sampler seed: 4294967295` と記録した。温度は0で、サンプラーの最終段は greedy だった。各行の引数が内部乱数の初期値として使われたかは確認できない。新規の試行でも引数と実際の診断出力を区別する。
