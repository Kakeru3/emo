# Export a committed Core trace

`trace-export` reads one PostgreSQL agent/branch and inclusive revision interval. An operator can inspect the resulting Parquet files offline and keep the SHA-256 receipt alongside the run record. PostgreSQL remains authoritative.

```sh
export EMO_DATABASE_URL='host=/run/postgresql dbname=emo user=trace_reader'
cargo run --locked -p trace-export -- export --agent resident --branch main \
  --first 1 --last 1200 --chunk-rows 600 --out ./export-1200
cargo run --locked -p trace-export -- verify --out ./export-1200 \
  --manifest-sha256 "$MANIFEST_SHA256"
```

Set `MANIFEST_SHA256` to the `manifest_sha256` returned by export. Verification requires only the directory and this independently retained digest. A later audit against the original database can rerun the identical export to the same directory. Grant the role schema USAGE and SELECT on `emo_store.agent_heads`, `core_frames`, `applied_inputs`, `input_journal` and `outbound_messages`. Use an explicit local Unix socket. The CLI takes no database credentials on its command line.

## Publication and recovery

Add `--codec zstd-3` to compress a new archive losslessly at Zstandard level 3. A fresh export with no option, `--codec auto`, or `--codec uncompressed` uses uncompressed columns. On restart, auto (the default) reads the existing registration. An explicit codec must match the existing destination, including a destination with only its registration and a few published parts. Choose a new directory to encode the same source with a different codec.

```sh
cargo run --release --locked -p trace-export -- export --agent resident --branch main \
  --first 1 --last 1200 --out ./export-1200-zstd --codec zstd-3
cargo run --release --locked -p trace-export -- verify --out ./export-1200-zstd \
  --manifest-sha256 "$COMPRESSED_MANIFEST_SHA256"
```

New registrations use `emo.core-trace.parquet.v2` and bind a writer profile, also embedded in the manifest. Both profiles pin Apache Parquet 60.2.0. The compressed profile additionally pins level 3, zstd-rs 0.14.5 and libzstd 1.6.0. The logical column schema and source hash units are identical in both profiles. Original v1 registrations encode uncompressed columns through the historical format and omit the codec field. They remain readable, and an auto or explicit uncompressed retry preserves their original registration, parts and manifest exactly.

Verification checks each physical column chunk's codec and all existing row, projection and digest checks. Parquet records the Zstandard codec family in its footer. The level and encoder build are bound by the registered profile, and resuming against PostgreSQL reproduces the exact file hash. [Apache Parquet 60.2.0 features](https://docs.rs/crate/parquet/60.2.0) · [Compression settings for the Rust writer](https://arrow.apache.org/rust/parquet/file/properties/struct.WriterPropertiesBuilder.html#method.set_compression)

One read-only REPEATABLE READ transaction fixes the head and rows visible across all chunks. First and last revisions must both be committed. A missing intermediate revision fails the operation. The default of 600 rows is a revision-count partition. The actual clock range of each chunk and the number of rows carrying a clock are in the manifest. At an observed 10 Hz, 600 rows would span approximately one minute. The exporter infers no frequency.

Use a private operator-owned output directory on Linux with procfs and an output filesystem supporting unnamed writable files (`O_TMPFILE`), hard links and directory fsync. Export establishes immutable `registration.json` with the scope, schema hash, chunk size and requested range. It streams up to sixteen frames per row group. It syncs each completed unnamed inode, links it into place without replacing an existing file, and syncs the directory. The kernel releases unpublished inodes on process exit. After finishing the transaction, the exporter publishes `manifest.json` by the same protocol. Its presence marks a complete export. Consumers read the ordered files named by a verified manifest. Other files in the directory do not belong to the registered export.

A restart re-reads the selected database range and compares every pre-existing target with the reproduced bytes. An already-published manifest is verified before reconciliation. A conflict returns a nonzero exit and preserves the existing file. An incomplete export may already have published its registration and completed parts. Repeat the same command to finish it. Use a new destination for a different scope, range or partition. The export receipt is a content digest. Authenticity depends on retaining that receipt through a trusted channel.

## Recorded fields

| Columns | Source and units |
| --- | --- |
| `agent_id`, `branch_id`, `revision`, `writer_epoch`, `commit_id` | Scoped committed Core frame identifiers and integer counters. |
| `state_bytes`, `state_sha256` | Complete original PostgreSQL bytea values. The export checks the SHA-256 against the exact state bytes. |
| `applied_refs_json` | Applied journal inputs in commit position order. Includes record, source/world identities and epochs, source and ingest sequences, receipt UTC Unix microseconds, payload size and digest. |
| `outbound_refs_json` | Messages registered at the commit, ordered by message ID in C collation. Each entry includes the ID, payload size and digest. |
| `reference_format`, `reference_sim_ms` | For `emo.reference-run.v1/v2` frames, the stored format and AI logical milliseconds. The embedded Core must restore canonically with the same agent, branch, revision and clock. |
| `reference_energy_units`, `reference_observation_seq` | Integer energy on the synthetic fixture's 0–1000 scale and its observation sequence, as recorded in the reference frame. |
| `reference_core_bytes`, `reference_core_sha256` | Exact decoded postcard and its verified SHA-256 digest from the same reference envelope. |

