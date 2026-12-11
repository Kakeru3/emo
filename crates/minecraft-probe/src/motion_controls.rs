//! Full receipt-reader controls, constructed only in a separate directory from recorded evidence.
use super::*;
#[test]
#[ignore = "requires a newly recorded physical G01 v3 archive and an empty result directory"]
fn rejects_interval_and_pre_sample_corrections_with_intact_source_digests() -> Result<()> {
    let source = PathBuf::from(std::env::var("EMO_G01_ARCHIVE")?);
    let output = PathBuf::from(std::env::var("EMO_G01_CONTROL_DIR")?);
    fs::DirBuilder::new().mode(0o700).create(&output)?;
    let original = digest(&source.join("receipt.json"))?;
    ensure!(
        read(&source, &original)?["g01_qualified"] == true,
        "use a qualified v3 source"
    );
    let mut cases = [
        ("absolute-walk", "walk.jsonl"),
        ("mixed-walk", "walk.jsonl"),
        ("initial-then-corrected-rejoin", "rejoin.jsonl"),
        ("missing-baseline", "walk.jsonl"),
        ("tail-gap", "walk.jsonl"),
    ]
    .into_iter()
    .map(|(label, file)| (label.to_string(), file))
    .collect::<Vec<_>>();
    for (session, file) in [("walk", "walk.jsonl"), ("rejoin", "rejoin.jsonl")] {
        for flag in [
            "x",
            "y",
            "z",
            "yaw",
            "pitch",
            "delta_x",
            "delta_y",
            "delta_z",
            "rotate_delta",
        ] {
            cases.push((format!("{session}-flag-{flag}"), file));
        }
        cases.push((format!("{session}-initial-velocity"), file));
        cases.push((format!("{session}-unknown-recipient"), file));
        cases.push((format!("{session}-missing-watermark"), file));
        cases.push((format!("{session}-wrong-watermark"), file));
        cases.push((format!("{session}-decoder-error"), file));
        cases.push((format!("{session}-disconnect"), file));
    }
    cases.push(("own-rotation-only".into(), "walk.jsonl"));
    cases.push(("own-velocity-only".into(), "walk.jsonl"));
    cases.push(("unclassified".into(), "walk.jsonl"));
    for (label, file) in cases {
        let dst = output.join(&label);
        fs::create_dir(&dst)?;
        let mut manifest = loaded(&source, "receipt.json")?;
        for name in manifest.as_object().unwrap().keys() {
            fs::copy(source.join(name), dst.join(name))?;
        }
        let mut records = rows(&dst, file)?;
        if let Some((_, flag)) = label.split_once("-flag-") {
            for row in &mut records {
                let initial = &mut row["motion_packets"]["updates"][0];
                initial["relative"][flag] = json!(true);
                if flag == "delta_z" {
                    initial["delta"][2] = json!(0.1);
                }
            }
        } else if label.ends_with("-initial-velocity") || label.ends_with("-unknown-recipient") {
            for row in &mut records {
                let initial = &mut row["motion_packets"]["updates"][0];
                if label.ends_with("-initial-velocity") {
                    initial["delta"][1] = json!(-0.04);
                } else {
                    initial["local_entity"] = Value::Null;
                }
            }
        } else if label.ends_with("-missing-watermark") {
            records[0]["motion_packets"]
                .as_object_mut()
                .unwrap()
                .remove("through_seq");
        } else if label.ends_with("-wrong-watermark") {
            let row = records.last_mut().unwrap();
            row["motion_packets"]["through_seq"] = json!(count(&row["watermark"])? - 1);
        } else if label.ends_with("-decoder-error") {
            records.last_mut().unwrap()["motion_packets"]["connection_errors"] = json!(1);
        } else if label.ends_with("-disconnect") {
            records.last_mut().unwrap()["connection_alive"] = json!(false);
        } else if label == "tail-gap" {
            records.last_mut().unwrap()["motion_packets"]["gaps"] = json!([[301, 303]]);
        } else if label == "missing-baseline" {
            for row in &mut records {
                row["motion_packets"]["updates"] = json!([]);
            }
        } else {
            let idx = if file == "walk.jsonl" {
                (1..records.len() - 1)
                    .find(|&i| {
                        records[i]["forward"] == true
                            && records[i]["watermark"].as_u64()
                                > records[i - 1]["watermark"].as_u64()
                    })
                    .ok_or_else(|| eyre!("no packet interval during normal movement"))?
            } else {
                0
            };
            let mut extra = records[0]["motion_packets"]["updates"][0].clone();
            extra["teleport_id"] = json!(2);
            let seq = if idx == 0 {
                count(&extra["seq"])? + 1
            } else {
                count(&records[idx - 1]["watermark"])? + 1
            };
            ensure!(
                seq <= count(&records[idx]["watermark"])?,
                "selected outside received window"
            );
            extra["seq"] = json!(seq);
            extra["received_ms"] = records[idx]["stamp_ms"].clone();
            extra["position"] = records[idx]["body"]["position"].clone();
            if label == "mixed-walk" {
                extra["relative"]["z"] = json!(true);
                extra["position"][2] = json!(0.01);
            }
            if let Some(kind) = match label.as_str() {
                "own-rotation-only" => Some(
                    json!({"kind":"own_entity_rotation", "yaw_byte":64,"pitch_byte":0,"yaw":90.0,"pitch":0.0,"grounded":true}),
                ),
                "own-velocity-only" => {
                    Some(json!({"kind":"own_entity_velocity","delta":[0.,0.,0.1]}))
                }
                "unclassified" => {
                    Some(json!({"kind":"unclassified_game_packet","packet_type":"unspecified"}))
                }
                _ => None,
            } {
                let mut event = kind;
                for field in ["seq", "received_ms", "local_entity"] {
                    event[field] = extra[field].clone();
                }
                event["entity"] = extra["local_entity"].clone();
                extra = event;
            }
            for r in &mut records[idx..] {
                r["motion_packets"]["updates"]
                    .as_array_mut()
                    .unwrap()
                    .push(extra.clone());
                if label == "absolute-walk" && r.get("absolute_teleport").is_some() {
                    r["absolute_teleport"] = json!([seq, extra["position"]]);
                }
            }
        }
        let mut out = File::create(dst.join(file))?;
        for r in records {
            record(&mut out, &r)?;
        }
        drop(out);
        manifest[file] = json!(digest(&dst.join(file))?);
        save(&dst, "receipt.json", &manifest)?;
        let new_receipt = digest(&dst.join("receipt.json"))?;
        let why = read(&dst, &new_receipt).unwrap_err().to_string();
        ensure!(
            why.contains("correction") || why.contains("initial login pose"),
            "control did not reach semantic guard: {label} {why}"
        );
        println!("{label} {new_receipt} {why}");
    }
    ensure!(
        digest(&source.join("receipt.json"))? == original
            && read(&source, &original)?["g01_qualified"] == true,
        "source capture changed"
    );
    Ok(())
}
