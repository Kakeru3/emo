//! Store timings travel in their own receipt. Cold readback reconstructs
//! the two outer intervals from the original clock log, independently.
use crate::{
    BRANCH, Trial, file_sha, pair,
    timing::{self, PERIOD_NS, Tick},
};
use anyhow::{Context, Result, ensure};
use persistence::diagnostics::{CommitWait, Kind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
    time::Instant,
};

pub const TICKS: u32 = 3600;
const EVENTS: usize = 2 * TICKS as usize + 1;
const LOG: &str = "commit-waits.jsonl";
const BUFFER_BYTES: usize = EVENTS * size_of::<CommitWait>() + 8192;
const _: () = assert!(BUFFER_BYTES <= 2 * 1024 * 1024);

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Off,
    On,
}

pub fn buffer<'a>(mode: Option<Mode>) -> Option<Vec<CommitWait<'a>>> {
    (mode == Some(Mode::On)).then(|| Vec::with_capacity(EVENTS))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Event<'a> {
    agent: &'a str,
    branch: &'a str,
    epoch: i64,
    tick: i64,
    kind: &'a str,
    request_ns: u64,
    response_ns: u64,
    success: bool,
}

// No IO or per-event string allocation while pacing. A failed Store operation
// also retains the prefix including any failed COMMIT, without a success receipt.
pub fn write(dir: &Path, waits: &[CommitWait], birth: Instant, normal: Instant) -> Result<String> {
    let path = dir.join(LOG);
    let mut out = BufWriter::with_capacity(8192, File::create_new(&path)?);
    for w in waits {
        let origin = if w.sequence == 0 { birth } else { normal };
        let relative = |at: Instant| -> Result<u64> {
            Ok(at
                .checked_duration_since(origin)
                .context("wrong clock origin")?
                .as_nanos()
                .try_into()?)
        };
        let row = Event {
            agent: w.writer.scope.agent_id,
            branch: w.writer.scope.branch_id,
            epoch: w.writer.epoch,
            tick: w.sequence,
            kind: match w.kind {
                Kind::Journal => "journal",
                Kind::State => "state",
                Kind::Quarantine => "quarantine",
            },
            request_ns: relative(w.request)?,
            response_ns: relative(w.response)?,
            success: w.success,
        };
        serde_json::to_writer(&mut out, &row)?;
        writeln!(out)?;
    }
    out.flush()?;
    out.get_ref().sync_all()?;
    drop(out);
    file_sha(&path)
}

struct Events<R> {
    input: R,
    line: String,
}
impl<R: BufRead> Events<R> {
    fn duration(
        &mut self,
        agent: &str,
        tick: u32,
        kind: &str,
        start: u64,
        end: u64,
    ) -> Result<u64> {
        self.line.clear();
        self.input.by_ref().take(1024).read_line(&mut self.line)?;
        ensure!(
            self.line.ends_with('\n'),
            "missing or truncated {kind} at {tick}"
        );
        let row: Event = serde_json::from_str(&self.line)?;
        ensure!(
            row.agent == agent
                && row.branch == BRANCH
                && row.epoch == 1
                && row.tick == i64::from(tick)
                && row.kind == kind
                && row.success,
            "wrong COMMIT identity or failure for {kind} at {tick}"
        );
        ensure!(
            start <= row.request_ns && row.request_ns <= row.response_ns && row.response_ns <= end,
            "{kind} COMMIT outside Store interval at {tick}"
        );
        Ok(row.response_ns - row.request_ns)
    }
}

struct Row<'a> {
    outer: &'a Tick,
    journal: u64,
    state: u64,
}

impl Row<'_> {
    fn processing(&self) -> u64 {
        self.outer.ack_ns - self.outer.start_ns
    }
    fn delay(&self) -> u64 {
        self.outer.start_ns - u64::from(self.outer.tick) * PERIOD_NS
    }
    fn lateness(&self) -> u64 {
        (self.delay() + self.processing()).saturating_sub(PERIOD_NS)
    }
}

