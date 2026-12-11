use super::{Browser, FIRST, assert_empty, check_download, digest, groups};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

// Registered before opening Firefox, using an independent JSON decoder and
// little-endian IEEE 754 f32 packing of the original T09j forward artifacts.
const FAST: &str = "f8b1b9917215b8aa504965446e43c66c05482987dc78d16a29314738303c1ee3";
const SLOW: &str = "714af9fb2269fc5b00f6c15d9df2f0457f68a0085c262b0388831d563ce8ed74";
const RESUMED: &str = "cbe422e7ce3edc36dd5b26b462d1059a3c8fbaf8123e5856798be65b8c521291";
const CONTINUOUS: &str = "e8dee7acd69c7f01c2a465d3a7a893c45b93d9c2154d1c3835cdcda5207388e4";
const FAST_BITS: &str = "9ee7127dcf598f76c3fa236653e81823d83a5c240812a3c9be0a70da32301786";
const SLOW_BITS: &str = "3f1bb0903abfb72023a98ecebf191c79c499b9edf94b99bc126cbae655df8b76";
const RESUME_BITS: &str = "dbaf846a74a21fbbbf91ecfb4d898b1af3df48656f507ead4fe5f4dfcd6796d2";
const REJECTIONS: [(&str, &str); 6] = [
    ("mixed-forward", "file digest mismatch"),
    ("wrong-clock", "resident source cursor mismatch"),
    ("wrong-history", "differs from its causal history"),
    ("wrong-pool", "bad pool state"),
    ("wrong-weights", "resident parameter mismatch"),
    ("wrong-projection", "digest mismatch"),
];
fn json_file(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn rebind(dir: &Path, m: &mut Value, component: &str, slot: usize, bytes: &[u8]) -> Result<()> {
    fs::write(dir.join(component), bytes)?;
    m["files"][slot] = digest(bytes).into();
    Ok(())
}
pub(super) fn register(cmd: &mut Command, root: &Path, out: &Path) -> Result<()> {
    fs::create_dir(out)?;
    for (label, pin) in [
        ("fast", FAST),
        ("slow", SLOW),
        ("resumed", RESUMED),
        ("continuous", CONTINUOUS),
    ] {
        cmd.args(["--checkpoint", label, pin]).arg(root.join(label));
    }
    for (label, _) in REJECTIONS {
        let dir = out.join(label);
        fs::create_dir(&dir)?;
        for file in emo_training_model::resident::FILES {
            let src = root.join("fast").join(file);
            if file.ends_with(".bpk") {
                fs::hard_link(&src, dir.join(file))
                    .or_else(|_| fs::copy(src, dir.join(file)).map(|_| ()))?;
            } else {
                fs::copy(src, dir.join(file))?;
            }
        }
        let mut m = json_file(&root.join("fast/manifest.json"))?;
        match label {
            "mixed-forward" => {
                fs::copy(root.join("resumed/forward.json"), dir.join("forward.json"))?;
            }
            "wrong-clock" => rebind(
                &dir,
                &mut m,
                "source.json",
                3,
                &fs::read(root.join("resumed/source.json"))?,
            )?,
            "wrong-history" => {
                let mut s = json_file(&dir.join("source.json"))?;
                s["history"]["previous"] = "0".repeat(64).into();
                rebind(&dir, &mut m, "source.json", 3, &serde_json::to_vec(&s)?)?;
            }
            "wrong-pool" => {
                let mut f = json_file(&dir.join("forward.json"))?;
                ensure!(f["pools"][1]["counts"] == json!([150, 50, 0, 0]));
                f["pools"][1]["counts"] = json!([149, 51, 0, 0]);
                rebind(&dir, &mut m, "forward.json", 2, &serde_json::to_vec(&f)?)?;
            }
            "wrong-weights" => {
                m["weights_sha256"] =
                    json_file(&root.join("resumed/manifest.json"))?["weights_sha256"].clone()
            }
            "wrong-projection" => m["projection_sha256"] = "0".repeat(64).into(),
            _ => unreachable!(),
        }
        let bytes = serde_json::to_vec_pretty(&m)?;
        fs::write(dir.join("manifest.json"), &bytes)?;
        cmd.args(["--checkpoint", label, &digest(&bytes)]).arg(dir);
    }
    Ok(())
}
fn packed(values: &[f32]) -> String {
    digest(
        &values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>(),
    )
}
fn check_panel(b: &Browser, id: &str, root: &Path, label: &str, oracle: &str) -> Result<Vec<f32>> {
    let selector = format!("#panel-{id}");
    let dom=b.script("return Array.from(document.querySelectorAll(arguments[0]+' svg path[data-value]'), p => p.dataset.value)",json!([selector]))?;
    let actual: Vec<f32> = dom
        .as_array()
        .context("expected DOM array")?
        .iter()
        .map(|v| Ok(v.as_str().context("expected coordinate")?.parse()?))
        .collect::<Result<_>>()?;
    ensure!(
        actual.len() == 2048 && packed(&actual) == oracle,
        "wrong DOM coordinates for {label}"
    );
    let bytes = fs::read(root.join(label).join("forward.json"))?;
    let saved = groups(&bytes)?;
    ensure!(
        packed(&saved) == oracle
            && saved
                .iter()
                .zip(&actual)
                .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    let m = json_file(&root.join(label).join("manifest.json"))?;
    let text = b.text(&format!("{selector} .metadata"))?;
    let tick = m["tick"].as_u64().context("resident tick")?;
    ensure!(text.contains(&format!("mid {}/10 · slow {}/600", tick % 10, tick % 600)));
    ensure!(
        b.text(&format!("{selector} .status"))?
            .contains("unqualified research candidate")
    );
    for v in [
        &m["architecture"],
        &m["projection_sha256"],
        &m["source_weights_sha256"],
        &m["weights_sha256"],
        &m["files"][3],
        &m["files"][2],
    ] {
        ensure!(
            text.contains(v.as_str().context("manifest identifier")?),
            "missing provenance"
        );
    }
    ensure!(
        text.contains("Absent from manifest")
            && text.contains("Standard synthetic C-040 history replayed")
    );
    Ok(actual)
}
pub(super) fn verify(base: &str, root: &Path, out: &Path) -> Result<()> {
    let first = out.join("first");
    fs::create_dir(&first)?;
    let downloads = first.join("downloads");
    let b = Browser::start_with_downloads(&first, Some(&downloads))?;
    let initial = format!("{base}/?a=slow~{SLOW}&b=fast~{FAST}&i=0");
    b.go(&initial)?;
    b.settled()?;
    let version = b.version.clone();
    let slow = check_panel(&b, "a", root, "slow", SLOW_BITS)?;
    let fast = check_panel(&b, "b", root, "fast", FAST_BITS)?;
    ensure!(b.text("#delta")? == "—" && b.text("#correspondence")?.contains("Unverified"));
    let mut boundaries = vec![];
    for (g, edges) in [[0, 511], [512, 1535], [1536, 2047]]
        .into_iter()
        .enumerate()
    {
        b.click(&format!("#group-{g}"))?;
        for i in edges {
            b.index(i)?;
            let values = b.pair()?;
            ensure!(
                values.len() == 2
                    && values[0].to_bits() == slow[i].to_bits()
                    && values[1].to_bits() == fast[i].to_bits()
                    && b.text("#address")?.ends_with(&format!("global {i}"))
            );
            boundaries.push(json!({"index":i,"slow":values[0],"fast":values[1]}));
        }
    }
    b.capture(&first.join("slow-fast.png"))?;
    let slow_raw = fs::read(root.join("slow/forward.json"))?;
    let slow_export = check_download(&b, "a", &downloads, SLOW, &slow_raw, &slow)?;
    let fast_export = check_download(
        &b,
        "b",
        &downloads,
        FAST,
        &fs::read(root.join("fast/forward.json"))?,
        &fast,
    )?;
    b.select("#b", &format!("first~{FIRST}"))?;
    let cross_profile = b.text("#correspondence")?;
    ensure!(
        b.text("#delta")? == "—"
            && cross_profile.contains("Incompatible input profiles")
            && b.text("#panel-b .metadata")?.contains("input24")
    );
    b.capture(&first.join("resident-input24.png"))?;
    let mut rejections = vec![];
    for (label, message) in REJECTIONS {
        let pin = digest(&fs::read(out.join(label).join("manifest.json"))?);
        b.select("#b", &format!("{label}~{pin}"))?;
        let status = b.text("#panel-b .status")?;
        ensure!(status.contains(message), "{label}: {status}");
        assert_empty(&b, "#panel-b .export")?;
        rejections.push(json!({"case":label,"status":status}));
    }
    drop(b);
    let second = out.join("fresh");
    fs::create_dir(&second)?;
    let downloads = second.join("downloads");
    let b = Browser::start_with_downloads(&second, Some(&downloads))?;
    b.go(&initial)?;
    b.settled()?;
    let fresh_export = check_download(&b, "a", &downloads, SLOW, &slow_raw, &slow)?;
    b.select("#a", &format!("resumed~{RESUMED}"))?;
    b.select("#b", &format!("continuous~{CONTINUOUS}"))?;
    check_panel(&b, "a", root, "resumed", RESUME_BITS)?;
    check_panel(&b, "b", root, "continuous", RESUME_BITS)?;
    let same = b.text("#correspondence")?;
    ensure!(same.contains("Identical verified") && b.text("#delta")? == "0");
    b.capture(&second.join("resumed-continuous.png"))?;
    let record = json!({"browser":version,"manifest_pins":[SLOW,FAST,RESUMED,CONTINUOUS],"group_widths":[512,1024,512],"coordinates_checked_per_panel":2048,"packed_f32_sha256":{"slow":SLOW_BITS,"fast":FAST_BITS,"resumed_and_continuous":RESUME_BITS},"boundaries":boundaries,"slow_export":slow_export,"fast_export":fast_export,"fresh_slow_export":fresh_export,"cross_profile":cross_profile,"resumed_continuous":same,"rejections":rejections});
    fs::write(
        out.join("evidence.json"),
        serde_json::to_vec_pretty(&record)?,
    )?;
    Ok(())
}
