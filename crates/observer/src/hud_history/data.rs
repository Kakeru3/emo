use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const PERIODS: [usize; 3] = [1, 10, 600];
pub const WIDTH: [usize; 3] = [512, 1024, 512];
pub const START: [usize; 3] = [0, 512, 1536];
pub const NAME: [&str; 3] = ["Fast", "Mid", "Slow"];
pub type Packet = (u64, u64, f32, u32, f32);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    format: String,
    pub source_manifest_sha256: String,
    pub source: Value,
    pub identity: Value,
    passes: usize,
    value_scale: String,
    pub birth: Value,
    pub end: Option<Value>,
    pub status: String,
    pub samples: usize,
    pub steps: Vec<Step>,
    #[serde(skip)]
    pub receipts: BTreeMap<u64, usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub revision: usize,
    pub tick: usize,
    pub commit_id: String,
    pub sample_id: String,
    pub applied: Value,
    pub slot_reads: Value,
    pub state_sha256: String,
    pub snapshot_sha256: String,
    pub source_sha256: String,
    pub input_sha256: String,
    pub source_chain: String,
    pub watermark: u64,
    pub carrier: Packet,
    pub new_carriers: Vec<Packet>,
    pub origin_ms: u64,
    pub wake_ms: Option<u64>,
    pub ecs_acquired_ms: Option<u64>,
    pub capture_ms: u64,
    pub read_ms: u64,
    pub model_started_ms: u64,
    pub model_finished_ms: u64,
    pub commit_ack_ms: Option<u64>,
    pub received_unix_us: i64,
    pub group_updates: [usize; 3],
    pub logical_last_update_ms: [usize; 3],
    pub updated: [bool; 3],
    pub latent_bits: [Vec<u32>; 3],
    pub input_bits: Vec<u32>,
}

impl History {
    pub fn parse(raw: &[u8], pin: &str) -> Result<Self> {
        let mut h: History = serde_json::from_slice(raw)?;
        ensure!(
            h.format == "emo.hud-history.v1"
                && h.source_manifest_sha256 == pin
                && h.source["format"] == "emo.core-trace.parquet.v2"
                && h.source["first"] == 1
                && h.passes == 1
                && h.value_scale == "stored recurrent state (dimensionless IEEE binary32)"
                && h.identity["group_dims"] == json!(WIDTH)
                && h.identity["periods"] == json!(PERIODS)
                && h.identity["profile"] == "REFERENCE_ONLY"
                && h.identity["qualification"] == "NOT_QUALIFIED"
                && h.birth["revision"] == 1
                && (1..=620).contains(&h.samples)
                && h.steps.len() == h.samples
                && h.source["last"] == h.samples + 1 + usize::from(h.end.is_some()),
            "invalid HUD header"
        );
        match &h.end {
            None => ensure!(h.status == "open_prefix", "missing terminal"),
            Some(e) => ensure!(
                e["revision"] == h.samples + 2
                    && match h.status.as_str() {
                        "complete" => h.samples == 620 && e["completed"] == true,
                        "incomplete" => e["completed"] == false,
                        _ => false,
                    },
                "invalid terminal"
            ),
        }
        for (i, s) in h.steps.iter().enumerate() {
            let t = i + 1;
            ensure!(
                s.tick == t
                    && s.revision == t + 1
                    && s.commit_id == format!("step.{t}")
                    && s.latent_bits.each_ref().map(Vec::len) == WIDTH
                    && s.input_bits.len() == 512
                    && s.latent_bits
                        .iter()
                        .flatten()
                        .chain(&s.input_bits)
                        .all(|v| f32::from_bits(*v).is_finite())
                    && s.group_updates == PERIODS.map(|p| t / p)
                    && s.logical_last_update_ms == PERIODS.map(|p| t / p * p * 100)
                    && s.updated == PERIODS.map(|p| t.is_multiple_of(p))
                    && s.commit_ack_ms.is_some() == (t < h.samples || h.end.is_some())
                    && s.applied["record_id"] == s.sample_id
                    && s.applied["world_id"] == h.source["branch"]
                    && s.applied["sha256"] == s.source_sha256
                    && s.applied["received_unix_us"] == s.received_unix_us,
                "invalid HUD sample {t}"
            );
            for packet in &s.new_carriers {
                ensure!(h.receipts.insert(packet.0, t).is_none(), "duplicate packet");
            }
            ensure!(h.receipts.contains_key(&s.carrier.0), "missing HUD receipt");
            for id in s.events().context("invalid events")? {
                ensure!(
                    packet_id(id).is_some_and(|p| h.receipts.contains_key(&p)),
                    "missing event receipt"
                );
            }
        }
        Ok(h)
    }
}

pub fn packet_id(id: &Value) -> Option<u64> {
    id.as_str()?.rsplit_once(".set_health.")?.1.parse().ok()
}
impl Step {
    pub fn events(&self) -> Option<&Vec<Value>> {
        self.slot_reads["event_ids"].as_array()
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Selection {
    pub dim: usize,
    pub tick: usize,
    pub input: usize,
}
impl Selection {
    pub fn group(self) -> usize {
        match self.dim {
            0..512 => 0,
            512..1536 => 1,
            _ => 2,
        }
    }
    pub fn window(self) -> Option<(usize, usize)> {
        let p = PERIODS[self.group()];
        let u = self.tick / p * p;
        (u > 0).then(|| (u - p + 1, u))
    }
    pub fn parse(query: Option<&str>, n: usize) -> Option<Self> {
        let Some(q) = query else {
            return Some(Self {
                dim: 0,
                tick: n,
                input: n,
            });
        };
        let mut fields = BTreeMap::new();
        for pair in q.split('&') {
            let (k, v) = pair.split_once('=')?;
            if !matches!(k, "d" | "rev" | "at")
                || !v.bytes().all(|c| c.is_ascii_digit())
                || fields.insert(k, v.parse::<usize>().ok()?).is_some()
            {
                return None;
            }
        }
        let tick = fields.get("rev")?.checked_sub(1)?;
        let dim = *fields.get("d")?;
        let input = fields.get("at").copied().unwrap_or(tick);
        let s = Self { dim, tick, input };
        (tick > 0
            && tick <= n
            && dim < 2048
            && (input == tick || s.window().is_some_and(|(a, b)| (a..=b).contains(&input))))
        .then_some(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn updates_follow_tick_not_revision() {
        for (dim, tick, window) in [
            (511, 9, Some((9, 9))),
            (512, 9, None),
            (1535, 10, Some((1, 10))),
            (512, 21, Some((11, 20))),
            (1536, 599, None),
            (2047, 600, Some((1, 600))),
            (1536, 601, Some((1, 600))),
        ] {
            let s = Selection::parse(Some(&format!("rev={}&d={dim}", tick + 1)), 620).unwrap();
            assert_eq!(s.window(), window);
        }
    }
    #[test]
    fn reject_wrong_inputs_instead_of_resetting() {
        for q in [
            "",
            "d=1",
            "rev=1&d=0",
            "rev=4&d=2048",
            "rev=622&d=0",
            "rev=2&d=0&d=1",
            "rev=2&d=0&at=0",
            "rev=10&d=512&at=1",
            "rev=22&d=512&at=10",
            "d=1&rev=2&path=a",
            "rev=+2&d=0",
        ] {
            assert_eq!(Selection::parse(Some(q), 620), None);
        }
    }
}