// All shares and combined waits are from the same rows, never a sum of
// percentiles. For an empty subset both quantiles and fractions are undefined.
fn stats(rows: &[&Row], measured: bool) -> Value {
    let count = rows.len();
    let missed = rows.iter().filter(|r| r.lateness() > 0).count();
    let total: u64 = rows.iter().map(|r| r.processing()).sum();
    let dist = |f: fn(&Row) -> u64| {
        if count == 0 {
            return Value::Null;
        }
        let data: Vec<_> = rows.iter().map(|r| f(r)).collect();
        let sum: u64 = data.iter().sum();
        let mut distribution = timing::distribution(data);
        distribution["sum_ns"] = json!(sum);
        distribution
    };
    let component = |f: fn(&Row) -> u64| {
        let mut result = dist(f);
        if total > 0 {
            result["fraction_of_processing"] =
                json!(rows.iter().map(|r| f(r)).sum::<u64>() as f64 / total as f64);
        }
        result
    };
    let inner = measured.then(|| {
        json!({
            "journal_commit_ns":component(|r|r.journal),
            "journal_other_ns":component(|r|r.outer.ingest_ns-r.journal),
            "state_commit_ns":component(|r|r.state),
            "state_other_ns":component(|r|r.outer.commit_ns-r.state),
            "combined_commit_ns":component(|r|r.journal+r.state),
        })
    });
    json!({
        "ticks":count,"processing_ns":dist(|r|r.processing()),
        "start_delay_ns":dist(|r|r.delay()),"deadline_overrun_ns":dist(|r|r.lateness()),
        "missed_deadlines":missed,"missed_fraction":(count>0).then(||missed as f64/count as f64),
        "ingest_ns":component(|r|r.outer.ingest_ns),"commit_ns":component(|r|r.outer.commit_ns),
        "compute_encode_ns":component(|r|r.outer.compute_encode_ns),
        "observation_setup_ns":component(|r|r.processing()-r.outer.ingest_ns-r.outer.commit_ns-r.outer.compute_encode_ns),
        "inner":inner
    })
}

fn summarize(rows: &[Row], measured: bool) -> Value {
    let mut selected = rows.iter().collect::<Vec<_>>();
    let all = stats(&selected, measured);
    selected.retain(|r| r.processing() > PERIOD_NS);
    json!({"first":rows[0].outer.tick,"last":rows[rows.len()-1].outer.tick,
        "all":all,"processing_over_100ms":stats(&selected, measured)})
}

fn reconcile(agent: &str, ticks: &[Tick], input: Option<impl BufRead>) -> Result<Value> {
    let mut events = input.map(|input| Events {
        input,
        line: String::with_capacity(1024),
    });
    let mut rows = Vec::with_capacity(TICKS as usize);
    let mut birth_state = None;
    ensure!(ticks.len() == TICKS as usize + 1, "paired clock range");
    let mut previous = 0;
    for (index, t) in ticks.iter().enumerate() {
        let tick = index as u32;
        let due = timing::scheduled(tick, tick != 0);
        ensure!(
            t.tick == tick
                && t.due_ns == due
                && t.start_ns >= due.unwrap_or_default().max(previous)
                && t.ack_ns > t.start_ns
                && t.ack_ns <= pair::MAX_SECS * 1_000_000_000,
            "invalid clock at {tick}"
        );
        let state_start = t
            .ack_ns
            .checked_sub(t.commit_ns)
            .context("negative state start")?;
        let journal_end = state_start
            .checked_sub(t.compute_encode_ns)
            .context("negative journal end")?;
        let journal_start = journal_end
            .checked_sub(t.ingest_ns)
            .context("negative journal start")?;
        ensure!(journal_start >= t.start_ns, "outer scope at {tick}");
        if tick == 0 {
            if let Some(stream) = &mut events {
                birth_state = Some(stream.duration(agent, tick, "state", state_start, t.ack_ns)?);
            }
            continue;
        }
        let (journal, state) = if let Some(stream) = &mut events {
            (
                stream.duration(agent, tick, "journal", journal_start, journal_end)?,
                stream.duration(agent, tick, "state", state_start, t.ack_ns)?,
            )
        } else {
            (0, 0)
        };
        previous = t.ack_ns;
        rows.push(Row {
            outer: t,
            journal,
            state,
        });
    }
    if let Some(mut stream) = events {
        ensure!(
            stream.input.fill_buf()?.is_empty(),
            "unexpected extra COMMIT"
        );
    }
    let measured = birth_state.is_some();
    Ok(
        json!({"unit":"ns","birth":{"journal_commit_ns":null,"state_commit_ns":birth_state},
        "normal_journal_commits_measured":if measured { TICKS } else { 0 },
        "normal_state_commits_measured":if measured { TICKS } else { 0 },
        "writer_buffer_bytes":if measured { BUFFER_BYTES } else { 0 },
        "overall":summarize(&rows, measured),
        "intervals":rows.chunks(600).map(|r|summarize(r,measured)).collect::<Vec<_>>()}),
    )
}

