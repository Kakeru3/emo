//! 一つの本人接続に届いた順の検査。時刻を伴わない受信も連番に含める。
use super::{InstantRange, Launch, Loss, Need, Reading, SAFE, Scope};

const DIMENSION: &str = "minecraft:overworld";

#[derive(Clone, Debug)]
pub struct Update {
    /// 同じ接続の registry で解決できなかった場合は None。
    pub dimension: Option<String>,
    pub total_ticks: u64,
    pub partial_bits: u32,
    pub rate_bits: u32,
}

#[derive(Clone, Debug)]
pub enum Packet {
    Other,
    Login {
        entity: i32,
        dimension: String,
        survival: bool,
    },
    TickingState {
        rate_bits: u32,
        frozen: bool,
    },
    TickingStep(i32),
    SetTime {
        game_time: u64,
        updates: Vec<Update>,
    },
    UnknownTime,
}

#[derive(Clone, Debug)]
pub struct Receipt {
    pub scope: Scope,
    pub seq: u64,
    pub batch: u64,
    pub index: u64,
    pub at: Reading,
    pub packet: Packet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Carrier {
    pub seq: u64,
    pub game_time: u64,
}

/// 本人側が排他下で独立に報告する全受信上端、処理済み上端と現在の参照。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cut {
    pub received: u64,
    pub processed: u64,
    pub login_seq: Option<u64>,
    pub carrier: Option<Carrier>,
}

#[derive(Clone, Debug)]
pub struct Boundary {
    pub current: Launch,
    pub at: Reading,
    pub exclusive: bool,
    pub cut: Cut,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub scope: Scope,
    pub cut: Cut,
    pub checked_seq: u64,
    pub periodic: Carrier,
    pub received: InstantRange,
    pub at: InstantRange,
    pub upper: u64,
}

#[derive(Default)]
pub(super) struct Stream {
    seq: u64,
    batch: u64,
    index: u64,
    login: Option<u64>,
    state: bool,
    step: bool,
    individual: bool,
    periodic: Option<Carrier>,
    latest: Option<(Carrier, InstantRange)>,
}

impl Stream {
    pub(super) fn receive(
        &mut self,
        r: &Receipt,
        when: InstantRange,
        upper: u64,
    ) -> Result<(), Loss> {
        if r.seq > SAFE || self.seq.checked_add(1) != Some(r.seq) {
            return Err(Loss::Sequence);
        }
        // 空の取込単位があってよい。受信のある単位内は 1 から連続。
        if !(1..=SAFE).contains(&r.batch)
            || r.batch < self.batch
            || Some(r.index)
                != if r.batch == self.batch {
                    self.index.checked_add(1)
                } else {
                    Some(1)
                }
        {
            return Err(Loss::Batch);
        }
        match &r.packet {
            Packet::Other => (),
            Packet::Login {
                entity,
                dimension,
                survival,
            } => {
                if self.login.is_some()
                    || *entity != r.scope.entity
                    || dimension != DIMENSION
                    || !survival
                {
                    return Err(Loss::Login);
                }
                self.login = Some(r.seq);
            }
            _ if self.login.is_none() => return Err(Loss::BeforeLogin),
            Packet::TickingState { rate_bits, frozen } => {
                if self.state || *rate_bits != 20_f32.to_bits() || *frozen {
                    return Err(Loss::TickingState);
                }
                self.state = true;
            }
            Packet::TickingStep(0) if self.state && !self.step => self.step = true,
            Packet::TickingStep(_) => return Err(Loss::TickingStep),
            Packet::SetTime { game_time, updates } => {
                self.time(*game_time, updates, upper)?;
                let carrier = Carrier {
                    seq: r.seq,
                    game_time: *game_time,
                };
                if updates.is_empty() {
                    self.periodic = Some(carrier);
                }
                self.latest = Some((carrier, when));
            }
            Packet::UnknownTime => return Err(Loss::UnknownTime),
        }
        self.seq = r.seq;
        self.batch = r.batch;
        self.index = r.index;
        Ok(())
    }

    fn time(&mut self, g: u64, updates: &[Update], upper: u64) -> Result<(), Loss> {
        if g > SAFE {
            return Err(Loss::GameTime);
        }
        if let Some((previous, _)) = self.latest {
            let delta = g
                .checked_sub(previous.game_time)
                .ok_or(Loss::BackwardTime)?;
            if delta > 20 {
                return Err(Loss::Gap);
            }
        }
        match updates {
            [] => {
                if g % 20 != 19 {
                    return Err(Loss::Phase);
                }
                if let Some(last) = self.periodic
                    && g.checked_sub(last.game_time) != Some(20)
                {
                    return Err(Loss::Gap);
                }
                // g は第 g+1 反復の加算前に送った値。下界の繰上げには使わない。
                if g.checked_add(1).is_none_or(|n| n > upper) {
                    return Err(Loss::EarlyPeriodic);
                }
            }
            [one] => {
                if self.individual
                    || !self.step
                    || one.dimension.as_deref() != Some(DIMENSION)
                    || one.total_ticks > SAFE
                    || one.partial_bits != 0
                    || one.rate_bits != 1_f32.to_bits()
                {
                    return Err(Loss::Individual);
                }
                if g > upper {
                    return Err(Loss::EarlyIndividual);
                }
                self.individual = true;
            }
            _ => return Err(Loss::UnknownTime),
        }
        Ok(())
    }

    pub(super) fn verify(&self, b: &Boundary) -> Result<(), Loss> {
        if !b.exclusive {
            return Err(Loss::Exclusion);
        }
        if b.cut.received != self.seq || b.cut.processed != self.seq {
            return Err(Loss::Watermark);
        }
        if b.cut.login_seq != self.login || b.cut.carrier != self.latest.map(|(c, _)| c) {
            return Err(Loss::Carrier);
        }
        Ok(())
    }

    pub(super) fn sample(
        &self,
        b: &Boundary,
        at: InstantRange,
        upper: u64,
    ) -> Result<Sample, Need> {
        if self.login.is_none() {
            return Err(Need::Login);
        }
        if !self.state {
            return Err(Need::TickingState);
        }
        if !self.step {
            return Err(Need::TickingStep);
        }
        if !self.individual {
            return Err(Need::Individual);
        }
        // 同じ g の個別が後着する場合もある。値だけでは周期を指せない。
        let (periodic, received) = self.latest.ok_or(Need::Periodic)?;
        if self.periodic != Some(periodic) {
            return Err(Need::Periodic);
        }
        Ok(Sample {
            scope: b.current.actual.clone(),
            cut: b.cut,
            checked_seq: self.seq,
            periodic,
            received,
            at,
            upper,
        })
    }
}
