use super::*;
use parquet::{
    data_type::{BoolType, ByteArray, ByteArrayType, FloatType, Int64Type},
    file::writer::SerializedFileWriter,
    schema::parser::parse_message_type,
};
use std::fs::File;

pub(super) const SCHEMA: &str = "message emo_hud_latents_v1 {
required int64 revision; required int64 tick; required binary sample_id (UTF8);
required binary state_sha256 (UTF8); required binary snapshot_sha256 (UTF8);
required binary source_sha256 (UTF8); required binary source_chain (UTF8);
required binary input_sha256 (UTF8);
required int64 origin_ms; optional int64 wake_ms; optional int64 ecs_acquired_ms;
required int64 capture_ms; required int64 read_ms; required int64 model_started_ms;
required int64 model_finished_ms; optional int64 commit_ack_ms;
required int64 received_unix_us; required int64 watermark;
required int64 carrier_packet; required int64 carrier_ms; required int64 new_carriers;
required boolean held_carrier;
required int64 fast_updates; required int64 fast_last_update_ms; required boolean fast_updated;
required int64 mid_updates; required int64 mid_last_update_ms; required boolean mid_updated;
required int64 slow_updates; required int64 slow_last_update_ms; required boolean slow_updated;
required group fast (LIST) { repeated group list { required float element; } }
required group mid (LIST) { repeated group list { required float element; } }
required group slow (LIST) { repeated group list { required float element; } }
}";

pub(super) fn encode(file: &mut File, rows: &[Step]) -> Result<()> {
    let schema = parse_message_type(SCHEMA)?;
    let mut w = SerializedFileWriter::new(file, schema.into(), Codec::Zstd3.writer()?.into())?;
    for batch in rows.chunks(64) {
        let mut group = w.next_row_group()?;
        macro_rules! column {
            ($ty:ty,$values:expr,$defs:expr,$reps:expr) => {{
                let mut c = group.next_column()?.context("missing latent column")?;
                c.typed::<$ty>().write_batch($values, $defs, $reps)?;
                c.close()?;
            }};
        }
        macro_rules! scalar {
            ($ty:ty,$v:expr) => {
                column!($ty, &batch.iter().map($v).collect::<Vec<_>>(), None, None)
            };
        }
        macro_rules! optional {
            ($v:expr) => {{
                let data: Vec<Option<i64>> = batch.iter().map($v).collect();
                let defs: Vec<_> = data.iter().map(|x| i16::from(x.is_some())).collect();
                column!(
                    Int64Type,
                    &data.into_iter().flatten().collect::<Vec<_>>(),
                    Some(&defs),
                    None
                );
            }};
        }
        scalar!(Int64Type, |s| s.sample.tick + 1);
        scalar!(Int64Type, |s| s.sample.tick);
        scalar!(ByteArrayType, |s| ByteArray::from(
            s.sample.sample_id.as_str()
        ));
        scalar!(ByteArrayType, |s| ByteArray::from(s.state_sha.as_str()));
        scalar!(ByteArrayType, |s| ByteArray::from(s.snapshot_sha.as_str()));
        scalar!(ByteArrayType, |s| ByteArray::from(s.source_sha.as_str()));
        scalar!(ByteArrayType, |s| ByteArray::from(s.chain.as_str()));
        scalar!(ByteArrayType, |s| ByteArray::from(s.input_sha.as_str()));
        scalar!(Int64Type, |s| s.sample.origin_ms);
        optional!(|s| s.sample.timing.as_ref().map(|t| t.wake_ms));
        optional!(|s| s.sample.timing.as_ref().map(|t| t.ecs_acquired_ms));
        scalar!(Int64Type, |s| s.sample.capture_ms);
        scalar!(Int64Type, |s| s.read_ms);
        scalar!(Int64Type, |s| s.started);
        scalar!(Int64Type, |s| s.finished);
        optional!(|s| s.ack);
        scalar!(Int64Type, |s| s.received_unix_us);
        scalar!(Int64Type, |s| s.sample.watermark);
        scalar!(Int64Type, |s| s.sample.carrier.0);
        scalar!(Int64Type, |s| s.sample.carrier.1);
        scalar!(Int64Type, |s| s.sample.new_carriers.len() as i64);
        scalar!(BoolType, |s| s.sample.new_carriers.is_empty());
        for (i, period) in decode::PERIOD.iter().enumerate() {
            scalar!(Int64Type, |s| s.counts[i]);
            scalar!(Int64Type, |s| s.clocks[i]);
            scalar!(BoolType, |s| s.sample.tick % period == 0);
        }
        for i in 0..3 {
            let values: Vec<f32> = batch.iter().flat_map(|s| &s.h[i]).copied().collect();
            // Every list is present and non-empty. Rep=0 begins each new tick.
            let mut reps = vec![1; values.len()];
            for start in reps.iter_mut().step_by(batch[0].h[i].len()) {
                *start = 0;
            }
            column!(
                FloatType,
                &values,
                Some(&vec![1; values.len()]),
                Some(&reps)
            );
        }
        group.close()?;
    }
    w.close()?;
    Ok(())
}
