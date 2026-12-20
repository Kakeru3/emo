//! Rebuild process intervals and admission history from the raw ordered log.
use crate::{
    Result, add,
    monitor::{Action, DecoderTimes, Event, OUTPUT, Recovery, TTL, receipt},
    plan::Trigger,
    process::{self, Birth, BirthHistory, Context, Observation, ReapedCli, Sample},
    require, sub, timing,
    verbal::{Reply, Request},
};
use emo_contracts::Contracts;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_SPAN: u64 = 100_000_000;

#[derive(Default)]
pub struct Intervals {
    last: Option<(u64, u64, Sample)>,
    continuous: bool,
    gone: bool,
    pub gaps: u64,
    pub ticks: u64,
    pub present: Vec<(u64, u64)>,
    pub positive: Vec<(u64, u64)>,
}

impl Intervals {
    pub fn point(&mut self, before: u64, after: u64, next: &Sample) -> Result<()> {
        require(
            before <= after && next.stat.live() && !self.gone,
            "invalid or dead sample",
        )?;
        if let Some((left, right, previous)) = &self.last {
            require(
                previous.stat.identity() == next.stat.identity()
                    && previous.node == next.node
                    && *right <= before,
                "process or time changed",
            )?;
            let ticks = add(
                sub(next.stat.user, previous.stat.user)?,
                sub(next.stat.system, previous.stat.system)?,
            )?;
            if self.continuous && sub(after, *left)? <= MAX_SPAN && *right < before {
                self.present.push((*right, before));
                if ticks > 0 {
                    self.ticks = add(self.ticks, ticks)?;
                    self.positive.push((*right, before));
                }
            } else if self.continuous {
                self.gaps += 1
            }
        }
        self.last = Some((before, after, next.clone()));
        self.continuous = true;
        Ok(())
    }
    pub fn gap(&mut self) {
        self.gaps += 1;
        self.continuous = false
    }
}

#[derive(Default, Serialize)]
struct Job {
    id: String,
    scheduled: u64,
    busy_with: Option<usize>,
    submitted: Option<u64>,
    start_ticks: Option<u64>,
    delay_ns: Option<u64>,
    spawned: Option<u64>,
    pid: Option<u32>,
    spawn_failed: bool,
    decoder_pid: Option<u32>,
    #[serde(flatten)]
    times: DecoderTimes,
    #[serde(skip)]
    marker: bool,
    cpu_ticks: u64,
    gaps: u64,
    kill: Option<u64>,
    waited: Option<u64>,
    exit_status: Option<i32>,
    received: Option<u64>,
    checked: Option<u64>,
    outer_ns: Option<u64>,
    timely_proposal: bool,
    reply: Option<Reply>,
    #[serde(skip)]
    intervals: Intervals,
}

#[derive(Default)]
struct Overlap {
    peak: usize,
    full_ns: u64,
    periodic: u64,
    inventory: u64,
}
fn overlap<'a>(
    ranges: impl Iterator<Item = &'a (u64, u64)>,
    target: usize,
    goals: &[timing::Event],
) -> Result<Overlap> {
    let mut edges = BTreeMap::<u64, i32>::new();
    for &(start, end) in ranges {
        require(start < end, "empty interval")?;
        *edges.entry(start).or_default() += 1;
        *edges.entry(end).or_default() -= 1;
    }
    let mut summary = Overlap::default();
    let (mut count, mut previous) = (0usize, 0u64);
    for (at, delta) in edges {
        if count == target && target != 0 {
            summary.full_ns = add(summary.full_ns, sub(at, previous)?)?;
            for goal in goals {
                if goal
                    .start_ns
                    .is_some_and(|start| (previous..at).contains(&start))
                {
                    match goal.trigger {
                        Trigger::Initial => {}
                        Trigger::Periodic => summary.periodic += 1,
                        Trigger::Inventory => summary.inventory += 1,
                    }
                }
            }
        }
        count = count
            .checked_add_signed(delta as isize)
            .ok_or("negative concurrency")?;
        require(count <= target, "impossible parallelism")?;
        summary.peak = summary.peak.max(count);
        previous = at;
    }
    require(count == 0, "open interval")?;
    Ok(summary)
}

pub struct Window<'a> {
    pub level: usize,
    pub beginning: u64,
    pub end: u64,
    pub aborted: bool,
    pub recovery: &'a Recovery,
    pub context: Context<'a>,
}