pub fn report(trial: &Trial, mode: Mode, ticks: &[Tick], ack: &Value) -> Result<Value> {
    let path = trial.dir.join(LOG);
    let input = match mode {
        Mode::On => {
            ensure!(
                ack["commit_waits_sha256"] == file_sha(&path)?,
                "COMMIT receipt mismatch"
            );
            Some(BufReader::new(File::open(&path)?))
        }
        Mode::Off => {
            ensure!(
                !path.try_exists()? && ack.get("commit_waits_sha256").is_none(),
                "unexpected OFF probe"
            );
            None
        }
    };
    let mut result = reconcile(&trial.agent, ticks, input)?;
    result["mode"] = json!(mode);
    result["log_sha256"] = ack["commit_waits_sha256"].clone();
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use persistence::{Scope, Writer};
    use std::{fs, time::Duration};

    const MS: u64 = 1_000_000;

    // First cycle exactly on time, then a 170 ms cycle. The next 65 ms cycle
    // also misses its deadline but must not enter the processing >100 ms set.
    fn ticks() -> Vec<Tick> {
        let mut previous = 0;
        (0..=TICKS)
            .map(|tick| {
                let due_ns = timing::scheduled(tick, tick != 0);
                let start_ns = previous.max(due_ns.unwrap_or_default());
                let ingest_ns = if tick == 0 { 0 } else { 30 * MS };
                let compute_encode_ns = 10 * MS;
                let commit_ns = match tick {
                    1 => 55,
                    2 => 125,
                    _ => 20,
                } * MS;
                let ack_ns = start_ns + 5 * MS + ingest_ns + compute_encode_ns + commit_ns;
                if tick > 0 {
                    previous = ack_ns;
                }
                Tick {
                    tick,
                    due_ns,
                    start_ns,
                    ingest_ns,
                    compute_encode_ns,
                    commit_ns,
                    ack_ns,
                    state_bytes: 1,
                    payload_bytes: u64::from(tick > 0),
                    state_sha256: String::new(),
                    episodes: 0,
                    credits: 0,
                    weight_updates: 0,
                }
            })
            .collect()
    }

    fn log(dir: &Path, ticks: &[Tick]) -> Result<String> {
        let writer = Writer {
            scope: Scope {
                agent_id: "agent",
                branch_id: "clock",
            },
            epoch: 1,
        };
        let birth = Instant::now();
        let normal = birth + Duration::from_nanos(ticks[0].ack_ns);
        let mut waits = buffer(Some(Mode::On)).unwrap();
        for t in ticks {
            let origin = if t.tick == 0 { birth } else { normal };
            let mut add = |kind, request, response| {
                waits.push(CommitWait {
                    writer,
                    kind,
                    sequence: i64::from(t.tick),
                    success: true,
                    request: origin + Duration::from_nanos(request),
                    response: origin + Duration::from_nanos(response),
                })
            };
            if t.tick > 0 {
                add(Kind::Journal, t.start_ns + 5 * MS, t.start_ns + 25 * MS);
            }
            add(Kind::State, t.ack_ns - t.commit_ns + 10 * MS, t.ack_ns);
        }
        assert_eq!(waits.len(), EVENTS);
        assert_eq!(waits.capacity(), EVENTS);
        write(dir, &waits, birth, normal)
    }

    #[test]
    fn round_trip_separates_birth_deadlines_and_same_row_contributions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ticks = ticks();
        let trial = Trial {
            agent: "agent".into(),
            dir: dir.path().to_owned(),
            ticks: TICKS,
            paced: true,
            plan_sha256: String::new(),
            mode: Some(Mode::On),
        };
        let ack = json!({"commit_waits_sha256":log(dir.path(), &ticks)?});
        assert!(report(&trial, Mode::On, &ticks, &json!({})).is_err());
        assert!(report(&trial, Mode::Off, &ticks, &json!({})).is_err());
        let data = report(&trial, Mode::On, &ticks, &ack)?;
        assert_eq!(
            data["birth"],
            json!({"journal_commit_ns":null,"state_commit_ns":10*MS})
        );
        assert_eq!(data["normal_state_commits_measured"], 3600);
        assert_eq!(data["normal_journal_commits_measured"], 3600);
        assert_eq!(data["writer_buffer_bytes"], BUFFER_BYTES);
        let all = &data["overall"]["all"];
        assert_eq!(all["ticks"], 3600);
        assert_eq!(all["processing_ns"]["over_100ms"], 1);
        assert_eq!(all["processing_ns"]["p99"], 65 * MS);
        assert_eq!(all["missed_deadlines"], 2);
        assert_eq!(all["start_delay_ns"]["max"], 70 * MS);
        assert_eq!(all["deadline_overrun_ns"]["max"], 70 * MS);
        let slow = &data["overall"]["processing_over_100ms"];
        assert_eq!(slow["ticks"], 1);
        for (name, expected) in [
            ("journal_commit_ns", 20),
            ("journal_other_ns", 10),
            ("state_commit_ns", 115),
            ("state_other_ns", 10),
            ("combined_commit_ns", 135),
        ] {
            assert_eq!(slow["inner"][name]["p50"], expected * MS);
            let fraction = slow["inner"][name]["fraction_of_processing"]
                .as_f64()
                .unwrap();
            assert!((fraction - expected as f64 / 170.0).abs() < 1e-12);
        }
        assert_eq!(data["intervals"].as_array().unwrap().len(), 6);
        assert_eq!(data["intervals"][0]["processing_over_100ms"], *slow);
        assert_eq!(data["intervals"][5]["first"], 3001);
        assert_eq!(data["intervals"][5]["last"], 3600);
        let empty = &data["intervals"][5]["processing_over_100ms"];
        assert_eq!(empty["ticks"], 0);
        assert_eq!(empty["missed_fraction"], Value::Null);
        assert_eq!(empty["processing_ns"], Value::Null);
        assert_eq!(empty["inner"]["journal_commit_ns"], Value::Null);
        Ok(())
    }

    #[test]
    fn off_retains_outer_data_without_imputing_inner_measurements() -> Result<()> {
        assert!(buffer(Some(Mode::Off)).is_none());
        assert!(buffer(None).is_none());
        let data = reconcile("agent", &ticks(), None::<&[u8]>)?;
        assert_eq!(data["normal_journal_commits_measured"], 0);
        assert_eq!(data["normal_state_commits_measured"], 0);
        assert_eq!(data["birth"]["state_commit_ns"], Value::Null);
        assert_eq!(data["overall"]["all"]["inner"], Value::Null);
        assert_eq!(
            data["overall"]["processing_over_100ms"]["commit_ns"]["max"],
            125 * MS
        );
        Ok(())
    }

    #[test]
    fn independent_join_refuses_bad_scope_tick_kind_result_and_ranges() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut ticks = ticks();
        log(dir.path(), &ticks)?;
        let text = fs::read_to_string(dir.path().join(LOG))?;
        let mut lines = text.split_inclusive('\n');
        let birth = lines.next().unwrap();
        let journal = lines.next().unwrap();
        let state = lines.next().unwrap();
        let reject = |input: &str, reason: &str| {
            let error = reconcile("agent", &ticks, Some(input.as_bytes())).unwrap_err();
            assert!(
                error.to_string().contains(reason),
                "{error} expected {reason}"
            );
        };
        for (field, value, reason) in [
            ("agent", json!("other"), "identity"),
            ("branch", json!("other"), "identity"),
            ("epoch", json!(2), "identity"),
            ("tick", json!(2), "identity"),
            ("kind", json!("state"), "identity"),
            ("success", json!(false), "failure"),
            ("request_ns", json!(105 * MS - 1), "outside"),
            ("response_ns", json!(135 * MS + 1), "outside"),
            ("response_ns", json!(105 * MS - 1), "outside"),
        ] {
            let mut event: Value = serde_json::from_str(journal)?;
            event[field] = value;
            reject(&format!("{birth}{event}\n"), reason);
        }
        let mut event: Value = serde_json::from_str(state)?;
        event["response_ns"] = json!(200 * MS + 1);
        reject(&format!("{birth}{journal}{event}\n"), "outside");
        reject(&birth.replace("state", "journal"), "identity");
        reject(&format!("{birth}{journal}{journal}"), "identity");
        reject(&format!("{birth}{state}"), "identity");
        reject(&format!("{birth}{journal}"), "missing");
        reject(&format!("{text}{state}"), "extra");
        ticks[1].commit_ns = ticks[1].ack_ns + 1;
        let error = reconcile("agent", &ticks, Some(text.as_bytes())).unwrap_err();
        assert!(error.to_string().contains("negative state start"));
        Ok(())
    }
}
