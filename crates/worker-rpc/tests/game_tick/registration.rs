use super::*;

#[test]
fn profile_is_pinned_before_activation_and_rechecked_at_boundaries() {
    let changes: &[fn(&mut Profile)] = &[
        |p| p.revision.clear(),
        |p| p.source_tree.clear(),
        |p| p.lock.clear(),
        |p| p.executable.clear(),
        |p| p.input_config.clear(),
        |p| p.effective_config.clear(),
        |p| p.client_revision.clear(),
        |p| p.client_lock.clear(),
        |p| p.java_version.clear(),
        |p| p.protocol += 1,
        |p| p.rate_bits += 1,
        |p| p.step_ns -= 1,
        |p| p.frozen = true,
        |p| p.steps = 1,
        |p| p.sprint = true,
        |p| p.initial_count = 1,
        |p| p.initial_age = 1,
        |p| p.initial_world_ms = 1,
        |p| p.fresh_world = false,
    ];
    for change in changes {
        let mut expected = plan();
        change(&mut expected.profile);
        assert_eq!(Registration::prepare(expected).err(), Some(Loss::Profile));
        let mut observed = launch();
        change(&mut observed.profile);
        let (reg, host, _, _) = Registration::prepare(plan()).unwrap();
        assert_eq!(
            reg.activate(&host, &observed).err(),
            Some(Error::Lost(Loss::Profile))
        );
        let mut run = fresh();
        let mut b = run.current(0);
        b.current = observed;
        assert_eq!(
            run.session.sample(&run.host, &b),
            Err(Error::Lost(Loss::Profile))
        );
        assert_eq!(run.sample(1), Err(Error::Lost(Loss::Profile)));
    }
}

type ChangeProof = fn(&mut Controls) -> &mut Proof;

#[test]
fn independent_controls_cannot_share_evidence_or_lose_it_temporarily() {
    use Control::*;
    let checks: &[(Control, ChangeProof)] = &[
        (DedicatedTicker, |c| &mut c.ticker),
        (UniqueOverworld, |c| &mut c.overworld),
        (ConfigAndWorkingDirectory, |c| &mut c.configuration),
        (RateAndAgeWriters, |c| &mut c.writers),
        (ManagementAndPeers, |c| &mut c.management),
        (ConsoleAndCommands, |c| &mut c.commands),
        (PluginsAndReload, |c| &mut c.plugins),
        (PacksAndScheduledFunctions, |c| &mut c.packs),
        (GameTestsAndEmbeddedCalls, |c| &mut c.tests),
        (ClockAndBinary, |c| &mut c.timing),
    ];
    for &(kind, field) in checks {
        for (invalid, why) in [
            (Proof::Missing, Loss::Missing(kind)),
            (Proof::Unverified, Loss::Unverified(kind)),
            (Proof::Changed, Loss::Changed(kind)),
            (Proof::Closed(String::new()), Loss::Unverified(kind)),
        ] {
            let mut p = plan();
            *field(&mut p.controls) = invalid.clone();
            assert_eq!(Registration::prepare(p).err(), Some(why));
            let mut l = launch();
            *field(&mut l.controls) = invalid;
            let (reg, host, _, _) = Registration::prepare(plan()).unwrap();
            assert_eq!(reg.activate(&host, &l).err(), Some(Error::Lost(why)));
        }
        let mut run = selected(payload());
        let mut b = run.current(P);
        *field(&mut b.current.controls) = Proof::Closed("replacement".into());
        let lost = Error::Lost(Loss::Changed(kind));
        assert_eq!(run.session.sample(&run.host, &b), Err(lost));
        assert_eq!(run.check(P, None).unwrap_err(), lost);
    }
    let mut p = plan();
    p.controls.plugins = p.controls.ticker.clone();
    assert_eq!(
        Registration::prepare(p).err(),
        Some(Loss::Unverified(PluginsAndReload))
    );
}

