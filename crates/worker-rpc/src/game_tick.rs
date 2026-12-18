//! private-game-tick-bound 1。REFERENCE_ONLY の局所時刻検査。
//! 真正な起動、変更経路の閉鎖と本人受信の完全性はホスト側の前提。
//! 結果に送出権、lease、実際の操作や結果帰属を含めない。
mod boot;
mod clock;
mod intent;
mod stream;

pub use boot::*;
pub use clock::*;
pub use intent::*;
pub use stream::*;

use emo_contracts::{Contracts, MAX_ENVELOPE_BYTES};
use std::rc::Rc;

const SAFE: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss {
    Scope,
    Profile,
    Missing(Control),
    Unverified(Control),
    Changed(Control),
    Clock,
    Unit,
    Regression,
    Overflow,
    Horizon,
    Sequence,
    Batch,
    BeforeLogin,
    Login,
    TickingState,
    TickingStep,
    Individual,
    UnknownTime,
    GameTime,
    BackwardTime,
    Gap,
    Phase,
    EarlyPeriodic,
    EarlyIndividual,
    Exclusion,
    Watermark,
    Carrier,
    Disconnected,
    Died,
    Reconnected,
    Replaced,
    Stopped,
    EvidenceLost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Login,
    TickingState,
    TickingStep,
    Individual,
    Periodic,
    Selection,
    Original,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Origin,
    Choice,
    AlreadySelected,
    Size,
    Digest,
    Envelope,
    Wire,
    Binding,
    Clock,
    Terms,
    Overflow,
    Original,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// 未着の初期通知や対応する選択・原文を待っている。
    Pending(Need),
    /// この要求を採用しない。
    Rejected(Rejection),
    /// 起動・接続の検査列を閉じた。以後も最初の理由を保持する。
    Lost(Loss),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timing {
    Within,
    BelowNotBefore,
    TickExpired,
    DeadlineReached,
    EndNotFuture,
    EndBeyondBound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub end_ns: u64,
    /// h−1 ns が適用域内のときだけ存在する。
    pub last_upper: Option<u64>,
    pub timing: Timing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
    pub sample: Sample,
    pub deadlines: Deadlines,
    pub point: Timing,
    pub span: Option<Span>,
}

/// 一つの登録に束縛した検査結果。終了照合の入口としてそのまま渡せる。
#[derive(Debug)]
pub struct Assessment {
    id: Rc<()>,
    evidence: Evidence,
}

impl Assessment {
    pub fn evidence(&self) -> &Evidence {
        &self.evidence
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Completion {
    TimeWithin,
    Unproved(Timing),
}

#[derive(Debug)]
pub struct Finished {
    pub end: Evidence,
    pub timing: Completion,
}

/// 一つの起動、一つの接続、一つの選択を信頼する所有者が順次検査する。
pub struct Session {
    id: Rc<()>,
    last_ns: u64,
    forecast: Forecast,
    plan: Plan,
    stream: stream::Stream,
    lost: Option<Loss>,
    selected: Option<Selection>,
    original: Option<intent::Original>,
    other_ns: Option<u64>,
}

impl Session {
    fn active(&self) -> Result<(), Error> {
        if let Some(reason) = self.lost {
            return Err(Error::Lost(reason));
        }
        Ok(())
    }

    fn origin(&self, id: &Rc<()>) -> Result<(), Error> {
        if !Rc::ptr_eq(&self.id, id) {
            return Err(Error::Rejected(Rejection::Origin));
        }
        self.active()
    }

    fn fail(&mut self, reason: Loss) -> Error {
        Error::Lost(*self.lost.get_or_insert(reason))
    }

    /// 停止、証拠喪失、一時的な変更も判明した時点で通知する。
    pub fn invalidate(&mut self, host: &Monitor, reason: Loss) -> Result<(), Error> {
        self.origin(&host.0)?;
        self.lost = Some(reason);
        Ok(())
    }

    pub fn forecast(&self) -> Result<&Forecast, Error> {
        self.active()?;
        Ok(&self.forecast)
    }

    /// 監査のための参照。後の受信や失効で書き換えない。
    pub fn selection(&self) -> Option<&Selection> {
        self.selected.as_ref()
    }

    fn read_time(&self, at: Reading) -> Result<(InstantRange, u64), Loss> {
        let range = at.range(self.plan.expected.domain.precision)?;
        if range.low_ns < self.last_ns {
            return Err(Loss::Regression);
        }
        let upper = self.forecast.upper(range.high_ns).ok_or(Loss::Horizon)?;
        Ok((range, upper))
    }

    pub fn receive(&mut self, receiver: &Receiver, receipt: &Receipt) -> Result<(), Error> {
        self.origin(&receiver.0)?;
        if receipt.scope != self.plan.expected {
            return Err(self.fail(Loss::Scope));
        }
        let (when, upper) = self.read_time(receipt.at).map_err(|e| self.fail(e))?;
        self.last_ns = when.low_ns;
        self.stream
            .receive(receipt, when, upper)
            .map_err(|e| self.fail(e))
    }

    // 同一登録の監視者が確認した現在時刻を、受信と同じ列で記録する。
    // 原文未着や要求拒否でも、この境界の読取は失われない。
    fn inspect(
        &mut self,
        host: &Monitor,
        boundary: &Boundary,
    ) -> Result<(InstantRange, u64), Error> {
        self.origin(&host.0)?;
        self.plan
            .verify(&boundary.current)
            .map_err(|e| self.fail(e))?;
        let (at, upper) = self.read_time(boundary.at).map_err(|e| self.fail(e))?;
        self.stream.verify(boundary).map_err(|e| self.fail(e))?;
        self.last_ns = at.low_ns;
        Ok((at, upper))
    }

    fn verified_sample(
        &self,
        boundary: &Boundary,
        (at, upper): (InstantRange, u64),
    ) -> Result<Sample, Error> {
        self.stream
            .sample(boundary, at, upper)
            .map_err(Error::Pending)
    }

    /// 排他下の現在値を独立照合する。保留中も単調時計は進む。
    pub fn sample(&mut self, host: &Monitor, boundary: &Boundary) -> Result<Sample, Error> {
        let observed = self.inspect(host, boundary)?;
        self.verified_sample(boundary, observed)
    }

    pub fn select(
        &mut self,
        host: &Monitor,
        boundary: &Boundary,
        choice: &Choice,
    ) -> Result<(), Error> {
        let observed = self.inspect(host, boundary)?;
        if self.selected.is_some() {
            return Err(Error::Rejected(Rejection::AlreadySelected));
        }
        let sample = self.verified_sample(boundary, observed)?;
        choice
            .verify(&sample, boundary.at, self.forecast.step_ns())
            .map_err(Error::Rejected)?;
        self.selected = Some(Selection {
            sample,
            choice: choice.clone(),
        });
        Ok(())
    }

    /// 最初の保存原文を固定する。同じ原文の再読では起点を動かさない。
    pub fn bind(
        &mut self,
        host: &Monitor,
        contracts: &Contracts,
        saved: &[u8],
    ) -> Result<(), Error> {
        self.origin(&host.0)?;
        let selection = self
            .selected
            .as_ref()
            .ok_or(Error::Pending(Need::Selection))?;
        if let Some(original) = &self.original {
            return original.compare(saved);
        }
        let original = selection
            .original(contracts, saved, &self.forecast)
            .map_err(Error::Rejected)?;
        self.original = Some(original);
        Ok(())
    }

    /// 他の拘束期限の下端を同じ単調領域の ns で随時追加する。
    pub fn constrain(&mut self, host: &Monitor, end_ns: u64) -> Result<(), Error> {
        self.origin(&host.0)?;
        self.other_ns = Some(self.other_ns.map_or(end_ns, |old| old.min(end_ns)));
        Ok(())
    }

    fn terms(&self, request: Request<'_>) -> Result<Deadlines, Error> {
        self.origin(&request.issuer.0)?;
        if *request.scope != self.plan.expected {
            return Err(Error::Rejected(Rejection::Binding));
        }
        let original = self
            .original
            .as_ref()
            .ok_or(Error::Pending(Need::Original))?;
        original.compare(request.bytes)?;
        let mut terms = original.terms;
        if let Some(other) = self.other_ns {
            terms.other_ns = Some(other);
            terms.bound_ns = terms.bound_ns.min(other);
        }
        Ok(terms)
    }

    /// 現在の境界と、指定された場合は [t,h) 全体を個別に照合する。
    pub fn check(
        &mut self,
        host: &Monitor,
        current: &Boundary,
        request: Request<'_>,
        until_ns: Option<u64>,
    ) -> Result<Assessment, Error> {
        self.assess(host, current, request, until_ns, None)
    }

    fn assess(
        &mut self,
        host: &Monitor,
        current: &Boundary,
        request: Request<'_>,
        until_ns: Option<u64>,
        entry: Option<&Assessment>,
    ) -> Result<Assessment, Error> {
        let observed = self.inspect(host, current)?;
        if let Some(start) = entry {
            self.origin(&start.id)?;
        }
        let deadlines = self.terms(request)?;
        let sample = self.verified_sample(current, observed)?;
        let point = if sample.upper >= deadlines.expires {
            Timing::TickExpired
        } else if sample.at.high_ns >= deadlines.bound_ns {
            Timing::DeadlineReached
        } else if sample.periodic.game_time < deadlines.not_before {
            Timing::BelowNotBefore
        } else {
            // g+1 は受信上端で検査済み。単調読取なので g <= U(t+) も成立。
            Timing::Within
        };
        let span = until_ns.map(|end_ns| {
            let last_upper = end_ns
                .checked_sub(1)
                .and_then(|last| self.forecast.upper(last));
            let timing = if point != Timing::Within {
                point
            } else if end_ns <= sample.at.high_ns {
                Timing::EndNotFuture
            } else if end_ns > deadlines.bound_ns
                || last_upper.is_none_or(|u| u >= deadlines.expires)
            {
                Timing::EndBeyondBound
            } else {
                Timing::Within
            };
            Span {
                end_ns,
                last_upper,
                timing,
            }
        });
        Ok(Assessment {
            id: self.id.clone(),
            evidence: Evidence {
                sample,
                deadlines,
                point,
                span,
            },
        })
    }

    /// 閉区間の入口と終了を再照合する。成功時も時刻条件だけを示す。
    /// Err の場合も時刻内の実施は未証明。
    pub fn finish(
        &mut self,
        host: &Monitor,
        current: &Boundary,
        request: Request<'_>,
        start: &Assessment,
    ) -> Result<Finished, Error> {
        let end = self
            .assess(host, current, request, None, Some(start))?
            .evidence;
        let timing = match (start.evidence.point, end.point) {
            (Timing::Within, Timing::Within) => Completion::TimeWithin,
            (Timing::Within, reason) | (reason, _) => Completion::Unproved(reason),
        };
        Ok(Finished { end, timing })
    }
}

impl intent::Original {
    fn compare(&self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > MAX_ENVELOPE_BYTES {
            return Err(Error::Rejected(Rejection::Size));
        }
        if bytes != self.bytes {
            return Err(Error::Rejected(Rejection::Original));
        }
        Ok(())
    }
}
