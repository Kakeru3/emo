//! Recalculate complete receipts for labelled clock consistency controls.
use super::*;
use std::collections::BTreeMap;

#[test]
#[ignore = "requires a physically recorded R4 archive"]
fn host_clock_controls() -> Result<()> {
    let src = PathBuf::from(std::env::var("EMO_G01_ARCHIVE")?);
    let dir = PathBuf::from(std::env::var("EMO_G01_CLOCK_CONTROLS")?);
    fs::create_dir(&dir)?;
    let mut index = File::create(dir.join("results.tsv"))?;
    for label in [
        "equal-handover",
        "translated-host",
        "walk-finish-after-rejoin",
        "rejoin-login-from-prior",
        "setup-after-walk",
        "setup-session-reused",
        "changed-repeated-receipt",
        "duplicate-setup-ordinal",
        "missing-setup-teleport",
        "setup-receipt-before-launch",
        "setup-sync-before-login",
        "setup-receipt-after-terrain",
        "terrain-after-grounded",
        "setup-observation-after-finish",
        "foreign-clock",
        "foreign-controller",
        "overlap-lifetimes",
        "stale-oracle",
        "late-oracle",
        "reversed-oracle",
        "reversed-capture",
        "terminal-before-read",
        "session-record-reused",
    ] {
        let dst = dir.join(label);
        fs::create_dir(&dst)?;
        let mut manifest = loaded(&src, "receipt.json")?;
        let mut streams = BTreeMap::new();
        for name in manifest.as_object().unwrap().keys() {
            fs::copy(src.join(name), dst.join(name))?;
            if name.ends_with(".jsonl") {
                streams.insert(name.clone(), rows(&dst, name)?);
            }
        }
        let setup = &streams["setup.jsonl"];
        let first_setup_session = setup[1]["source_session"].clone();
        let terrain_stamp = count(&setup[0]["stamp_ms"])?;
        let grounded_stamp = count(&setup[1]["stamp_ms"])?;
        let walk_end = count(&streams["walk.jsonl"][45]["stamp_ms"])?;
        let rejoin_login =
            count(&streams["rejoin.jsonl"][0]["motion_packets"]["login"][0]["received_ms"])?;
        let field_times = [
            "stamp_ms",
            "received_ms",
            "launched_ms",
            "finished_ms",
            "request_ms",
            "observed_ms",
        ];
        fn shift(v: &mut Value, keys: &[&str]) -> Result<()> {
            match v {
                Value::Object(m) => {
                    for (k, v) in m {
                        if keys.contains(&k.as_str()) {
                            *v = json!(count(v)? + 90_000_000_000u64);
                        } else {
                            shift(v, keys)?;
                        }
                    }
                }
                Value::Array(rows) => {
                    for row in rows {
                        shift(row, keys)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }
        match label {
            "translated-host" => {
                for stream in streams.values_mut() {
                    for row in stream {
                        shift(row, &field_times)?;
                    }
                }
            }
            "equal-handover" => {
                let w = streams.get_mut(CLOCK_FILE).unwrap();
                w[1]["finished_ms"] = json!(walk_end);
                w[2]["launched_ms"] = json!(walk_end);
                for row in streams.get_mut("rejoin.jsonl").unwrap() {
                    row["motion_packets"]["login"][0]["received_ms"] = json!(walk_end);
                    row["motion_packets"]["updates"][0]["received_ms"] = json!(walk_end);
                }
            }
            "walk-finish-after-rejoin" => {
                streams.get_mut("walk.jsonl").unwrap()[45]["stamp_ms"] = json!(rejoin_login + 1)
            }
            "rejoin-login-from-prior" => {
                for row in streams.get_mut("rejoin.jsonl").unwrap() {
                    row["motion_packets"]["login"][0]["received_ms"] = json!(grounded_stamp);
                    row["motion_packets"]["updates"][0]["received_ms"] = json!(grounded_stamp);
                }
            }
            "setup-after-walk" => {
                streams.get_mut("setup.jsonl").unwrap()[2]["stamp_ms"] = json!(walk_end)
            }
            "setup-session-reused" => {
                for row in streams.get_mut("rejoin.jsonl").unwrap() {
                    row["source_session"] = first_setup_session.clone();
                }
                streams.get_mut(CLOCK_FILE).unwrap()[2]["source_session"] = first_setup_session;
            }
            "changed-repeated-receipt" => {
                let tail =
                    &mut streams.get_mut("setup.jsonl").unwrap()[2]["motion_packets"]["updates"][0];
                tail["received_ms"] = json!(count(&tail["received_ms"])? + 1);
            }
            "duplicate-setup-ordinal" => {
                for row in &mut streams.get_mut("setup.jsonl").unwrap()[1..] {
                    row["motion_packets"]["updates"][0]["seq"] =
                        row["motion_packets"]["login"][0]["seq"].clone();
                }
            }
            "setup-receipt-before-launch" | "setup-sync-before-login" => {
                let before = count(&streams[CLOCK_FILE][0]["launched_ms"])? - 1;
                for row in &mut streams.get_mut("setup.jsonl").unwrap()[1..] {
                    let sync_seq = count(&row["motion_packets"]["updates"][0]["seq"])?;
                    let login = if label == "setup-sync-before-login" {
                        sync_seq + 1
                    } else {
                        2
                    };
                    row["motion_packets"]["login"][0]["seq"] = json!(login);
                    if row["phase"] == "setup_grounded" {
                        row["login"] = json!(login);
                    }
                    if label == "setup-receipt-before-launch" {
                        row["motion_packets"]["updates"].as_array_mut().unwrap().insert(0,
                            json!({"kind":"unclassified_game_packet","packet_type":"unspecified","seq":1,"received_ms":before,"local_entity":null}));
                    }
                }
            }
            "missing-setup-teleport" => {
                let setup = streams.get_mut("setup.jsonl").unwrap();
                let seq = setup[1]["absolute_teleport"][0].clone();
                for row in &mut setup[1..] {
                    row["motion_packets"]["updates"]
                        .as_array_mut()
                        .unwrap()
                        .retain(|v| v["seq"] != seq);
                }
            }
            "setup-receipt-after-terrain" => {
                for row in &mut streams.get_mut("setup.jsonl").unwrap()[1..] {
                    row["motion_packets"]["updates"][0]["received_ms"] = json!(terrain_stamp + 1);
                }
            }
            "terrain-after-grounded" => {
                streams.get_mut("setup.jsonl").unwrap()[0]["stamp_ms"] = json!(grounded_stamp + 1)
            }
            "setup-observation-after-finish" => {
                streams.get_mut(CLOCK_FILE).unwrap()[0]["finished_ms"] = json!(terrain_stamp)
            }
            "foreign-clock" => {
                streams.get_mut("rejoin.jsonl").unwrap()[0]["clock_domain"] = json!("0".repeat(64))
            }
            "foreign-controller" => {
                let mut id = loaded(&dst, "identity.json")?;
                id["clock_domain"] = json!("1".repeat(64));
                save(&dst, "identity.json", &id)?;
                manifest["identity.json"] = json!(digest(&dst.join("identity.json"))?);
            }
            "overlap-lifetimes" => {
                let times = streams.get_mut(CLOCK_FILE).unwrap();
                times[2]["launched_ms"] = json!(count(&times[1]["finished_ms"])? - 1);
            }
            "stale-oracle" => {
                streams.get_mut("oracle.jsonl").unwrap()[35]["request_ms"] = json!(terrain_stamp)
            }
            "late-oracle" => {
                streams.get_mut("oracle.jsonl").unwrap()[34]["observed_ms"] = json!(rejoin_login)
            }
            "reversed-oracle" => {
                let q = &mut streams.get_mut("setup-oracle.jsonl").unwrap()[0];
                q["observed_ms"] = json!(count(&q["request_ms"])? - 1);
            }
            "reversed-capture" => {
                let w = streams.get_mut("walk.jsonl").unwrap();
                w[12]["stamp_ms"] = json!(count(&w[11]["stamp_ms"])? - 1);
            }
            "terminal-before-read" => {
                let r = streams.get_mut("rejoin.jsonl").unwrap();
                r[1]["stamp_ms"] = json!(count(&r[0]["stamp_ms"])? - 1);
            }
            "session-record-reused" => {
                let r = streams.get_mut(CLOCK_FILE).unwrap();
                r[2] = r[1].clone();
            }
            _ => unreachable!(),
        }
        for (name, rows) in streams {
            let mut out = File::create(dst.join(&name))?;
            for row in &rows {
                record(&mut out, row)?;
            }
            drop(out);
            manifest[&name] = json!(digest(&dst.join(&name))?);
        }
        save(&dst, "receipt.json", &manifest)?;
        let hash = digest(&dst.join("receipt.json"))?;
        let result = read(&dst, &hash);
        let valid = matches!(label, "equal-handover" | "translated-host");
        if valid {
            ensure!(
                result?["g01_qualified"] == true,
                "valid clock case {label} rejected"
            );
        } else {
            println!("{label} {}", result.expect_err(label));
        }
        writeln!(index, "{label}\t{hash}\t{}", if valid { 0 } else { 1 })?;
    }
    Ok(())
}
