//! Read an actual Firefox DOM at an explicit source revision/annotation UTC.
#[allow(dead_code)]
#[path = "verify_annotations/browser.rs"]
mod browser;
#[allow(dead_code)]
#[path = "verify_annotations/fixture.rs"]
mod fixture;
use anyhow::{Result, ensure};
use serde_json::json;
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().collect();
    ensure!(
        matches!(args.len(), 5 | 7),
        "usage: verify_episode_screen PROFILE_DIR URL REQUIRED_NOTE|- FORBIDDEN_NOTE|- [RECALL_ID EXPECTED_LINEAGE]"
    );
    let browser = browser::Browser::start(args[1].as_ref())?;
    browser.go(&args[2])?;
    let episodes = browser.text("#episode-memory")?;
    let notes = browser.text("#notes")?;
    for kind in [
        "observed",
        "asserted",
        "simulated",
        "recalled",
        "inferred",
        "reflected",
    ] {
        ensure!(episodes.contains(kind), "missing {kind}");
    }
    ensure!(args[3] == "-" || notes.contains(&args[3]), "missing note");
    ensure!(
        args[4] == "-" || !notes.contains(&args[4]),
        "future note visible"
    );
    let detail = if args.len() == 7 {
        ensure!(
            args[5]
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-:".contains(&b)),
            "invalid recall id"
        );
        let selector = format!(r#"details[data-episode-id="{}"]"#, args[5]);
        let summary = browser.element(&format!("{selector} summary"))?;
        browser.cmd(
            "POST",
            &format!("/element/{summary}/click"),
            Some(json!({})),
        )?;
        let visible = browser.text(&selector)?;
        ensure!(
            visible.contains(&args[6]),
            "incorrect or missing historical lineage"
        );
        Some(visible)
    } else {
        None
    };
    println!(
        "{}",
        json!({"browser":browser.version,"url":args[2],"episodes":episodes,"notes":notes,"recall_detail":detail})
    );
    Ok(())
}
