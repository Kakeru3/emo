# F-HOME-02 confirmation intake v2

Register the four systems and publish the registration digest before collecting outcomes. Each producer's decision records that digest and its arm's exact implementation, model, configuration and independent qualification artifact digests. Each decision identifies its own execution, observed source stream, scheduled condition, common presented scene, history, first choice and used budget. Compute digests on the original bytes.

The local recorder emits a first-choice measurement tied to the actual execution, decision digest, scene, history, condition and selected slot. Its source stream and positive sequence identify the observed event. Local timestamps, delivered-unit counters and accumulated body cost before and after the action determine realized time, material gain and body cost. The outcome points to the immutable journal and event sequence. A shared recorded journal can supply different events to different decisions. A single execution or source event can contribute at most once. Matched scenes, within-condition histories and registered common model artifacts may be reused.

This intake verifies structural linkage for the original-identity first-choice rows. Demonstrating when registration was published, whether the recorded execution actually used the declared system, recorder authenticity, qualification, historical v1 provenance and the experimental contrasts still requires independent evidence. The reference pilot and confirmatory analysis have separate populations. The official R09 status remains NOT_RUN.

## Capture fields

All asset references contain a relative path and a lowercase SHA-256 of the file's original bytes. Hash the decision before the outcome is recorded. A full receipt digest is available after its source journal is sealed.

| Record | Required fields |
| --- | --- |
| Decision | `registration_sha256`, `world`, `evaluation`, `shared`, `arm`, `model_sha256`, `config_sha256`, `implementation_sha256`, `qualification_sha256`, `execution_id`, `source_stream`, `scene_sha256`, `history_sha256`, `first_slot`, `tokens`, `retrievals`, `elapsed_ms` |
| Scene | `world`, `evaluation`, current local observation/inventory/body/request digests, position, opportunities and budgets as specified in the runner |
| History | `world`, `shared`, `recorded_history` (asset). Reuse the same envelope across evaluation seeds and arms for that condition. Shared and parallel conditions must resolve to distinct underlying histories. |
| Outcome | `decision_sha256`, `slot`, `observation_journal` (asset), `source_sequence`, `material_gain`, `time_cost`, `body_cost` |
| Observation journal | `format` = `F-HOME-02.local-observations/1`, `source_stream`, `events` in increasing positive sequence order |
| Observed event | `verb` = `first_choice_completed`, `sequence`, `local_event_id`, `execution_id`, `decision_sha256`, `world`, `evaluation`, `shared`, `arm`, `scene_sha256`, `history_sha256`, `slot`, `before`, `after` |
| Each measurement | Integer `sim_ms`, `delivered_units` and `cumulative_body_cost` recorded in the same local execution. The checked differences must equal the outcome and the selected opportunity's registered benefit and costs. |

An execution ID identifies one decision in the registration. A local event ID belongs to an execution, so simulator branches may reuse local numbering. The observation identity used for counting is the recorder's stream plus sequence. The importer can verify a selected record in a shared capture or a segment of a longer stream. Overlapping segments must agree on the full typed observation for the same stream and sequence. The publisher must identify the actual recorder and retain the original evidence for independent review.
