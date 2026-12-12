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