pub struct Report {
    pub value: Value,
    pub complete: bool,
    pub launches: u64,
    pub peak: u64,
}

fn check_adopted(
    w: &Window<'_>,
    jobs: &[Job],
    workers: &BTreeSet<u32>,
    decoders: &BTreeSet<u32>,
    births: &mut BirthHistory,
) -> Result<()> {
    let mut reaped = BTreeSet::new();
    let mut groups = BTreeSet::new();
    for orphan in &w.recovery.adopted {
        process::check_terminal(orphan.wait_status)?;
        let child = &orphan.child;
        // A dedicated CLI leads one process group and launches at most one
        // decoder. Parentage changes on adoption, group and birth do not.
        require(
            child.pid > 1
                && child.pid != w.context.supervisor
                && child.parent == w.context.supervisor
                && !workers.contains(&child.pid)
                && reaped.insert(child.pid)
                && groups.insert(child.group),
            "unexpected or duplicate adopted process",
        )?;
        let owner = jobs
            .iter()
            .find(|j| j.pid == Some(child.group))
            .ok_or("unregistered adopted group")?;
        require(
            owner.reply.as_ref().is_none_or(|reply| {
                // Only an unclassified failure after spawn could have
                // bypassed the CLI's wait (e.g. a wait I/O error).
                !reply.usable()
                    || (owner.marker
                        && reply.requires_start().is_none()
                        && matches!(reply, Reply::Valid { status, .. } if status == "failed"))
            }),
            "inconsistent adopted process owner",
        )?;
        require(
            owner.decoder_pid.is_some() || !decoders.contains(&child.pid),
            "adopted decoder belongs to another worker",
        )?;
        ReapedCli {
            submitted: owner.submitted.ok_or("missing orphan parent submission")?,
            waited: owner.waited.ok_or("missing orphan parent wait")?,
            start_ticks: owner.start_ticks,
            last_decoder: owner
                .intervals
                .last
                .as_ref()
                .map(|(_, _, s)| s.stat.clone()),
        }
        .check_adopted(child, w.context.hz, births)?;
    }
    Ok(())
}

pub fn check(
    w: &Window<'_>,
    requests: &[Request],
    events: &[Event],
    goals: &[timing::Event],
    c: &Contracts,
) -> Result<Report> {
    check_stage(w, requests, events, goals, c, &mut BirthHistory::default())
}