#[test]
fn invalid_scope_cannot_be_registered_even_with_matching_names() {
    let changes: &[fn(&mut Scope)] = &[
        |s| s.domain.clock = ClockSource::Other,
        |s| s.domain.host.clear(),
        |s| s.process_start = 0,
        |s| s.pid = 0,
        |s| s.coordinator = s.own.clone(),
        |s| s.own.id = "bad source".into(),
        |s| s.world.world_epoch = None,
        |s| s.fence.goal_epoch = None,
        |s| s.fence.embodiment_epoch = None,
        |s| s.fence.writer_epoch = None,
        |s| s.world.world_epoch = Some(MAX + 1),
        |s| s.fence.writer_epoch = Some(MAX + 1),
    ];
    for change in changes {
        let mut p = plan();
        change(&mut p.expected);
        assert_eq!(Registration::prepare(p).err(), Some(Loss::Scope));
    }
}

#[test]
fn every_generation_and_clock_domain_binds_launch_receipt_cut_and_request() {
    let changes: &[fn(&mut Scope)] = &[
        |s| s.domain.host.push('x'),
        |s| s.domain.os_boot.push('x'),
        |s| s.domain.time_namespace.push('x'),
        |s| s.domain.clock = ClockSource::Other,
        |s| s.domain.precision = Precision::FloorMillisecond,
        |s| s.pid += 1,
        |s| s.process_start += 1,
        |s| s.world.world_id.push('x'),
        |s| s.world.world_epoch = Some(42),
        |s| s.world.world_boot_id.push('x'),
        |s| s.agent.agent_id.push('x'),
        |s| s.agent.branch_id.push('x'),
        |s| s.run.push('x'),
        |s| s.fence.writer_epoch = Some(42),
        |s| s.fence.embodiment_epoch = Some(42),
        |s| s.fence.goal_epoch = Some(42),
        |s| s.body.push('x'),
        |s| s.gateway_boot.push('x'),
        |s| s.receiver.push('x'),
        |s| s.connection.push('x'),
        |s| s.login.push('x'),
        |s| s.entity += 1,
        |s| s.ecs_generation += 1,
        |s| s.own.id.push('x'),
        |s| s.own.boot.push('x'),
        |s| s.coordinator.id.push('x'),
        |s| s.coordinator.boot.push('x'),
    ];
    for change in changes {
        let mut l = launch();
        change(&mut l.actual);
        let (reg, host, _, _) = Registration::prepare(plan()).unwrap();
        assert_eq!(
            reg.activate(&host, &l).err(),
            Some(Error::Lost(Loss::Scope))
        );
        let mut run = fresh();
        let mut row = run.row(0, login());
        change(&mut row.scope);
        assert_eq!(
            run.session.receive(&run.receiver, &row),
            Err(Error::Lost(Loss::Scope))
        );
        assert_eq!(run.push(1, login()), Err(Error::Lost(Loss::Scope)));

        // 提示された scope が違っても、本人の監視者が読んだ現在時刻は残る。
        let mut run = selected(payload());
        let before = run.check(P, None).unwrap();
        for at in [P, END] {
            let rejected = run.session.check(
                &run.host,
                &run.current(at),
                Request {
                    issuer: &run.issuer,
                    scope: &l.actual,
                    bytes: &run.saved,
                },
                None,
            );
            assert_eq!(rejected.unwrap_err(), Error::Rejected(Rejection::Binding));
            if at == P {
                assert_eq!(run.check(P, None).unwrap().evidence(), before.evidence());
            }
        }
        assert_eq!(
            run.check(P, None).unwrap_err(),
            Error::Lost(Loss::Regression)
        );
        assert_eq!(
            run.check(END + 1, None).unwrap_err(),
            Error::Lost(Loss::Regression)
        );

        let mut run = selected(payload());
        let mut b = run.current(P);
        change(&mut b.current.actual);
        assert_eq!(
            run.session.sample(&run.host, &b),
            Err(Error::Lost(Loss::Scope))
        );
        assert_eq!(run.check(P, None).unwrap_err(), Error::Lost(Loss::Scope));
    }
}

#[test]
fn local_handles_and_entry_proofs_cannot_cross_identical_registrations() {
    let mut one = selected(payload());
    let two = selected(payload());
    let why = Error::Rejected(Rejection::Origin);
    assert_eq!(one.session.invalidate(&two.host, Loss::Died), Err(why));
    assert_eq!(one.session.constrain(&two.host, 0), Err(why));
    assert_eq!(one.session.sample(&two.host, &one.current(END)), Err(why));
    assert_eq!(
        one.session
            .receive(&two.receiver, &one.row(END, Packet::Other)),
        Err(why)
    );
    // ここまで別登録からの入力だけなので、本人の P は有効。
    let valid = one.check(P, None).unwrap();
    assert_eq!(
        one.finish(P, &valid).unwrap().timing,
        Completion::TimeWithin
    );
    let (reg, _, _, _) = Registration::prepare(plan()).unwrap();
    assert_eq!(reg.activate(&one.host, &launch()).err(), Some(why));
}

