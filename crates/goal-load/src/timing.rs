//! One monotonic origin, one ordinary apply per row. Nothing waits for a job.
use crate::{
    Result, SECOND, STEP, STEPS, add, line, mul, now, ns,
    plan::{self, Due, Stage, Trigger},
    require, sub,
};
use emo_interests::goal_clock::{Clock, Head};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    thread,
    time::{Duration, Instant},
};

const THRESHOLD: u64 = 200_000_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Row {
    pub level: u64,
    pub t: u64,
    pub due: u64,
    pub wake: u64,
    pub within_wake: u64,
    pub published: u64,
    pub enter: u64,
    pub start: Option<u64>,
    pub finish: u64,
    pub after: Option<Head>,
    pub review_id: Option<String>,
    pub frame: Option<String>,
    pub error: Option<String>,
}

impl Row {
    // Until apply commits, even the comparison marker belongs to the
    // previous logical step. An error never advances that step.
    pub fn lag_exceeded(&self, beginning: u64) -> Result<bool> {
        let previous = sub(self.t, 1)?;
        let committed = if self.error.is_none() {
            self.t
        } else {
            previous
        };
        for at in [
            Some(self.wake),
            Some(self.published),
            Some(self.enter),
            self.start,
        ]
        .into_iter()
        .flatten()
        {
            if lagged(beginning, previous, at)? {
                return Ok(true);
            }
        }
        lagged(beginning, committed, self.finish)
    }
}

pub fn attempt(
    clock: &mut Clock,
    origin: Instant,
    level: u64,
    input: &Due,
    wake: u64,
    ordinal: u64,
    beginning: Option<u64>,
) -> Result<Row> {
    // The no-wait controls have no physical schedule or cutoff.
    let scheduled = add(beginning.unwrap_or(0), input.offset_ns)?;
    let published = now(origin)?;
    let input = input.input.clone();
    let t = input.current.at.core_step;
    let mut stamp = None;
    let enter = now(origin)?;
    let result = if let Some(b) = beginning
        && lagged(b, sub(t, 1)?, enter)?
    {
        Err("lag at apply entry".into())
    } else {
        clock.apply_timed(input, &mut stamp)
    };
    let finish = now(origin)?;
    let start = stamp.map(|stamp| ns(origin, stamp)).transpose()?;
    let (after, review_id, frame, error) = match result {
        Ok(f) => (
            Some(f.after.head),
            f.review.as_ref().map(|r| r.id.clone()),
            Some(serde_json::to_string(f)?),
            None,
        ),
        Err(e) => (None, None, None, Some(e)),
    };
    Ok(Row {
        level,
        t,
        due: scheduled,
        wake,
        within_wake: ordinal,
        published,
        enter,
        start,
        finish,
        after,
        review_id,
        frame,
        error,
    })
}

pub fn lagged(b: u64, committed: u64, at: u64) -> Result<bool> {
    Ok(sub(at, add(b, mul(committed, STEP)?)?)? > 2 * SECOND)
}
fn may_follow(ordinal: u64, scheduled: u64, wake: u64) -> bool {
    ordinal <= 4 && scheduled <= wake
}

