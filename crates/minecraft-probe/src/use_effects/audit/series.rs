//! Packet serials are local to one login. This reducer only sees verified
//! complete projections of the ordinary hand or food on that connection.
use emo_minecraft_probe::hud::Hud;
use eyre::{Result, ensure, eyre};
use serde::Serialize;

/// The gateway retains the last 16 own events. Their presence is never
/// evidence for a server write, but a later snapshot cannot rewrite them.
pub(super) fn signals(h: &Hud, prior: Option<&Hud>) -> Result<()> {
    let rows = &h.ordinary_use_signals;
    ensure!(
        rows.len() <= 16
            && rows.windows(2).all(|pair| pair[0].0 < pair[1].0)
            && rows.iter().all(|(seq, label)| {
                h.login
                    .is_some_and(|login| login < *seq && *seq <= h.watermark)
                    && matches!(
                        label.as_str(),
                        "own_event_9" | "own_using_item" | "own_using_cleared"
                    )
            }),
        "ordinary signal source"
    );
    if let Some(previous) = prior {
        let old = &previous.ordinary_use_signals;
        let retained = rows.partition_point(|(seq, _)| *seq <= previous.watermark);
        let added = rows.len() - retained;
        let dropped = (old.len() + added).saturating_sub(16);
        ensure!(
            rows[..retained] == old[dropped..],
            "ordinary signal continuity"
        );
    }
    Ok(())
}

/// The pinned SetHealth encoder reads the stored level and f32 saturation.
/// Keep saturation bits distinct from the level used for change detection.
pub(super) struct NutritionWrite {
    pub before: [i64; 2],
    pub after: [i64; 2],
    pub to_ms: u64,
}

pub(super) fn nutrition(
    pre: (u32, f32),
    writes: &[NutritionWrite],
    packets: impl Iterator<Item = (u64, u32, f32)>,
) -> Result<()> {
    let pair = |level: u32, sat: f32| [i64::from(level), i64::from(sat.to_bits())];
    let mut current = pair(pre.0, pre.1);
    let mut stored = current;
    for write in writes {
        ensure!(write.before == stored, "nutrition baseline");
        stored = write.after;
    }
    // W4 may not deliver the intermediate value. Match only forward in
    // server order, retaining repeats and never inferring a missing packet.
    let mut remaining = writes.iter();
    for (ms, level, sat) in packets {
        let value = pair(level, sat);
        if value != current {
            let change = remaining
                .find(|w| w.after == value)
                .ok_or_else(|| eyre!("nutrition contradiction"))?;
            // The eat guard closes before send_health at hunger.rs:117.
            // The external effect closes before the player's tick_health.
            ensure!(ms >= change.to_ms, "nutrition change before write end");
            current = value;
        }
    }
    Ok(())
}

pub(super) fn permit(
    durable_ms: u64,
    request_ms: u64,
    until_ms: u64,
    release: Option<(u64, u64)>,
) -> Result<()> {
    // The local lifetime starts in the actuator, before the parent sees
    // the request. Parent close and the release wait may run concurrently.
    let start = until_ms
        .checked_sub(600)
        .ok_or_else(|| eyre!("local permit or E"))?;
    ensure!((durable_ms..=request_ms).contains(&start), "permit start");
    if let Some((finished_ms, delay)) = release {
        ensure!(
            start.checked_sub(finished_ms).is_some_and(|ms| ms >= delay),
            "early release request"
        );
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub(super) struct Series {
    login: u64,
    before_field: u64,
    before_sample: u64,
    e: u64,
    after_sample: u64,
    pub before: i32,
    pub value: i32,
    pub first_change: Option<u64>,
    pub carrier: u64,
    changes: usize,
    repeats: usize,
}

impl Series {
    pub fn new(login: u64, field: u64, sample: u64, e: u64, post: u64, value: i32) -> Result<Self> {
        // Here login, food and inventory are all *distinct* packets.
        ensure!(
            0 < login && login < field && field <= sample && sample <= e && e <= post,
            "invalid field window"
        );
        Ok(Self {
            login,
            before_field: field,
            before_sample: sample,
            e,
            after_sample: post,
            before: value,
            value,
            first_change: None,
            carrier: field,
            changes: 0,
            repeats: 0,
        })
    }

    pub fn apply(&mut self, packet: u64, value: i32) -> Result<()> {
        ensure!(
            self.before_sample.max(self.carrier) < packet && packet <= self.after_sample,
            "field carrier order"
        );
        if self.value != value {
            ensure!(packet > self.e, "change before or at enqueue");
            self.first_change.get_or_insert(packet);
            self.changes += 1;
        } else if packet > self.e {
            self.repeats += 1;
        }
        self.value = value;
        self.carrier = packet;
        Ok(())
    }

    pub fn single_change(&self) -> bool {
        self.changes == 1
            && self
                .first_change
                .is_some_and(|n| self.e < n && n <= self.carrier)
    }

    pub fn unchanged(&self) -> bool {
        self.changes == 0
    }

    // Only evaluates consistency with an already measured write. This
    // function cannot produce, revoke or attribute a server measurement.
    pub fn consistency(&self, write: [i32; 2]) -> &'static str {
        if self.carrier <= self.e {
            "MISSING"
        } else if [self.before, self.value] != write || !self.single_change() {
            "CONTRADICTION"
        } else {
            "MATCH"
        }
    }
}
