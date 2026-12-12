//! Versioned analytical view of an already committed T07w prefix.
mod decode;
mod history;
pub use history::hud_history;
mod write;
use crate::{
    Codec, Registration, Stage, create_output, file_sha, publish, publish_json, sha, staging,
    verify_with,
};
use anyhow::{Context, Result, bail, ensure};
use decode::{History, Step};
use parquet::record::Field;
use serde_json::{Value, json};
use std::{fs, path::Path};

const DATA: &str = "latents.parquet";

fn prepare(source: &Path, out: &Path) -> Result<()> {
    let parent = out.parent().context("invalid output directory")?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let target = parent
        .canonicalize()?
        .join(out.file_name().context("expected a new output directory")?);
    let original = source.canonicalize()?;
    ensure!(
        !target.starts_with(&original) && !original.starts_with(&target),
        "source and output directories must be disjoint"
    );
    if out.try_exists()? {
        ensure!(
            out.symlink_metadata()?.is_dir(),
            "expected a private destination directory"
        );
        for entry in fs::read_dir(out)? {
            let entry = entry?;
            ensure!(
                entry.file_type()?.is_file()
                    && matches!(
                        entry.file_name().to_str(),
                        Some("registration.json" | "manifest.json" | DATA)
                    ),
                "unrelated or non-regular destination content"
            );
        }
        let registered = out.join("registration.json").try_exists()?;
        let has_data = out.join(DATA).try_exists()?;
        ensure!(
            (registered || !has_data) && (has_data || !out.join("manifest.json").try_exists()?),
            "inconsistent published artifacts"
        );
    }
    create_output(out)
}

/// Publish one deterministic trajectory. The source manifest receipt must be
/// retained independently. The final manifest is the only completion marker.
pub fn hud_latents(
    source: &Path,
    pin: &str,
    out: &Path,
    mut notify: impl FnMut(Stage),
) -> Result<String> {
    let mut history = History::default();
    let input = verify_with(source, pin, |reg, cols| history.visit(reg, cols))?;
    let first = history.steps.first().context("no committed sample")?;
    let last = history.steps.last().context("no committed sample")?;
    let status = match &history.end {
        None => "open_prefix",
        Some(end) if end["state"]["completed"] == true => "complete",
        Some(_) => "incomplete",
    };
    let registration = json!({
        "format":"emo.hud-latents.parquet.v1","schema_sha256":sha(write::SCHEMA.as_bytes()),
        "codec":Codec::Zstd3,"source_manifest_sha256":pin,"source":input.registration,
        "identity":history.identity,"writer_epoch":1,"passes":1,
        "value_scale":"stored recurrent state (dimensionless IEEE binary32)",
        "clock":"host monotonic milliseconds; logical updates from tick zero; journal receipts UTC Unix microseconds"
    });
    prepare(source, out)?;
    publish_json(out, "registration.json", &registration)?;
    let mut file = staging(out)?;
    write::encode(&mut file, &history.steps)?;
    let manifest = json!({
        "registration":registration,"status":status,"birth":history.birth,"end":history.end,
        "first_revision":first.sample.tick+1,"last_revision":last.sample.tick+1,
        "first_tick":first.sample.tick,"last_tick":last.sample.tick,
        "origin_ms":first.sample.origin_ms,"first_capture_ms":first.sample.capture_ms,
        "last_capture_ms":last.sample.capture_ms,"last_commit_ack_ms":last.ack,
        "samples":history.steps.len(),"name":DATA,"bytes":file.metadata()?.len(),"sha256":file_sha(&mut file)?
    });
    notify(Stage::BeforePart);
    publish(file, &out.join(DATA))?;
    notify(Stage::AfterPart);
    notify(Stage::BeforeManifest);
    publish_json(out, "manifest.json", &manifest)?;
    notify(Stage::AfterManifest);
    Ok(sha(&crate::json(&manifest)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_never_nests_under_the_source_or_mixes_with_foreign_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        fs::create_dir(&source)?;
        let alias = root.path().join("alias");
        std::os::unix::fs::symlink(&source, &alias)?;
        for path in [&source, &alias, &source.join("new"), &alias.join("new")] {
            assert!(prepare(&source, path).is_err());
        }
        assert!(fs::read_dir(&source)?.next().is_none());
        let out = root.path().join("view");
        prepare(&source, &out)?;
        fs::write(out.join("foreign"), "keep")?;
        assert!(prepare(&source, &out).is_err());
        assert_eq!(fs::read(out.join("foreign"))?, b"keep");
        Ok(())
    }
}