#[derive(Default)]
pub struct State {
    pub stopped: AtomicBool,
    pub committed: AtomicU64,
    pub in_attempt: AtomicBool,
    pub recorded: AtomicU64,
}
pub fn drive(
    stage: &Stage,
    origin: Instant,
    b: u64,
    rows: &mut File,
    state: &State,
    clock: &mut Clock,
) -> Result<()> {
    let mut count = 0;
    while count < STEPS {
        require(!state.stopped.load(SeqCst), "supervisor stopped")?;
        let wake = now(origin)?;
        let next = add(b, stage.cycles[count as usize].offset_ns)?;
        if wake < next {
            thread::sleep(Duration::from_nanos(sub(next, wake)?));
            continue;
        }
        let mut ordinal = 1;
        while count < STEPS {
            let input = &stage.cycles[count as usize];
            let scheduled = add(b, input.offset_ns)?;
            if !may_follow(ordinal, scheduled, wake) {
                break;
            }
            require(
                !state.stopped.load(SeqCst)
                    && crate::process::signal() == 0
                    && !lagged(b, count, now(origin)?)?,
                "stop or lag before apply",
            )?;
            state.in_attempt.store(true, SeqCst);
            let row = attempt(clock, origin, stage.level, input, wake, ordinal, Some(b))?;
            let exceeded = row.lag_exceeded(b)?;
            if exceeded || row.error.is_some() {
                // Close admissions before publishing a possibly newer head.
                state.stopped.store(true, SeqCst);
            }
            if row.error.is_none() {
                state.committed.store(count + 1, SeqCst)
            }
            line(rows, &row)?;
            state.recorded.store(count + 1, SeqCst);
            state.in_attempt.store(false, SeqCst);
            require(!exceeded, "lag exceeded")?;
            require(row.error.is_none(), "apply failed")?;
            count += 1;
            ordinal += 1;
        }
        thread::yield_now();
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub level: u64,
    pub t: u64,
    pub trigger: Trigger,
    pub extra: Option<&'static str>,
    pub start_ns: Option<u64>,
    pub delay_ns: Option<u64>,
    pub from_publication_ns: Option<u64>,
    pub unknown: bool,
    pub finished: bool,
}
impl Event {
    fn new(
        stage: &Stage,
        due: &Due,
        trigger: Trigger,
        row: Option<&Row>,
        unknown_tail: bool,
    ) -> Result<Self> {
        let start = row.and_then(|r| r.start);
        let delay = if let (Some(start), Some(r)) = (start, row) {
            Some(sub(start, r.due)?)
        } else {
            None
        };
        let from = if let (Some(start), Some(r)) = (start, row) {
            Some(sub(start, r.published)?)
        } else {
            None
        };
        Ok(Self {
            level: stage.level,
            t: due.t,
            trigger,
            extra: due.extra,
            start_ns: start,
            delay_ns: delay,
            from_publication_ns: from,
            unknown: row.map_or(unknown_tail, |r| start.is_none() && r.error.is_none()),
            finished: row.is_some_and(|r| r.error.is_none()),
        })
    }
}

pub struct Audit {
    pub events: Vec<Event>,
    pub behavior: plan::Counts,
    pub timing_complete: bool,
    pub decisions_complete: bool,
    pub lag_exceeded: bool,
}

/// Validate a committed prefix. An explicitly uncertain suffix is never
/// extrapolated to a negative observation. A torn/unsealed file is rejected.
pub fn audit(
    stage: &Stage,
    b: u64,
    end: u64,
    rows: &[Row],
    save: Option<&[u8]>,
    unknown_tail: bool,
) -> Result<Audit> {
    require(
        rows.len() <= stage.cycles.len() && b <= end,
        "unexpected cycles",
    )?;
    let mut clock = Clock::new(stage.setup.clone())?;
    let mut last = b;
    let mut prior_wake = b;
    let mut ordinal = 0;
    let mut lag_exceeded = false;
    let mut events = vec![];
    for (i, due) in stage.cycles.iter().enumerate() {
        let row = rows.get(i);
        if let Some(r) = row {
            require(
                r.level == stage.level && r.t == due.t && r.due == add(b, due.offset_ns)?,
                "wrong cycle or schedule",
            )?;
            if ordinal > 0 && r.within_wake == ordinal + 1 {
                require(r.wake == prior_wake, "changed wake during catch-up")?;
            } else {
                require(r.within_wake == 1 && r.wake >= last, "wake regression")?;
            }
            ordinal = r.within_wake;
            prior_wake = r.wake;
            require(
                may_follow(ordinal, r.due, r.wake)
                    && last <= r.published
                    && r.wake <= r.published
                    && r.published <= r.enter
                    && r.enter <= r.finish
                    && r.finish <= end
                    && r.start.is_none_or(|start| {
                        r.enter <= start && start <= r.finish && due.trigger.is_some()
                    }),
                "cycle or marker order",
            )?;
            last = r.finish;
            lag_exceeded = r.lag_exceeded(b)?;
            require(!lag_exceeded || i + 1 == rows.len(), "continued after lag")?;
            if let Some(error) = &r.error {
                require(
                    !error.is_empty()
                        && i + 1 == rows.len()
                        && r.frame.is_none()
                        && r.after.is_none()
                        && r.review_id.is_none(),
                    "invalid failed attempt",
                )?;
            } else {
                let f = clock.apply(due.input.clone())?;
                require(
                    r.after == Some(f.after.head)
                        && r.review_id.as_deref() == f.review.as_ref().map(|d| d.id.as_str())
                        && f.review.is_some() == due.trigger.is_some()
                        && r.frame.as_deref() == Some(&serde_json::to_string(f)?),
                    "replayed decision mismatch",
                )?;
            }
        }
        if let Some(trigger) = due.trigger {
            events.push(Event::new(stage, due, trigger, row, unknown_tail)?);
        }
    }
    let decisions_complete = clock.history().len() == STEPS as usize;
    if let Some(saved) = save {
        require(clock.save()? == saved, "history bytes differ")?;
        Clock::restore(&stage.setup, clock.position().head, saved)?;
    } else {
        require(rows.is_empty(), "missing committed history")?
    }
    Ok(Audit {
        timing_complete: decisions_complete
            && !unknown_tail
            && !lag_exceeded
            && events.iter().all(|e| e.start_ns.is_some()),
        decisions_complete,
        events,
        behavior: plan::check_history(clock.history())?,
        lag_exceeded,
    })
}

fn tally<'a>(events: impl Iterator<Item = &'a Event>, complete: bool) -> Result<Value> {
    let (mut n, mut a, mut l, mut u, mut m) = (0_u64, 0_u64, 0_u64, 0_u64, 0_u64);
    let mut maximum = None;
    for event in events {
        n += 1;
        if let Some(delay) = event.delay_ns {
            a += 1;
            if delay >= THRESHOLD {
                l += 1
            }
            maximum = Some(maximum.map_or(delay, |value: u64| value.max(delay)));
        } else if event.unknown {
            m += 1
        } else {
            u += 1
        }
    }
    require(
        a + u + m == n && (!complete || a == n),
        "coverage accounting",
    )?;
    Ok(
        json!({"N":n,"A":a,"L":l,"U":u,"M":m,"max_ns":maximum,"bounds_numerator":[l,l+u+m],
        "at_most_one_percent":complete.then_some(mul(100,l)?<=n)}),
    )
}

pub fn summarize(events: &[Event], complete: bool) -> Result<Value> {
    Ok(json!({
        "primary":tally(events.iter().filter(|e|e.trigger!=Trigger::Initial),complete)?,
        "including_initial":tally(events.iter(),complete)?,
        "initial":tally(events.iter().filter(|e|e.trigger==Trigger::Initial),complete)?,
        "periodic":tally(events.iter().filter(|e|e.trigger==Trigger::Periodic),complete)?,
        "inventory":tally(events.iter().filter(|e|e.trigger==Trigger::Inventory),complete)?,
        "multiple_reasons":tally(events.iter().filter(|e|e.extra.is_some()),complete)?,
    }))
}
