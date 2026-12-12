# Interrupted original acquisition

The frozen 192-request pilot supplement ended before all four decoder lanes completed. Its acquisition produced 86 completed decision/outcome pairs, four additional intents with unfinalized stdout/stderr and 102 requests without an intent. The raw inventory SHA-256 is `f22552042fa578a9b7849605d659ec93fa264ba86c847cd02eff6797f65a684e`. The independent Rust audit emits a post-interruption disposition view with SHA-256 `77e2b6dcefa8a29315038c683568b44e8802c7ddf6e5f154fa708f8f15aff3e1`. The original producer emitted no final summary.

| Arm | History | Scheduled | Legal | Timed out | Open | Unstarted |
|---|---|---:|---:|---:|---:|---:|
| Original, memory | Shared | 24 | 0 | 11 | 1 | 12 |
| Original, memory | Parallel | 24 | 0 | 11 | 1 | 12 |
| Original, no memory | Shared | 24 | 11 | 0 | 0 | 13 |
| Original, no memory | Parallel | 24 | 11 | 0 | 0 | 13 |
| Renamed, memory | Shared | 24 | 0 | 11 | 0 | 13 |
| Renamed, memory | Parallel | 24 | 0 | 10 | 1 | 13 |
| Replacement, memory | Shared | 24 | 0 | 11 | 0 | 13 |
| Replacement, memory | Parallel | 24 | 0 | 10 | 1 | 13 |

All 22 observed legal choices came from the original-identity controls with no retrieval. No legal choice was observed in a memory arm, so the original memory-arm shared-minus-parallel point contrast is unavailable. The four requests with preserved intent and no completed decision have row IDs 85, 87, 88 and 90. Their raw output files remain available; elapsed wall time, generated tokens, choices and action consequences are unobserved. The separate registered re-acquisition and the joined-workspace run have their own records. Official R09 remains `NOT_RUN`.
