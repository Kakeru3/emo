use super::*;

fn session(start: u64, horizon: u64) -> Session {
    let mut p = plan();
    p.before_spawn = Reading::Ns(start);
    p.guarantee_ns = horizon;
    let (reg, host, _, _) = Registration::prepare(p).unwrap();
    reg.activate(&host, &launch()).unwrap()
}

#[test]
fn every_transition_and_translated_tail_are_half_open() {
    for start in [0, 27_123, L, u64::MAX - MAX_DURATION] {
        let session = session(start, u64::MAX);
        let f = session.forecast().unwrap();
        let h = start + MAX_DURATION;
        assert_eq!(
            (f.start_ns(), f.step_ns(), f.horizon_ns()),
            (start, 50_000_000, h)
        );
        if start != 0 {
            assert_eq!(f.upper(start - 1), None);
        }
        let mut rows = f.segments();
        let mut left = start;
        for upper in 1..=4800 {
            let end = left + 50_000_000;
            assert_eq!(
                rows.next(),
                Some(Segment {
                    start_ns: left,
                    end_ns: end,
                    upper
                })
            );
            assert_eq!(f.upper(left), Some(upper));
            assert_eq!(f.upper(left + 1), Some(upper));
            assert_eq!(f.upper(end - 1), Some(upper));
            left = end;
        }
        assert_eq!(rows.next(), None);
        assert_eq!(left, h);
        assert_eq!(f.upper(h), None);
        if h < u64::MAX {
            assert_eq!(f.upper(h + 1), None);
        }
    }
}

#[test]
fn short_guarantees_include_only_a_positive_tail() {
    for duration in [
        1,
        49_999_999,
        50_000_000,
        50_000_001,
        80_000_000,
        100_000_000,
    ] {
        let h = L + duration;
        let session = session(L, h);
        let f = session.forecast().unwrap();
        let mut expected = vec![Segment {
            start_ns: L,
            end_ns: (L + 50 * MS).min(h),
            upper: 1,
        }];
        if duration > 50 * MS {
            expected.push(Segment {
                start_ns: L + 50 * MS,
                end_ns: h,
                upper: 2,
            });
        }
        assert_eq!(f.segments().collect::<Vec<_>>(), expected);
        assert_eq!(f.upper(h - 1), Some(expected.last().unwrap().upper));
        assert_eq!(f.upper(h), None);
        assert_eq!(f.upper(h + 1), None);
    }
}

#[test]
fn conversion_and_forecast_overflow_are_not_clamped() {
    for (reading, precision, reason) in [
        (
            Reading::Ns(u64::MAX - MAX_DURATION + 1),
            Precision::Nanosecond,
            Loss::Overflow,
        ),
        (
            Reading::FloorMs(u64::MAX / MS),
            Precision::FloorMillisecond,
            Loss::Overflow,
        ),
        (
            Reading::FloorMs(u64::MAX / MS + 1),
            Precision::FloorMillisecond,
            Loss::Overflow,
        ),
        (Reading::Failed, Precision::Nanosecond, Loss::Clock),
        (Reading::Ns(L), Precision::FloorMillisecond, Loss::Unit),
        (Reading::FloorMs(0), Precision::Nanosecond, Loss::Unit),
    ] {
        let mut p = plan();
        p.guarantee_ns = u64::MAX;
        p.before_spawn = reading;
        p.expected.domain.precision = precision;
        assert_eq!(Registration::prepare(p).err(), Some(reason));
    }
    let m = u64::MAX / MS - 1;
    assert_eq!(
        Reading::FloorMs(m).range(Precision::FloorMillisecond),
        Ok(InstantRange {
            low_ns: m * MS,
            high_ns: (m + 1) * MS - 1
        })
    );
    for h in [L - 1, L] {
        assert_eq!(
            Registration::prepare(Plan {
                guarantee_ns: h,
                ..plan()
            })
            .err(),
            Some(Loss::Horizon)
        );
    }
}

// 独立した予定更新モデル。予定と警告だけで一度に一反復を処理する。
// 上界表や実時間は予定の計算にも進行の判定にも使わない。
struct Ticker {
    due: i64,
    warning: i64,
    age: u64,
    stopped: bool,
    sent: Option<u64>,
}

const D: i64 = 50_000_000;

impl Ticker {
    fn new() -> Self {
        Self {
            due: 0,
            warning: i64::MIN / 2,
            age: 0,
            stopped: false,
            sent: None,
        }
    }