Other frame formats retain their full state bytes and have null reference columns. There is no universal commit timestamp or run ID in `core_frames`. A source receipt time has a distinct clock from the AI simulation. The scope of these artifacts covers frame state with input/outbound references. Journal and message payloads, later claims or receipts, external world/RNG state and model weights may require separate retrieval. A learned 2048-dimensional latent trajectory has no independently typed source in this projection. The complete state bytes are preserved without synthesizing latent coordinates, float values or world observations.

The Rust writer uses typed column batches and the offline verifier reads rows and compares their schema, byte hashes, projections and contiguous revisions. Apache Parquet is pinned at 60.2.0. [Apache Parquet Rust typed columns](https://docs.rs/parquet/60.2.0/parquet/column/index.html) · [Serialized file writer](https://docs.rs/parquet/60.2.0/parquet/file/writer/struct.SerializedFileWriter.html)

## Reproduce the real PostgreSQL and DuckDB check

Use PostgreSQL 17 binaries and a DuckDB CLI supporting JSON output and Parquet (tested with 1.5.5). Run as a non-root user with permission to start a private Unix socket server. The Rust proof creates and stops its own database and saves the export artifacts and report in a fresh directory.

```sh
export EMO_PG17_BIN=/path/to/postgresql-17/bin
export EMO_DUCKDB=/path/to/duckdb
cargo build --locked -p trace-export -p reference-run --bins
cargo run --locked -p trace-export --example prove_trace -- /tmp/emo-trace-proof-new
```

The proof reads all frames with the independent DuckDB C++ reader, compares real source bytes and attached metadata, and measures write and read duration and file size. It checks four process-exit publication boundaries, a non-first range spanning multiple row groups, opaque binary data, a missing middle revision, a corrupted published file and destination conflicts. It compares row contents of all user tables before and after export. Results describe this short synthetic reference history on a real database. Physical Minecraft traces and the complete one-hour 10 Hz C09/P06 capacity and continuity evaluation require separate measurements.

The same proof exercises both native codecs through all four interruption points and checks a contradictory footer declaration. For a larger existing archive, supply its original directory and trusted manifest SHA-256 along with its original PostgreSQL source. Use a session configured with `default_transaction_read_only=on`. The comparison verifies every row in both directions using DuckDB and recomputes every PostgreSQL state SHA. Each new archive and manifest is retained in the evidence directory. `--recovery` also reproduces an entire v1 copy, completes a copy containing only the first part, rejects two conflicting continuations, and repeats the compressed run.

```sh
cargo build --release --locked -p trace-export --bin trace-export --example prove_codec
cargo run --release --locked -p trace-export --example prove_codec -- \
  --source "$ORIGINAL_TRACE" --manifest-sha256 "$ORIGINAL_PIN" \
  --out /tmp/emo-codec-release-new --recovery
```

For a debug measurement omit `--release` from both commands and use another fresh destination. Timings cover database reading, Core validation, encoding and durable publication for export, and an independent invocation of the offline verifier for readback. A new verifier process can benefit from the operating system's file cache.

## Query the stored T07w trajectory

`hud-latents` reads a private v2 archive offline. Use the manifest SHA-256 from
the independently retained Core export receipt. The directory containing the
destination must already exist. Use the same private Linux filesystem conditions
as for Core publication and keep the destination separate from the source.

```sh
cargo build --locked --offline -p trace-export --bin trace-export
cargo run --locked --offline -p trace-export --bin trace-export -- hud-latents \
  --source "$CORE_ARCHIVE" --manifest-sha256 "$CORE_RECEIPT" --out ./hud-view
```

The command accepts only a contiguous T07w history from birth at revision 1
through at least one sample. It uses the existing Core verifier and reads those
same rows. It checks the [frozen single-pass registration](../training-model/profiles/continuous-hud-v1.md),
the complete effective model identity, writer epoch, ordered inputs, clocks,
event identities, snapshot and input hashes, source chain and bitwise holds.
The original wire order comes from [the capture process](../minecraft-probe/src/hud_player.rs).
The embedded sample must reproduce the applied input's length and digest.
The original journal payload is outside the Core archive. Authentication still
depends on the trusted source receipt. Derivation runs no model, database or
game. This cohort remains `REFERENCE_ONLY` and `NOT_QUALIFIED`.

`emo.hud-latents.parquet.v1` has one row per committed sample, with
`revision = tick + 1`. The manifest binds the source receipt, scope and revision
range, model and registration, units, schema, sample range, capture times,
birth, optional terminal record and output hash. Save the command's new
`manifest_sha256` separately. Publication writes the immutable registration,
`latents.parquet` and finally `manifest.json`. Only the last file signals success.
After an interruption repeat the same command. Existing files must match the
reproduced bytes. A conflict, unrelated file or damaged artifact requires
a different destination. Treat all outputs and reports as private.

DuckDB uses one-based list indexes. To inspect the first slow coordinate around
the first update, run this query from the parent of `hud-view`.

```sql
SELECT revision, tick, slow[1] AS slow_1, slow_updates, slow_updated,
       slow_last_update_ms, capture_ms, commit_ack_ms - capture_ms AS to_ack_ms,
       carrier_packet, new_carriers, held_carrier, sample_id, state_sha256
FROM read_parquet('hud-view/latents.parquet')
WHERE tick BETWEEN 599 AND 601
ORDER BY tick;
```

* `fast`, `mid`, `slow` are FLOAT lists of 512, 1,024 and 512 stored
  dimensionless binary32 values. The corresponding `*_updates`,
  `*_last_update_ms` and `*_updated` columns track the 1, 10 and 600 tick
  schedules on the logical 100 ms clock. Held vectors come from each snapshot.
* `capture_ms`, optional `wake_ms` and `ecs_acquired_ms`, `read_ms`,
  `model_started_ms`, `model_finished_ms`, `commit_ack_ms`, `origin_ms`
  and `carrier_ms` use the host monotonic clock. `received_unix_us` uses
  UTC microseconds. A new sample can hold the previous packet. The count in
  `new_carriers` is the number of actual new SetHealth receipts.
* `source_sha256` identifies the observation, `source_chain` the ordered prefix,
  `input_sha256` the encoded 512 inputs and `snapshot_sha256` the nested
  snapshot. Join `revision` and `state_sha256` to the pinned source frame.
* `complete` means an explicit successful end after 620 samples.
  `incomplete` means an explicit unsuccessful end. `open_prefix` means the
  chosen range ends on a sample. Acknowledgments come from the next step or
  the terminal record. An open prefix has a NULL final acknowledgment.
  Missing timing fields remain NULL. Birth, end and any unapplied attempt
  contribute zero sample rows.
* Both kinds of terminal record must include a nonnegative integer
  `stats.maximum_db_ack_ms`. Submission occurred between model completion
  and the corresponding acknowledgment. The maximum reported delay can
  therefore be at most the largest `commit_ack_ms - model_finished_ms`
  across the committed samples. The exact submission times were never
  recorded, so this check cannot reconstruct the actual delay. An open
  prefix supplies no terminal statistic. A recorded unapplied attempt
  must refer to the next tick and arrive at or after the last acknowledgment.
* With no accepted event the first 256 input words must all be positive
  binary32 zero. The check uses the original ordered queue, including
  any backlog. With accepted events the stored projection is checked
  for finiteness and digest consistency. Its learned values are never
  recomputed during export.

### Reproduce the offline comparison

Supply a private JSON file with keys `complete`, `open`, `incomplete`. Each
value has `source` (archive directory) and `manifest_sha256` (trusted receipt).
Check this input file against its own separately retained digest before use.
Choose a private existing directory for fresh evidence and supply a DuckDB CLI
(tested with 1.5.5).

```sh
export EMO_HUD_TRACE_INPUTS="$PRIVATE_INPUTS"
export EMO_HUD_PROOF_ROOT="$PRIVATE_EVIDENCE"
export EMO_DUCKDB="$DUCKDB_BIN"
cargo build --locked --offline -p trace-export --bin trace-export
cargo run --locked --offline -p trace-export --example prove_hud
```

The proof reads every original frame independently and compares every FLOAT
through DuckDB, including its sign bit. It also checks the other columns,
input file hashes, restart after process exit between data and manifest, an
identical retry, a mismatched receipt, conflicting sources and a damaged part.
A development run measured the following sizes and elapsed times. The open
case includes reconciliation of an already published part. DuckDB time
includes startup, full extraction and JSON transport. Cache state varies.

| History | Samples | Known acknowledgments | Held samples | Parquet bytes | Total view bytes | Derive ms | DuckDB ms |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Complete | 620 | 620 | 609 | 2,397,884 | 2,403,367 | 7,036 | 178 |
| Open prefix | 318 | 317 | 309 | 1,219,945 | 1,224,474 | 3,636 | 95 |
| Incomplete | 535 | 535 | 524 | 2,062,109 | 2,067,640 | 6,149 | 158 |

These are three separate physical histories with 3,016,704 stored coordinates.
The measurements cover offline extraction only. Full Core recovery over one
hour (C09) and concurrent capacity under load (P06) remain untested here.
