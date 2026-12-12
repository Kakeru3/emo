use crate::{Part, Registration};
use anyhow::{Context, Result, bail, ensure};
use parquet::{
    basic::Type as Physical,
    data_type::{ByteArray, ByteArrayType, Int64Type},
    file::{
        reader::{FileReader, SerializedFileReader},
        writer::SerializedFileWriter,
    },
    record::Field,
    schema::{parser::parse_message_type, types::Type},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{fs::File, sync::Arc};

pub const SCHEMA: &str = "message emo_core_trace_v1 {
required binary agent_id (UTF8); required binary branch_id (UTF8);
required int64 revision; required int64 writer_epoch; required binary commit_id (UTF8);
required binary state_bytes; required binary state_sha256;
required binary applied_refs_json (UTF8); required binary outbound_refs_json (UTF8);
optional binary reference_format (UTF8); optional int64 reference_sim_ms;
optional int64 reference_energy_units; optional int64 reference_observation_seq;
optional binary reference_core_bytes; optional binary reference_core_sha256;
}";
pub fn schema() -> Result<Arc<Type>> {
    Ok(Arc::new(parse_message_type(SCHEMA)?))
}
type Fields = Vec<Field>;
#[derive(Deserialize)]
struct Header {
    format: String,
    mode: String,
    agent: String,
    branch: String,
    revision: i64,
    sim_ms: i64,
    observation: Observation,
    core_postcard_hex: String,
    core_sha256: String,
}
#[derive(Deserialize)]
struct Observation {
    sequence: i64,
    energy: i32,
}

fn projection(agent: &str, branch: &str, revision: i64, state: &[u8]) -> Result<Fields> {
    #[derive(Deserialize)]
    struct Tag {
        format: String,
    }
    let tag = serde_json::from_slice::<Tag>(state).ok();
    if !tag.is_some_and(|t| {
        matches!(
            t.format.as_str(),
            "emo.reference-run.v1" | "emo.reference-run.v2"
        )
    }) {
        return Ok(vec![Field::Null; 6]);
    }
    let h: Header = serde_json::from_slice(state).context("invalid known reference frame")?;
    ensure!(
        h.mode == "REFERENCE_ONLY"
            && h.agent == agent
            && h.branch == branch
            && h.revision == revision
            && h.sim_ms >= 0,
        "reference header contradicts frame scope or clock"
    );
    let core = hex::decode(h.core_postcard_hex)?;
    let (body, remainder) =
        postcard::take_from_bytes::<value_formation::meaning::ReferenceCore>(&core)?;
    ensure!(
        remainder.is_empty()
            && postcard::to_allocvec(&body)? == core
            && body.ledger().scope().instance == agent
            && body.ledger().scope().branch == branch
            && body.revision() == u64::try_from(revision - 1)?
            && body.ledger().state().last_commit_sim_ms == u64::try_from(h.sim_ms)?,
        "canonical embedded Core contradicts frame"
    );
    let digest = Sha256::digest(&core);
    ensure!(
        hex::encode(digest) == h.core_sha256,
        "reference core digest mismatch"
    );
    Ok(vec![
        Field::Str(h.format),
        Field::Long(h.sim_ms),
        Field::Long(h.observation.energy.into()),
        Field::Long(h.observation.sequence),
        Field::Bytes(core.into()),
        Field::Bytes(digest.to_vec().into()),
    ])
}

pub fn fields(row: &postgres::Row, reg: &Registration, rev: i64) -> Result<Fields> {
    let agent: String = row.try_get(0)?;
    let branch: String = row.try_get(1)?;
    let actual: i64 = row.try_get(2)?;
    let state: Vec<u8> = row.try_get(5)?;
    let digest: Vec<u8> = row.try_get(6)?;
    ensure!(
        agent == reg.agent && branch == reg.branch && actual == rev,
        "missing scoped revision {rev}"
    );
    ensure!(
        Sha256::digest(&state).as_slice() == digest,
        "database state digest mismatch at {rev}"
    );
    let projected = projection(&agent, &branch, rev, &state)?;
    let mut result = vec![
        Field::Str(agent),
        Field::Str(branch),
        Field::Long(rev),
        Field::Long(row.try_get(3)?),
        Field::Str(row.try_get(4)?),
        Field::Bytes(state.into()),
        Field::Bytes(digest.into()),
        Field::Str(row.try_get(7)?),
        Field::Str(row.try_get(8)?),
    ];
    result.extend(projected);
    Ok(result)
}

