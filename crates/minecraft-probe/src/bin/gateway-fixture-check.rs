use eyre::{Result, ensure, eyre};
use serde_json::{Value, json};
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut read = || -> Result<Value> {
        let path = args
            .next()
            .ok_or_else(|| eyre!("missing report filename"))?;
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    };
    let mut checked = check_trial(&read()?, &read()?)?;
    if let Some(path) = args.next() {
        check_vision(&serde_json::from_slice(&std::fs::read(path)?)?)?;
        checked["own_blindness_switch"] = json!(true);
    }
    println!("{checked}");
    Ok(())
}

/// Researcher-side checks for the fixed fixture. No expected world coordinates
/// or material lists from this check are read by the client or visual filter.
pub fn check_trial(blocked: &Value, open: &Value) -> Result<Value> {
    let seen = |sample: &Value, pos: [i32; 3], name: &str| -> Result<bool> {
        let cells = sample["visible_cells"]
            .as_array()
            .ok_or_else(|| eyre!("visual snapshot missing"))?;
        Ok(cells
            .iter()
            .any(|v| v["position"] == json!(pos) && v["material"] == name))
    };
    let front = &blocked["before"];
    let turned = &blocked["turned"];
    let after = &blocked["after"];
    ensure!(
        seen(front, [8, 201, 11], "glowstone")?,
        "front marker missing"
    );
    ensure!(
        !seen(front, [11, 201, 13], "sea_lantern")?
            && seen(&open["before"], [11, 201, 13], "sea_lantern")?,
        "wall comparison failed"
    );
    ensure!(
        !seen(front, [8, 201, 2], "shroomlight")? && seen(turned, [8, 201, 2], "shroomlight")?,
        "view direction comparison failed"
    );
    for frame in [front, after, turned] {
        let inv = &frame["own_inventory"];
        ensure!(
            inv["observed_complete"] == true
                && inv["slots"].as_array().is_some_and(|s| s.len() == 46
                    && s.iter()
                        .any(|v| v["item_ref"] == "minecraft:apple" && v["quantity"] == 3)),
            "own absolute inventory mismatch"
        );
    }
    let pos = |s: &Value| -> Result<f64> {
        s["body"]["position"][2]
            .as_f64()
            .ok_or_else(|| eyre!("own position missing"))
    };
    let distance = pos(after)? - pos(front)?;
    ensure!(distance >= 0.1, "own movement missing");
    ensure!(
        after["own_events"].as_array().is_some_and(|e| e
            .iter()
            .any(|v| v["kind"] == "own_damage" || v["kind"] == "own_hurt_animation")),
        "own damage event missing"
    );
    Ok(
        json!({"fixture_check":"passed","observed_step_z_blocks":distance,"positive_front_marker":true,"occlusion_before_and_after_wall_removal":true,"field_before_and_after_turn":true,"own_slots":46,"apples":3,"own_damage_event":true}),
    )
}

fn check_vision(switched: &Value) -> Result<()> {
    let marker = |f: &Value| {
        f["visible_cells"].as_array().is_some_and(|vs| {
            vs.iter()
                .any(|v| v["position"] == json!([11, 201, 13]) && v["material"] == "sea_lantern")
        })
    };
    let before = &switched["before"];
    let restored = &switched["restored"];
    ensure!(
        marker(before) && marker(restored) && restored["vision_restricted"] == false,
        "visible marker missing across blindness removal"
    );
    let during = &switched["during"];
    for frame in [&switched["restricted"], during] {
        ensure!(
            frame["vision_restricted"] == true
                && frame["visible_cells"].is_null()
                && frame["sight_source_packet_seq"].is_null(),
            "restricted sight exposed"
        );
        ensure!(
            frame["own_inventory"]["observed_complete"] == true
                && frame["own_inventory"]["slots"]
                    .as_array()
                    .is_some_and(|v| v.len() == 46),
            "lost ordinary inventory"
        );
    }
    ensure!(
        during["body"]["vitals"]["source_packet_seq"].is_u64(),
        "missing independent vitals update"
    );
    let seq = |v: &Value| {
        v["vision_condition_packet_seq"]
            .as_u64()
            .ok_or_else(|| eyre!("missing effect sequence"))
    };
    ensure!(
        seq(before)? < seq(during)? && seq(during)? < seq(restored)?,
        "missing own effect transitions"
    );
    Ok(())
}
