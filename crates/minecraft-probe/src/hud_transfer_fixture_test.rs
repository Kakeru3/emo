//! Two deliberate fixture-assignment mismatches, outside the registered cohort.
use super::*;

#[test]
#[ignore = "requires a fresh private Pumpkin world, PostgreSQL database and built player"]
fn real_mismatched_arms_keep_the_observed_origin_and_emit_no_operation() -> Result<()> {
    let env_path = |name| -> Result<PathBuf> {
        Ok(PathBuf::from(
            std::env::var_os(name).ok_or_else(|| eyre!("missing {name}"))?,
        ))
    };
    let root = env_path("EMO_HUD_TEST_ROOT")?;
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    let root = fs::canonicalize(root)?;
    fs::create_dir(root.join("player"))?;
    fs::create_dir(root.join("server"))?;
    let port: NonZeroU16 = std::env::var("EMO_HUD_TEST_PORT")?.parse()?;
    fs::write(
        root.join("server/pumpkin.toml"),
        format!(
            "spawn_protection = 0\n{}",
            CONFIG.replace("127.0.0.1:25579", &format!("127.0.0.1:{port}"))
        ),
    )?;
    let mut server =
        resource_trial::launch(&env_path("EMO_HUD_TEST_PUMPKIN")?, &root, "server.log")?;
    wait_log(
        &root.join("server.log"),
        "Server is now running",
        &mut server,
    )?;
    let fixture = Fixture {
        incarnation: Some(runner_path(&root)?),
        player_binary: env_path("EMO_HUD_TEST_PLAYER")?,
        root: root.clone(),
        port,
    };
    let name = format!(
        "hudmeal-transfer-arm-check-{}",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
    );
    let mut db = Store::connect(&std::env::var("EMO_DATABASE_URL")?)?;
    db.init()?;
    let model = Model::new(
        &env_path("EMO_HUD_TEST_WORKER")?,
        &env_path("EMO_HUD_TEST_CHECKPOINT")?,
        &env_path("EMO_HUD_TEST_FIT")?,
    )?;
    let branches = CASES.map(|case| format!("{name}-{case}"));
    let study_writer = db.acquire(scope(&name)?)?;
    publish(
        &mut db,
        study_writer,
        &registration(&model, &name, &branches)?,
        &[],
        None,
    )?;
    let pending = inspect(&model, &name)?;
    let assigned = |report: &Value| {
        report["withheld_endpoint_control"]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["case"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    ensure!(
        assigned(&pending) == CASES
            && pending["cohorts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["measurement"]["reason"] == "slot_pending"
                    && r["measurement"]["target"].is_null()),
        "empty slots lost assigned membership"
    );
    let mut console = Console {
        audit: File::create(root.join("setup-commands"))?,
    };
    let mut evidence = vec![];
    for arm in [Arm::HungryOne, Arm::Full] {
        let branch = format!("{name}-{}", arm.name());
        let w = db.acquire(scope(&branch)?)?;
        let setup_name = format!("setup-{}", arm.name());
        let mut setup = fixture.player(w, "fixture-hold", &setup_name)?;
        wait_log(
            &root.join(format!("{setup_name}.log")),
            "gateway spawned",
            &mut setup,
        )?;
        let stdin = server
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| eyre!("no private setup console"))?;
        if arm == Arm::HungryOne {
            console.send(
                stdin,
                "execute in minecraft:overworld run forceload add 0 0",
            )?;
            console.send(stdin, "tp HudResident 8.5 205 5.5")?;
            sleep(Duration::from_secs(4));
            for cmd in [
                "execute at HudResident run fill 1 199 1 15 199 15 stone",
                "tp HudResident 8.5 200 5.5",
                "give HudResident apple 1",
                "difficulty normal",
            ] {
                console.send(stdin, cmd)?;
            }
        } else {
            console.send(stdin, "effect give HudResident minecraft:hunger 3 255 true")?;
        }
        setup.finish(26)?;
        let attempt = fixture.attempt_with(&mut db, w, arm.name(), |_| {
            panic!("unsuitable origin admitted to worker")
        });
        let expected = if arm == Arm::Full {
            "full_origin_not_full"
        } else {
            "hungry_origin_not_hungry"
        };
        ensure!(
            attempt.unwrap_err().to_string().contains(expected),
            "different failure"
        );
        let observed = history(&model, &mut db, &branch, arm.name(), false)?;
        ensure!(
            observed["reason"] == expected
                && observed["observational_pairs"] == 0
                && observed["delivery"] == "NO_OPERATION"
                && observed["target"].is_null(),
            "failed qualification turned into success"
        );
        verify_no_operation(&mut db, w)?;
        let raw = fs::read_to_string(root.join(format!("{}.jsonl", arm.name())))?;
        let rows = raw
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        ensure!(
            rows.iter().any(|v| v["pre"] == observed["origin"])
                && !rows
                    .iter()
                    .any(|v| v.get("intent").is_some() || v.get("physical").is_some()),
            "unexpected physical authorization"
        );
        evidence.push(observed);
    }
    let mut slots = vec![];
    for (index, case) in CASES[..2].iter().enumerate() {
        let row = evidence.iter().find(|r| r["case"] == *case).unwrap();
        let item =
            json!({"case":case,"scope":branches[index],"recorded":false,"failure":row["reason"]});
        let id = format!("slot.{index}");
        save(&mut db, study_writer, &id, &item, &name, index as i64 + 1)?;
        slots.push(item);
        publish(
            &mut db,
            study_writer,
            &json!({"format":"hud-transfer.cohort.v1","revision":index+2,"study":name,"slots":slots}),
            &[&id],
            None,
        )?;
    }
    let report = inspect(&model, &name)?;
    ensure!(
        report["scheduled"] == 3
            && report["observational_pairs"] == 0
            && report["methods"]["bounded"]["mae"].is_null()
            && assigned(&report) == CASES,
        "rejected or pending slot got a target"
    );
    ensure!(
        report["cohorts"][0]["measurement"]["reason"] == "full_origin_not_full"
            && report["cohorts"][1]["measurement"]["reason"] == "hungry_origin_not_hungry"
            && report["cohorts"][2]["measurement"]["reason"] == "slot_pending",
        "wrong final arm dispositions"
    );
    fs::write(
        root.join("rejected-and-pending.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    server.stop()?;
    fs::write(
        root.join("checked-origins.json"),
        serde_json::to_vec_pretty(&evidence)?,
    )?;
    Ok(())
}