    fn wake(&mut self, now: i64, step: i64) -> Option<i64> {
        if self.stopped || now < self.due {
            return None;
        }
        let delay = now - self.due;
        let mut skipped = 0;
        if step == 0 {
            self.due = now;
            self.warning = now;
        } else if delay > 1_000_000_000 + 20 * step
            && self.due - self.warning >= 10_000_000_000 + 100 * step
        {
            skipped = delay / step;
            self.due += skipped * step;
            self.warning = self.due;
        }
        self.due += step;
        if (self.age + 1).is_multiple_of(20) {
            self.sent = Some(self.age);
        }
        self.age += 1;
        Some(skipped)
    }

    fn normal(&mut self, f: &Forecast, now: i64) -> Option<i64> {
        let result = self.wake(now, D);
        assert!(self.age <= f.upper(L + u64::try_from(now).unwrap()).unwrap());
        result
    }
}

#[test]
fn first_iteration_early_wakeup_catch_up_and_stop() {
    let session = session(L, L + MAX_DURATION);
    let f = session.forecast().unwrap();
    let mut clock = Ticker::new();
    assert_eq!(clock.normal(f, 0), Some(0));
    assert_eq!(clock.age, 1);
    assert_eq!(clock.normal(f, D - 1), None);
    for _ in 2..=20 {
        assert_eq!(clock.normal(f, 39 * D), Some(0));
    }
    let delayed_g = clock.sent.unwrap();
    assert_eq!(delayed_g, 19);
    for _ in 21..=40 {
        assert_eq!(clock.normal(f, 39 * D), Some(0));
    }
    assert_eq!((clock.age, clock.due, clock.sent), (40, 40 * D, Some(39)));
    // 最初の g=19 の配送が #40 まで遅れる。送信後に 20 を足しても不足。
    assert!(clock.age > delayed_g + 20);
    let mut delayed = fresh();
    delayed.ready(0);
    delayed.push(0, individual(0)).unwrap();
    delayed.push(1_950 * MS, period(delayed_g)).unwrap();
    let sample = delayed.sample(1_950 * MS).unwrap();
    assert_eq!((sample.periodic.game_time, sample.upper), (19, 40));
    clock.stopped = true;
    assert_eq!(clock.normal(f, 5_000_000_000), None);
    assert_eq!(clock.age, 40);
    assert_eq!(
        delayed.sample(5_000 * MS).unwrap().periodic,
        sample.periodic
    );
}

#[test]
fn overload_threshold_skip_and_warning_on_schedule_time() {
    let session = session(L, L + MAX_DURATION);
    let f = session.forecast().unwrap();
    let mut exact = Ticker::new();
    exact.normal(f, 0).unwrap();
    assert_eq!(exact.normal(f, 2_050_000_000), Some(0));
    assert_eq!(exact.due, 100_000_000);
    let mut late = Ticker::new();
    late.normal(f, 0).unwrap();
    assert_eq!(late.normal(f, 2_050_000_001), Some(40));
    assert_eq!(
        (late.age, late.due, late.warning),
        (2, 2_100_000_000, 2_050_000_000)
    );
    assert_eq!(f.upper(L + 2_050_000_001), Some(42));
    assert_eq!(late.normal(f, 4_100_000_001), Some(0));
    while late.due < 17_000_000_000 {
        assert_eq!(late.normal(f, 19_100_000_000), Some(0));
    }
    assert_eq!(late.due - late.warning, 14_950_000_000);
    assert_eq!(late.normal(f, 19_100_000_000), Some(0));
    assert_eq!(late.due - late.warning, 15_000_000_000);
    assert_eq!(late.normal(f, 19_100_000_000), Some(41));
    assert_eq!(late.due, 19_150_000_000);
}

#[test]
fn sprint_or_change_to_forty_hz_breaks_the_bound_and_is_excluded() {
    let s = session(L, L + MAX_DURATION);
    let f = s.forecast().unwrap();
    for step in [0, D / 2] {
        let mut wrong = Ticker::new();
        wrong.normal(f, 0).unwrap();
        wrong.wake(D, step).unwrap();
        wrong.wake(D + step, step).unwrap();
        let at = if step == 0 { 50 * MS } else { 75 * MS };
        assert_eq!((wrong.age, f.upper(L + at)), (3, Some(2)));
        let mut run = fresh();
        let mut changed = run.current(at);
        if step == 0 {
            changed.current.profile.sprint = true;
        } else {
            changed.current.profile.rate_bits = 40_f32.to_bits();
            changed.current.profile.step_ns = 25 * MS;
        }
        assert_eq!(
            run.session.sample(&run.host, &changed),
            Err(Error::Lost(Loss::Profile))
        );
        assert_eq!(run.sample(100 * MS), Err(Error::Lost(Loss::Profile)));
    }
}