pub fn check_stage(
    w: &Window<'_>,
    requests: &[Request],
    events: &[Event],
    goals: &[timing::Event],
    c: &Contracts,
    births: &mut BirthHistory,
) -> Result<Report> {
    let mut jobs = requests
        .iter()
        .map(|r| {
            Ok(Job {
                id: r.id.clone(),
                scheduled: add(w.beginning, r.offset_ns)?,
                ..Job::default()
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let mut lane = BTreeMap::<u64, usize>::new();
    let mut pids = BTreeSet::new();
    let mut children = BTreeSet::new();
    let mut next = 0;
    let mut previous = w.beginning;
    let mut active = 0;
    let mut peak = 0;
    let mut abnormal = false;
    for (position, Event { job: i, at, action }) in events.iter().enumerate() {
        let i = *i;
        let at = *at;
        let r = requests.get(i).ok_or("unplanned worker")?;
        require(
            previous <= at && jobs[i].scheduled <= at && at <= w.end,
            "worker event outside bounds",
        )?;
        // These synchronous operations cannot be interleaved by a peer.
        if position > 0 {
            let prior = &events[position - 1];
            let ordered = match &prior.action {
                Action::Submit => {
                    prior.job == i
                        && matches!(action, Action::Launched { .. } | Action::SpawnFailed { .. })
                }
                // The dispatch loop visits all peers at this offset before
                // polling any child. A stop can instead lead straight to
                // recovery, which prevents any subsequent submission.
                Action::Launched { .. } | Action::Busy { .. }
                    if requests
                        .get(next)
                        .is_some_and(|peer| peer.offset_ns == requests[prior.job].offset_ns) =>
                {
                    matches!(action, Action::Submit | Action::Busy { .. })
                        || (w.aborted && matches!(action, Action::Kill))
                }
                Action::Wait { .. } => prior.job == i && matches!(action, Action::Received { .. }),
                Action::Received { .. } => prior.job == i && matches!(action, Action::Checked(_)),
                _ => true,
            };
            require(ordered, "interleaved admission or receipt")?;
        }
        if matches!(action, Action::Submit | Action::Busy { .. }) {
            require(i == next && !abnormal, "out-of-order or repeated dispatch")?;
            next += 1;
            let unresolved = lane
                .get(&r.lane)
                .copied()
                .filter(|&j| jobs[j].checked.is_none_or(|t| t >= jobs[i].scheduled));
            let request = &mut jobs[i];
            match (action, unresolved) {
                (Action::Busy { previous }, Some(j)) if *previous == j => {
                    request.busy_with = Some(j)
                }
                (Action::Submit, None) => {
                    request.submitted = Some(at);
                    request.delay_ns = Some(sub(at, request.scheduled)?);
                    lane.insert(r.lane, i);
                }
                _ => return Err("wrong previous job resolution".into()),
            }
            previous = at;
            continue;
        }
        if abnormal {
            // close() sends every outstanding stop before its first wait.
            // An in-flight Wait/Received/Checked chain still runs to the end.
            require(
                matches!(
                    action,
                    Action::Kill | Action::Received { .. } | Action::Checked(_)
                ) || (matches!(action, Action::Wait { .. })
                    && jobs
                        .iter()
                        .all(|j| j.pid.is_none() || j.waited.is_some() || j.kill.is_some())),
                "polling after supervisor failure",
            )?;
        }
        let job = &mut jobs[i];
        let submitted = job.submitted.ok_or("unsubmitted worker result")?;
        require(
            job.checked.is_none() && !job.spawn_failed,
            "worker after terminal",
        )?;
        match action {
            Action::Launched { pid, start_ticks } if job.pid.is_none() => {
                require(
                    *pid > 1 && *pid != w.context.supervisor && pids.insert(*pid),
                    "invalid or reused child pid",
                )?;
                active += 1;
                peak = peak.max(active);
                require(active <= w.level as u64, "too many workers")?;
                job.pid = Some(*pid);
                job.start_ticks = *start_ticks;
                if let Some(ticks) = *start_ticks {
                    births.record(
                        w.context.hz,
                        Birth {
                            pid: *pid,
                            ticks,
                            submitted,
                            confirmed: at,
                        },
                    )?;
                }
                abnormal |= start_ticks.is_none();
                job.spawned = Some(at);
            }
            Action::SpawnFailed { .. } if job.pid.is_none() => {
                job.spawn_failed = true;
                abnormal = true
            }
            Action::Read { before, value } if job.waited.is_none() && job.kill.is_none() => {
                let pid = job.pid.ok_or("sample before launch")?;
                require(
                    *before >= previous && *before <= at && !job.intervals.gone,
                    "invalid sample position",
                )?;
                match value {
                    Observation::Identified(proof) => {
                        proof.check(&w.context, r, pid)?;
                        require(
                            Some(proof.cli.stat.start) == job.start_ticks,
                            "CLI start ticks changed",
                        )?;
                        let child = proof.decoder.stat.pid;
                        require(
                            job.times.identified.is_none() && children.insert(child),
                            "duplicate identification",
                        )?;
                        job.decoder_pid = Some(child);
                        births.record(
                            w.context.hz,
                            Birth::from_stat(&proof.decoder.stat, submitted, at),
                        )?;
                        job.intervals.point(*before, at, &proof.decoder)?;
                        job.times.record_live(*before, at);
                    }
                    Observation::Tick(sample) => {
                        require(job.times.identified.is_some(), "unidentified tick")?;
                        job.intervals.point(*before, at, sample)?;
                        job.times.record_live(*before, at);
                    }
                    Observation::Gone => {
                        require(job.times.identified.is_some(), "missing initial identity")?;
                        job.intervals.gone = true;
                    }
                    Observation::Missing => job.intervals.gap(),
                }
            }
            Action::Kill if job.pid.is_some() && job.kill.is_none() && job.waited.is_none() => {
                abnormal = true;
                job.kill = Some(at);
            }
            Action::Wait { raw } if job.pid.is_some() && job.waited.is_none() => {
                process::check_terminal(*raw)?;
                active = sub(active, 1)?;
                job.waited = Some(at);
                job.exit_status = Some(*raw);
                abnormal |= *raw != 0 || sub(at, submitted)? > TTL;
            }
            Action::Received {
                stdout,
                stderr,
                overflow,
            } if job.received.is_none() => {
                let exit = job.waited.ok_or("response before wait")?;
                require(
                    stdout.len() <= OUTPUT && stderr.len() <= OUTPUT,
                    "oversize worker journal",
                )?;
                let response = receipt(c, r, stdout, stderr, job.times.identified.is_some());
                job.marker = stderr == process::MARKER;
                job.times.check_elapsed(&response, sub(exit, submitted)?)?;
                abnormal |= *overflow || !response.usable();
                job.received = Some(at);
                let outer = sub(at, submitted)?;
                job.outer_ns = Some(outer);
                job.timely_proposal = response.timely_proposal(outer)
                    && job.exit_status == Some(0)
                    && !*overflow
                    && job.kill.is_none();
                job.reply = Some(response);
            }
            Action::Checked(result) if Some(result) == job.reply.as_ref() => job.checked = Some(at),
            _ => return Err("contradictory worker transcript".into()),
        }
        previous = at;
    }
    let recovery = w.recovery;
    require(pids.is_disjoint(&children), "decoder doubles as worker")?;
    check_adopted(w, &jobs, &pids, &children, births)?;
    let all_waited = recovery.all_waited;
    require(
        active == 0 || (!all_waited && recovery.adopted.is_empty()),
        "unreaped worker",
    )?;
    require(
        jobs.iter().all(|j| {
            j.submitted.is_none()
                || j.spawn_failed
                || (j.pid.is_some() && (j.checked.is_some() || (!all_waited && j.waited.is_none())))
        }),
        "missing worker terminal",
    )?;
    abnormal |= !all_waited
        || !recovery.adopted.is_empty()
        || !recovery.errors.is_empty()
        || next != requests.len();
    require(
        !abnormal || w.aborted,
        "incomplete worker log marked complete",
    )?;
    let present = overlap(
        jobs.iter().flat_map(|j| &j.intervals.present),
        w.level,
        goals,
    )?;
    let cpu = overlap(
        jobs.iter().flat_map(|j| &j.intervals.positive),
        w.level,
        goals,
    )?;
    for job in &mut jobs {
        job.cpu_ticks = job.intervals.ticks;
        job.gaps = job.intervals.gaps;
    }
    let coverage = jobs
        .iter()
        .all(|j| j.times.identified.is_some() && j.cpu_ticks > 0 && j.gaps == 0);
    let confirmed = !w.aborted
        && !abnormal
        && if w.level == 0 {
            requests.is_empty() && events.is_empty()
        } else {
            coverage && cpu.periodic > 0 && cpu.inventory > 0
        };
    let launches = pids.len() as u64;
    let terminals = |status: &str| {
        jobs.iter()
            .filter(|j| {
                matches!(&j.reply,
        Some(Reply::Valid{status:actual,..}) if actual==status)
            })
            .count()
    };
    let wall_timeouts = jobs
        .iter()
        .filter(|j| {
            matches!(&j.reply,
        Some(Reply::Valid{error:Some(reason),..}) if reason=="wall_budget_exceeded")
        })
        .count();
    Ok(Report {
        complete: !abnormal,
        launches,
        peak,
        value: json!({
            "jobs":jobs,"scheduled":requests.len(),"submitted":jobs.iter().filter(|j|j.submitted.is_some()).count(),
            "unreached":requests.len()-next,"busy":jobs.iter().filter(|j|j.busy_with.is_some()).count(),
            "waited":jobs.iter().filter(|j|j.waited.is_some()).count(),
            "proposed":terminals("proposed"),"failed":terminals("failed"),"cancelled":terminals("cancelled"),
            "wall_budget_exceeded":wall_timeouts,"invalid":jobs.iter().filter(|j|j.reply==Some(Reply::Invalid)).count(),
            "no_response":jobs.iter().filter(|j|j.reply==Some(Reply::NoResponse)).count(),
            "launches":launches,"identified":children.len(),"cpu_increased":jobs.iter().filter(|j|j.cpu_ticks>0).count(),
            "timely_proposals":jobs.iter().filter(|j|j.timely_proposal).count(),
            "present_peak":present.peak,"present_full_ns":present.full_ns,
            "cpu_peak":cpu.peak,"cpu_full_ns":cpu.full_ns,"periodic":cpu.periodic,"inventory":cpu.inventory,
            "load_confirmed":confirmed,"all_waited":all_waited,"complete":!abnormal
        }),
    })
}
