//! Exercise the frozen reader on disposable copies of a valid interruption.
use super::{REGISTRATION, Result, audit, ensure, interrupted};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

fn copy_archive(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let dest = target.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_archive(&entry.path(), &dest)?;
        } else {
            ensure(kind.is_file(), "nonregular entry in source archive")?;
            fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

fn append(path: &Path) -> Result<()> {
    fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(b"extra")?;
    Ok(())
}

enum Expected<'a> {
    Missing,
    Message(&'a str),
}

fn reject<T>(label: &str, result: Result<T>, expected: Expected<'_>) -> Result<()> {
    let Err(error) = result else {
        return Err(format!("unexpected success: {label}").into());
    };
    let matched = match expected {
        Expected::Missing => error
            .downcast_ref::<io::Error>()
            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound),
        Expected::Message(message) => error.to_string() == message,
    };
    ensure(
        matched,
        &format!("{label} rejected for the wrong reason: {error}"),
    )?;
    println!("{label}: {error}");
    Ok(())
}

pub(super) fn check(pilot: &Path, original: &Path, evidence: &Path) -> Result<()> {
    // Invalid input cannot count as a successful negative control.
    interrupted::audit(pilot, original, evidence, REGISTRATION)?;
    let temp = tempfile::tempdir()?;
    let copy = |label: &str| -> Result<_> {
        let path = temp.path().join(label);
        copy_archive(original, &path)?;
        Ok(path)
    };
    let check_copy = |path: &Path| interrupted::audit(pilot, path, evidence, REGISTRATION);
    let altered = copy("altered-open")?;
    let stderr = altered.join("attempt/row-085/decoder.stderr");
    append(&stderr)?;
    reject(
        "altered-open",
        check_copy(&altered),
        Expected::Message(&format!("digest mismatch at {}", stderr.display())),
    )?;

    let unexpected = |label, path: &Path| {
        reject(
            label,
            check_copy(path),
            Expected::Message("extra, removed or misplaced entries in first acquisition"),
        )
    };
    let path = copy("new-row")?;
    fs::create_dir(path.join("attempt/row-191"))?;
    unexpected("new-row", &path)?;

    let path = copy("fabricated-open")?;
    fs::write(path.join("attempt/row-085/decision.json"), b"{}")?;
    unexpected("fabricated-open", &path)?;

    let path = copy("missing-terminal")?;
    fs::remove_file(path.join("attempt/row-000/outcome.json"))?;
    reject("missing-terminal", check_copy(&path), Expected::Missing)?;

    let path = copy("invented-summary")?;
    fs::write(path.join("attempt/summary.json"), b"{}")?;
    unexpected("invented-summary", &path)?;

    let records = temp.path().join("altered-declaration");
    fs::create_dir(&records)?;
    let file = "replication-before-inference.txt";
    let declaration = records.join(file);
    fs::copy(evidence.join(file), &declaration)?;
    append(&declaration)?;
    reject(
        "altered-declaration",
        interrupted::audit(pilot, original, &records, REGISTRATION),
        Expected::Message(&format!("digest mismatch at {}", declaration.display())),
    )?;
    reject(
        "wrong-registration",
        interrupted::audit(pilot, original, evidence, "wrong-pin"),
        Expected::Message("unknown published B0 registration"),
    )?;
    reject(
        "interrupted-as-complete",
        audit(pilot, original, REGISTRATION),
        Expected::Missing,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrelated_failures_do_not_count() {
        assert!(reject("accepted", Ok(()), Expected::Missing).is_err());
        assert!(reject::<()>("wrong error", Err("IO failed".into()), Expected::Missing).is_err());
        assert!(
            reject::<()>(
                "wrong check",
                Err("wrong row".into()),
                Expected::Message("wrong pin")
            )
            .is_err()
        );
    }
}