pub fn write_group(writer: &mut SerializedFileWriter<&mut File>, rows: &[Fields]) -> Result<()> {
    let mut group = writer.next_row_group()?;
    let layout = schema()?;
    for (col_idx, desc) in layout.get_fields().iter().enumerate() {
        let mut col = group
            .next_column()?
            .context("missing parquet writer column")?;
        let mut levels = Vec::new();
        let mut longs = Vec::new();
        let mut binaries = Vec::new();
        for row in rows {
            let v = &row[col_idx];
            levels.push(i16::from(*v != Field::Null));
            match v {
                Field::Long(x) => longs.push(*x),
                Field::Str(x) => binaries.push(ByteArray::from(x.as_str())),
                Field::Bytes(x) => binaries.push(x.clone()),
                Field::Null => (),
                _ => bail!("unexpected trace scalar"),
            }
        }
        let defs = (desc.get_basic_info().repetition() == parquet::basic::Repetition::OPTIONAL)
            .then_some(levels.as_slice());
        match desc.get_physical_type() {
            Physical::INT64 => {
                col.typed::<Int64Type>().write_batch(&longs, defs, None)?;
            }
            Physical::BYTE_ARRAY => {
                col.typed::<ByteArrayType>()
                    .write_batch(&binaries, defs, None)?;
            }
            _ => bail!("unexpected trace column type"),
        }
        col.close()?;
    }
    group.close()?;
    Ok(())
}

pub fn observe(part: &mut Part, fields: &[Field]) -> Result<()> {
    match fields[10] {
        Field::Long(t) => {
            part.timed_rows += 1;
            part.min_sim_ms = Some(part.min_sim_ms.map_or(t, |m| m.min(t)));
            part.max_sim_ms = Some(part.max_sim_ms.map_or(t, |m| m.max(t)));
        }
        Field::Null => (),
        _ => bail!("invalid time column"),
    }
    Ok(())
}

pub fn check(
    file: File,
    reg: &Registration,
    part: &Part,
    visit: &mut impl FnMut(&Registration, &[Field]) -> Result<()>,
) -> Result<()> {
    let reader = SerializedFileReader::new(file)?;
    let expected = reg.codec().compression()?.into();
    for group in reader.metadata().row_groups() {
        ensure!(
            group
                .columns()
                .iter()
                .all(|c| c.compression_codec() == expected),
            "column codec disagrees with immutable registration"
        );
    }
    ensure!(
        reader
            .metadata()
            .file_metadata()
            .schema_descr()
            .root_schema()
            == schema()?.as_ref(),
        "unexpected parquet schema"
    );
    let mut scanned = Part::new(part.first, part.last);
    let mut rev = part.first;
    for raw in reader.get_row_iter(None)? {
        let cols: Vec<_> = raw?.into_columns().into_iter().map(|(_, v)| v).collect();
        ensure!(
            rev <= part.last
                && cols[0] == Field::Str(reg.agent.clone())
                && cols[1] == Field::Str(reg.branch.clone())
                && cols[2] == Field::Long(rev),
            "wrong scope or revision in chunk"
        );
        let (Field::Bytes(state), Field::Bytes(digest)) = (&cols[5], &cols[6]) else {
            bail!("missing source bytes")
        };
        ensure!(
            Sha256::digest(state.data()).as_slice() == digest.data(),
            "offline state digest mismatch at {rev}"
        );
        ensure!(
            cols[9..] == projection(&reg.agent, &reg.branch, rev, state.data())?,
            "offline projection mismatch at {rev}"
        );
        observe(&mut scanned, &cols)?;
        visit(reg, &cols).with_context(|| format!("project revision {rev}"))?;
        rev += 1;
    }
    ensure!(
        rev == part.last + 1
            && (scanned.timed_rows, scanned.min_sim_ms, scanned.max_sim_ms)
                == (part.timed_rows, part.min_sim_ms, part.max_sim_ms),
        "chunk coverage or time index mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arbitrary_binary_and_unknown_formats_are_opaque() {
        for bytes in [b"\0\xff".as_slice(), br#"{"format":"future.trace"}"#] {
            assert_eq!(
                projection("a", "b", 1, bytes).unwrap(),
                vec![Field::Null; 6]
            );
        }
    }

    #[test]
    fn known_malformed_reference_frame_fails_projection() {
        let bytes = br#"{"format":"emo.reference-run.v2","revision":1}"#;
        assert!(projection("a", "b", 1, bytes).is_err());
    }
}