#[test]
fn stop_and_loss_are_terminal_even_if_all_later_values_match() {
    for reason in [
        Loss::Disconnected,
        Loss::Died,
        Loss::Reconnected,
        Loss::Replaced,
        Loss::Stopped,
        Loss::EvidenceLost,
        Loss::Clock,
        Loss::Changed(Control::RateAndAgeWriters),
    ] {
        let mut run = selected(payload());
        let first = run.check(P, None).unwrap();
        run.session.invalidate(&run.host, reason).unwrap();
        let lost = Error::Lost(reason);
        assert_eq!(run.session.forecast().err(), Some(lost));
        assert_eq!(run.finish(P, &first).unwrap_err(), lost);
        assert_eq!(
            run.session.bind(&run.host, contracts(), &run.saved),
            Err(lost)
        );
        assert_eq!(run.push(P, Packet::Other), Err(lost));
        assert_eq!(run.session.invalidate(&run.host, Loss::Stopped), Err(lost));
        assert_eq!(run.check(P, None).unwrap_err(), lost);
        assert_eq!(
            &run.session.selection().unwrap().sample,
            &first.evidence().sample
        );
    }
}

#[test]
fn bad_requests_do_not_mask_loss_reported_by_the_trusted_host() {
    let other = selected(payload());
    let mut run = selected(payload());
    let mut changed = run.current(P);
    changed.current.profile.frozen = true;
    // 同一名の別登録から報告された変更は本人の履歴に影響しない。
    assert_eq!(
        run.session.sample(&other.host, &changed),
        Err(Error::Rejected(Rejection::Origin))
    );
    assert_eq!(run.check(P, None).unwrap().evidence().point, Timing::Within);
    let request = Request {
        issuer: &run.issuer,
        scope: &scope(),
        bytes: b"bad",
    };
    let rejected = run.session.check(&run.host, &changed, request, None);
    assert_eq!(rejected.unwrap_err(), Error::Lost(Loss::Profile));
    assert_eq!(run.check(P, None).unwrap_err(), Error::Lost(Loss::Profile));
}

#[test]
fn wrong_issuer_is_rejected_but_the_local_monitor_still_reports_time() {
    let mut one = selected(payload());
    let two = selected(payload());
    let initial = one.check(P, None).unwrap();
    for at in [P, END] {
        let rejected = one.session.check(
            &one.host,
            &one.current(at),
            Request {
                issuer: &two.issuer,
                scope: &scope(),
                bytes: &one.saved,
            },
            None,
        );
        assert_eq!(rejected.unwrap_err(), Error::Rejected(Rejection::Origin));
        if at == P {
            assert_eq!(one.check(P, None).unwrap().evidence(), initial.evidence());
        }
    }
    assert_eq!(
        one.check(P, None).unwrap_err(),
        Error::Lost(Loss::Regression)
    );
    assert_eq!(
        one.check(END + 1, None).unwrap_err(),
        Error::Lost(Loss::Regression)
    );
}

#[test]
fn wrong_entry_cannot_reverse_the_monitors_clock() {
    let mut one = selected(payload());
    let mut two = selected(payload());
    let here = one.check(P, None).unwrap();
    let foreign = two.check(P, None).unwrap();
    let why = Error::Rejected(Rejection::Origin);
    assert_eq!(one.finish(P, &foreign).unwrap_err(), why);
    let valid = one.finish(P, &here).unwrap();
    assert_eq!(valid.timing, Completion::TimeWithin);
    assert_eq!(&valid.end, here.evidence());
    assert_eq!(one.finish(END, &foreign).unwrap_err(), why);
    assert_eq!(
        one.finish(P, &here).unwrap_err(),
        Error::Lost(Loss::Regression)
    );
    assert_eq!(
        one.finish(END + 1, &here).unwrap_err(),
        Error::Lost(Loss::Regression)
    );
}
