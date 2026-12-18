//! Only compact per-tick telemetry is accumulated. Birth has a separate clock.
use crate::{pg, state::ms};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

pub const PERIOD_NS: u64 = 100_000_000;
pub fn now(origin: Instant) -> u64 {
    origin.elapsed().as_nanos() as u64
}
pub fn scheduled(t: u32, paced: bool) -> Option<u64> {
    paced.then(|| ms(t) * 1_000_000)
}
pub fn wait(origin: Instant, target: Option<u64>) {
    if let Some(target) = target {
        while let Some(left) = target.checked_sub(now(origin)) {
            std::thread::sleep(Duration::from_nanos(left));
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Tick {
    pub tick: u32,
    pub due_ns: Option<u64>,
    pub start_ns: u64,
    pub ingest_ns: u64,
    pub compute_encode_ns: u64,
    pub commit_ns: u64,
    pub ack_ns: u64,
    pub state_bytes: u64,
    pub payload_bytes: u64,
    pub state_sha256: String,
    pub episodes: usize,
    pub credits: u64,
    pub weight_updates: u64,
}
impl Tick {
    fn processing(&self) -> u64 {
        self.ack_ns - self.start_ns
    }
    fn tardiness(&self) -> u64 {
        self.due_ns.map_or(0, |d| self.start_ns - d)
    }
    fn missed_deadline(&self) -> bool {
        self.due_ns.is_some_and(|d| self.ack_ns > d + PERIOD_NS)
    }
}

pub fn free_bytes(dir: &Path) -> Result<u64> {
    let stats = rustix::fs::statvfs(dir)?;
    Ok(stats.f_bavail * stats.f_frsize)
}
pub fn sample(dir: &Path, url: &str, tick: u32) -> Result<Value> {
    let status = fs::read_to_string("/proc/self/status")?;
    let kib = |name: &str| -> Result<u64> {
        Ok(status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|v| v.split_whitespace().next())
            .context("writer RSS")?
            .parse()?)
    };
    let free = free_bytes(dir)?;
    ensure!(free > 0, "no available trial capacity at tick {tick}");
    Ok(
        json!({"at_tick":tick,"pg":pg::metrics(url)?,"free_bytes":free,
        "writer_rss_kib":kib("VmRSS:")?,"writer_peak_rss_kib":kib("VmHWM:")?}),
    )
}

pub(crate) fn distribution(mut data: Vec<u64>) -> Value {
    let n = data.len();
    data.sort_unstable();
    let q = |pct: usize| data[(n * pct).div_ceil(100) - 1];
    let over = data.iter().filter(|&&x| x > PERIOD_NS).count();
    json!({"p50":q(50),"p99":q(99),"max":data[n-1],"over_100ms":over,"over_fraction":over as f64/n as f64})
}

fn summarize(rows: &[Tick], prior_ack: u64) -> Value {
    let n = rows.len();
    let last = &rows[n - 1];
    let elapsed = last.ack_ns - prior_ack;
    let stats = |value: fn(&Tick) -> u64| distribution(rows.iter().map(value).collect());
    let missed = rows.iter().filter(|t| t.missed_deadline()).count();
    let paced = last.due_ns.map(|_| {
        json!({"start_delay_ns":stats(Tick::tardiness),
        "missed_deadlines":missed,"missed_fraction":missed as f64/n as f64})
    });
    let mut previous = prior_ack;
    let mut intervals = Vec::with_capacity(n);
    for row in rows {
        intervals.push(row.ack_ns - previous);
        previous = row.ack_ns;
    }
    json!({"first":rows[0].tick,"last":last.tick,"ticks":n,"elapsed_ns":elapsed,
        "effective_hz":n as f64*1e9/elapsed as f64,
        "ack_interval_ns":distribution(intervals),
        "processing_ns":stats(Tick::processing),"sync_commit_ns":stats(|r|r.commit_ns),
        "ingest_ns":stats(|r|r.ingest_ns),"compute_encode_ns":stats(|r|r.compute_encode_ns),"paced":paced,
        "state_bytes":rows.iter().map(|r|r.state_bytes).sum::<u64>(),
        "journal_payload_bytes":rows.iter().map(|r|r.payload_bytes).sum::<u64>(),
        "final_state_bytes":last.state_bytes,"episodes":last.episodes,
        "credits":last.credits,"weight_updates":last.weight_updates})
}

pub fn report(ticks: &[Tick], samples: &[Value], paced: bool, archive: &Value) -> Result<Value> {
    let (birth, rows) = ticks.split_first().context("missing birth")?;
    ensure!(
        birth.tick == 0
            && birth.payload_bytes == 0
            && !rows.is_empty()
            && samples.len() == rows.len().div_ceil(600) + 1,
        "timing range"
    );
    let mut prev = 0;
    for (i, r) in rows.iter().enumerate() {
        ensure!(
            r.tick as usize == i + 1
                && r.start_ns >= prev
                && r.due_ns == scheduled(r.tick, paced)
                && r.start_ns >= r.due_ns.unwrap_or_default()
                && r.ack_ns > r.start_ns
                && r.processing() >= r.ingest_ns + r.compute_encode_ns + r.commit_ns,
            "invalid timing at tick {}",
            r.tick
        );
        prev = r.ack_ns;
    }
    let mut intervals = Vec::new();
    let mut ack = 0;
    let mut size = birth.state_bytes;
    let mut episodes = 0;
    for (batch, pair) in rows.chunks(600).zip(samples.windows(2)) {
        let last = &batch[batch.len() - 1];
        ensure!(pair[1]["at_tick"] == last.tick, "wrong sample end");
        let mut stats = summarize(batch, ack);
        stats["state_growth_bytes"] = json!(last.state_bytes as i64 - size as i64);
        stats["new_episodes"] = json!(last.episodes - episodes);
        stats["storage"] = pair[1].clone();
        for (field, key) in [
            ("wal_bytes", "wal_delta_bytes"),
            ("total_bytes", "pg_growth_bytes"),
        ] {
            let read = |i: usize| pair[i]["pg"][field].as_i64().context("missing PG counters");
            stats[key] = json!(read(1)? - read(0)?);
        }
        intervals.push(stats);
        ack = last.ack_ns;
        episodes = last.episodes;
        size = last.state_bytes;
    }
    let total = ticks.iter().map(|r| r.state_bytes).sum::<u64>();
    let parquet = archive["parquet_bytes"].as_u64().context("Parquet size")?;
    ensure!(
        archive["state_bytes"] == total && parquet > 0,
        "size reconciliation"
    );
    let end = samples.last().context("final counters")?;
    let wal = |v: &Value| v["pg"]["wal_bytes"].as_u64().context("WAL");
    let delta = wal(end)? - wal(&samples[0])?;
    let pg_bytes = end["pg"]["total_bytes"].as_u64().context("PG size")?;
    let daily = (rows.len() == 36000 && paced).then(|| {
        json!({
        "logical_hours":24,"state_bytes":total*24,"wal_generated_bytes":delta*24,
        "parquet_bytes":parquet*24,"pg_table_bytes":pg_bytes*24})
    });
    Ok(
        json!({"overall":summarize(rows,0),"intervals":intervals,"birth":birth,
        "after_schema":samples[0],"pg_including_birth_bytes":end["pg"]["total_bytes"],
        "state_including_birth_bytes":total,"wal_including_birth_delta_bytes":delta,
        "state_to_parquet_ratio":total as f64/parquet as f64,"constant_hour_daily_estimate":daily}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absolute_grid_preserves_overruns() {
        let mut ack = 0;
        let mut rows = Vec::new();
        for (i, ms) in [100, 251, 1, 1].into_iter().enumerate() {
            let tick = i as u32 + 1;
            let due_ns = scheduled(tick, true);
            let start_ns = ack.max(due_ns.unwrap());
            ack = start_ns + ms * 1_000_000;
            rows.push(Tick {
                tick,
                due_ns,
                start_ns,
                ack_ns: ack,
                ingest_ns: 0,
                compute_encode_ns: 0,
                commit_ns: 0,
                state_bytes: 1,
                payload_bytes: 1,
                state_sha256: String::new(),
                episodes: 0,
                credits: 0,
                weight_updates: 0,
            });
        }
        let stats = summarize(&rows, 0);
        assert_eq!(stats["processing_ns"]["over_100ms"], 1);
        assert_eq!(stats["paced"]["missed_deadlines"], 2);
        assert_eq!(stats["paced"]["start_delay_ns"]["max"], 151_000_000);
        assert_eq!(scheduled(36_000, true), Some(3_600_000_000_000));
        assert_eq!(scheduled(1, false), None);
        assert_eq!(rows.len(), 4);
    }
}
