# C-030 cycle encoder candidate

This Rust/Burn experiment learns a 128-dimensional event representation, assembles the five C-030 blocks, and predicts the nutrition fraction one simulated second later. The checked-in source observations and deterministic C-040 generator support offline training and frozen replay.

```sh
cargo run --release --locked -p cycle-encoder -- train /tmp/cycle512-study
cargo run --release --locked -p cycle-encoder -- replay /tmp/cycle512-study synthetic
cargo run --release --locked -p cycle-encoder -- replay /tmp/cycle512-study workspace
cargo test --locked -p cycle-encoder
```

Training creates a fresh directory containing prediction weights, the effective schema, two snapshots, recorded counterfactuals, study results, and a manifest. Publication uses Linux atomic directory rename with no replacement. Replay verifies file digests, configuration, tensor and projection digests, reconstructs authorized input from its source, runs three frozen predictions and the attention comparison, and checks the saved outputs and read records. Runtime requires the compiled encoder, the local bundle, and CPU Flex. The public selector fixes the origin independently of bundle contents. The synthetic entry reconstructs short history 8 with seed 713 at tick 120 (12,000 ms). The workspace entry reconstructs the registered reference revision 4 (60,000 ms) from the pinned archive and receipt. Both compare the entire archived snapshot, including the authorized slot and pass records, before scoring. A bundle is an inference snapshot. Repeating training starts a new experiment.

## Input contract

| Inclusive offsets | Input | Representation |
|---|---|---|
| 0–255 | Admitted events | Learned 32-to-128 affine projection and tanh per event. Component-wise means followed by maxima. Empty input gives 256 zeros. |
| 256–287 | Body and self estimates | Sixteen value/presence pairs covering distinct world, artificial and self-estimated channels. |
| 288–351 | Goals and importance | Eight value axes, with four value/presence pairs for each. |
| 352–479 | Retrieved memory | Eight bounded rows carrying original event age, normalized content, and original provenance. |
| 480–511 | Action and result prediction | Action class, observed duration, waiting state, predicted effects, confidence, observed action acceptance, and remaining time where available. |

The versioned JSON enumerates each field and denominator. A measured zero has mask 1. Unknown values have mask 0. Signed quantities clip to −1 through 1, other continuous features to 0 through 1 after scaling. Event kinds outside the vocabulary map to UNKNOWN. Neither source hashes nor person IDs enter the tensor. Admission orders urgent events first, then by increasing source time and immutable ID. It delivers at most 32 per advancing clock, preserves overflow, deduplicates retries by ID and rejects inconsistent payloads atomically. [Machine-readable profile](profiles/cycle512-v1.json)

## Source boundaries and consumer reads

The C-040 adapter consumes a consecutive series of present observations. The simulator's future labels enter the masked loss or metric calculation separately. A chained digest binds each snapshot to its history and preceding inputs. The deterministic selector admits one slot per block. It retrieves up to eight earlier observation records in newest-first order. A declared synthetic binary weight marks a known outstanding commitment. The action estimate uses only earlier accepted results with consecutive nutrition observations. Unavailable personal significance, safety forecasts, self estimates and other quantities retain their missing masks. The generator supplies synthetic evidence. Its outcomes have no Minecraft or human provenance.

The recorded reference fixture binds revision 4 at 60,000 ms to pass 2 of the two-pass Workspace trial. Prediction reads body slot 0 and recalled slot 2. Attention shares body slot 0 through the archived perception input. The revision 3 receipt matches the recalled result ID, action, observed energy delta and source frame, and supplies its 30,000 ms source time. The archive also contains an intent available to other consumers. The encoder only reads blobs authorized for its own two roles. Each output lists its actual slot IDs, pass, source reference, authorized route and typed content hash. On the recorded fixture the nutrition readout is a numerical transfer probe trained on synthetic nutrition only. The archived source measures energy and provides no nutrition outcome label. [Workspace revision 4](fixtures/workspace-r4.json), [accepted receipt revision 3](fixtures/receipt-r3.json)

Prediction starts the 512-hidden fast GRU at zero for each sample, applies the 100 ms update with a two-second time constant, and runs a sigmoid readout. Attention separately compares urgent events and observed body deficit; it reports what was used and which observation request it selected. Both prediction interventions keep the same source, model, initial state and all other blocks. One cuts the event path, the other the recall path. Five block digests allow checking each intervention.

## Measured study

The fixed protocol trains two epochs with AdamW, batch size 8, learning rate 0.003 and seed 713. It samples every 20 ticks in the first 240 ticks of the short histories. Five train histories span work, shared, uncertain, exploration and recovery scenes. The five validation histories cover four distinct C-040 families, all disjoint from the training families. Training used 57 observed future targets out of 60 samples. All 16 updates sent nonzero gradients through the event projection. The test families remain reserved.

| Validation MAE in nutrition fraction | All 60 observed labels | 58 complete persistence pairs |
|---|---:|---:|
| Full encoder | 0.07373 | 0.07404 |
| Event path removed | 0.07647 | 0.07659 |
| Recall path removed | 0.07626 | 0.07767 |
| Current nutrition carried forward | — | 0.00224 |

Removing events changed 59 of 60 predictions. Removing recall changed all 60. For synthetic history 8 at tick 120 the full, event-cut and recall-cut forecasts were 0.743700, 0.719882 and 0.719806. The archived fixture has no event tokens, so cutting events reproduces the full 0.541473 forecast; cutting recall yields 0.530789. Two independent CPU release runs yielded identical study values and semantic weight SHA-256 `bae067a0c0872d84980894bb80fc4bbc11ce70702d2a9944b0fce26c6b0634f4`. The trained projection digest was `037915773db379d44852dd7050fff3d2e952f4aec28ea8ff30df66f1a30e3e8d`. Each bundle has its own Burn-pack file digest, which can vary with serialization metadata.

Persistence scored substantially better on this task. These runs establish offline feature assembly, learning and intervention sensitivity on a small synthetic study. M4 and LIVE still require integration with stateful multirate training and persistent runtime snapshots, coverage of all required targets and histories, calibrated held-out prediction, and system-level qualification. The older input24 checkpoints retain their own loader and feature coordinates.
