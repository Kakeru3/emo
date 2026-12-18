//! Offline build and replay of the private observer. The only inputs distributed
//! here are digests, insertion coordinates, and our own Rust code.
use eyre::{ContextCompat, Result, ensure, eyre};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod hooks;

const COMMIT: &str = "78a398a077bf4dbc74e42f718a9b042478a47a65";
const UPSTREAM: &str = "66ca4fe68d7c3a4b7312e6cc9d390effed40bf807af796322708244a109b3659";
const LOCK: &str = "c50048d5c2edea960eedc89bc205b82be24cde4477b1191bc257914e9cd1aef4";
const CONTROL: &str = "220d0ee460868a8ad8d72d5944bd427b9c0ca1bcde9c2cd02ba73dc9024f3ad9";
const OBSERVER: &str = "crates/pumpkin-core/src/emo_route.rs";
const CODE: &[u8] = include_bytes!("observe.rs");
const RECORDER: &str = "crates/pumpkin-inventory/src/emo.rs";
const DATA: &[u8] = include_bytes!("recorder.rs");
const ARGS: [&str; 7] = [
    "+1.100.1",
    "build",
    "--offline",
    "--locked",
    "-p",
    "pumpkin",
    "--no-default-features",
];

// Path::cmp compares components. This fixture specifies unsigned raw bytes,
// including '/' in its ordinary byte position.
type Tree = BTreeMap<OsString, String>;

fn digest(tree: &Tree) -> String {
    let mut sha = Sha256::new();
    for (path, hash) in tree {
        sha.update(hash);
        sha.update(b"  ");
        sha.update(path.as_encoded_bytes());
        sha.update([0]);
    }
    hex(&sha.finalize())
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn canonical(path: &Path) -> Result<()> {
    ensure!(
        path.as_os_str() == path.canonicalize()?.as_os_str(),
        "noncanonical path {path:?}"
    );
    Ok(())
}

fn private(path: &Path) -> Result<()> {
    canonical(path)?;
    let meta = path.symlink_metadata()?;
    // SAFETY: geteuid takes no arguments.
    ensure!(
        meta.is_dir() && meta.mode() & 0o777 == 0o700 && meta.uid() == unsafe { libc::geteuid() },
        "not private {path:?}"
    );
    Ok(())
}

// Cargo hard-links some deliverables to artifacts in its build directory.
// Permit those internal links, never a link to an input or any other tree.
fn check_cache(target: &Path) -> Result<()> {
    private(target)?;
    let mut dirs = vec![target.to_owned()];
    let mut links = BTreeMap::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                dirs.push(entry.path());
            } else {
                ensure!(meta.is_file(), "link or special file in build cache");
                if meta.nlink() > 1 {
                    let left = links
                        .entry((meta.dev(), meta.ino()))
                        .or_insert(meta.nlink());
                    *left = left
                        .checked_sub(1)
                        .ok_or_else(|| eyre!("changed cache links"))?;
                }
            }
        }
    }
    ensure!(
        links.values().all(|n| *n == 0),
        "external hard link in build cache"
    );
    Ok(())
}

fn create(path: &Path, mode: u32) -> Result<File> {
    Ok(File::options()
        .write(true)
        .mode(mode)
        .create_new(true)
        .open(path)?)
}

fn regular(path: &Path, unique: bool) -> Result<File> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && (!unique || meta.nlink() == 1),
        "invalid regular file {path:?}"
    );
    Ok(file)
}

fn file_hash(path: &Path, unique: bool, stamp: Option<&[u8]>) -> Result<String> {
    canonical(path)?;
    let mut input = regular(path, unique)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut prefix = 0;
    let mut found = stamp.is_none();
    loop {
        let n = input.read(&mut buffer[prefix..])?;
        if n == 0 {
            break;
        }
        let end = prefix + n;
        hasher.update(&buffer[prefix..end]);
        if !found && let Some(needle) = stamp {
            // SAFETY: both byte slices are valid for exactly the lengths passed.
            found = !unsafe {
                libc::memmem(
                    buffer.as_ptr().cast(),
                    end,
                    needle.as_ptr().cast(),
                    needle.len(),
                )
            }
            .is_null();
            prefix = end.min(needle.len() - 1);
            buffer.copy_within(end - prefix..end, 0);
        }
    }
    ensure!(found, "binary compiled for a different source directory");
    Ok(hex(&hasher.finalize()))
}

fn sources(base: &Path, upstream: bool) -> Result<Tree> {
    canonical(base)?;
    let mut tree = Tree::new();
    let mut dirs = vec![base.to_owned()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let rel = path.strip_prefix(base)?;
            let kind = entry.file_type()?;
            if upstream && rel == Path::new(".git") && kind.is_dir() {
                continue;
            }
            ensure!(
                entry.file_name() != ".git" && entry.file_name() != "target",
                "forbidden directory"
            );
            if kind.is_dir() {
                dirs.push(path);
            } else {
                ensure!(kind.is_file(), "special file in source {rel:?}");
                let mut file = regular(&path, true)?;
                ensure!(
                    file.metadata()?.len() <= 32 * 1024 * 1024,
                    "oversized source"
                );
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                tree.insert(rel.as_os_str().to_owned(), sha(&bytes));
            }
        }
    }
    Ok(tree)
}

fn pristine(base: &Path) -> Result<Tree> {
    let tree = sources(base, true)?;
    ensure!(
        tree.len() == 14_289
            && digest(&tree) == UPSTREAM
            && tree
                .get(std::ffi::OsStr::new("Cargo.lock"))
                .is_some_and(|s| s == LOCK),
        "unrecognized Pumpkin source"
    );
    Ok(tree)
}

/// Only write a new directory after checking the complete input. On replay,
/// derive the same expected tree from the pristine files without writing.
fn transformed(base: &Path, mut tree: Tree, destination: Option<&Path>) -> Result<Tree> {
    if let Some(dir) = destination {
        fs::DirBuilder::new().mode(0o700).create(dir)?;
    }
    let mut changed = 0;
    for (name, hash) in &mut tree {
        let path = Path::new(name);
        let edit = hooks::FILES
            .iter()
            .find(|hook| path == Path::new(hook.path));
        if destination.is_none() && edit.is_none() {
            continue;
        }
        let mut bytes = Vec::new();
        regular(&base.join(path), true)?.read_to_end(&mut bytes)?;
        ensure!(&sha(&bytes) == hash, "changed while reading {path:?}");
        if let Some(hook) = edit {
            ensure!(hash == hook.sha256, "unexpected hook input {path:?}");
            bytes = hook.apply(&bytes)?;
            *hash = sha(&bytes);
            changed += 1;
        }
        if let Some(dir) = destination {
            let out = dir.join(path);
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(out.parent().ok_or_else(|| eyre!("missing parent"))?)?;
            create(&out, 0o600)?.write_all(&bytes)?;
        }
    }
    ensure!(
        changed == hooks::FILES.len()
            && changed == 16
            && hooks::count() == 99
            && tree.insert(OBSERVER.into(), sha(CODE)).is_none()
            && tree.insert(RECORDER.into(), sha(DATA)).is_none(),
        "wrong insertion count"
    );
    if let Some(dir) = destination {
        create(&dir.join(OBSERVER), 0o600)?.write_all(CODE)?;
        create(&dir.join(RECORDER), 0o600)?.write_all(DATA)?;
    }
    Ok(tree)
}

fn cargo() -> Result<Command> {
    let mut cmd = Command::new(
        PathBuf::from(env::var_os("HOME").ok_or_else(|| eyre!("missing home"))?)
            .join(".cargo/bin/cargo"),
    );
    cmd.env_clear().stdin(Stdio::null());
    for name in [
        "HOME",
        "PATH",
        "CARGO_HOME",
        "RUSTUP_HOME",
        "TMPDIR",
        "CARGO_BUILD_JOBS",
    ] {
        if let Some(value) = env::var_os(name) {
            cmd.env(name, value);
        }
    }
    cmd.env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env("CARGO_INCREMENTAL", "0");
    Ok(cmd)
}

fn compile(source: &Path, target: &Path, log: File) -> Result<()> {
    let mut child = cargo()?
        .args(ARGS)
        .current_dir(source)
        .env("CARGO_TARGET_DIR", target)
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                ensure!(
                    status.success(),
                    "private Pumpkin compilation failed ({status})"
                );
                return Ok(());
            }
            Ok(None) if start.elapsed() < Duration::from_secs(2100) => {
                std::thread::sleep(Duration::from_millis(100))
            }
            _ => {
                // SAFETY: a new, unreaped process group was assigned above.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                child.wait()?;
                eyre::bail!("private Pumpkin compilation exceeded its bound or wait failed");
            }
        }
    }
}

const COMPILER: &str = "4b5fa0c9e8728ad557ac46724cfeee63b8e5849dd3c3e93f9f21ff32967730df";
const CARGO: &str = "f5feea24962b670205ff7e8d9d465e4a2444f8e5b741beb063d3060d09c40f7f";

fn toolchain() -> Result<()> {
    let bin = env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .unwrap_or(PathBuf::from(env::var("HOME")?).join(".rustup"))
        .join("toolchains/1.100.1-x86_64-unknown-linux-gnu/bin");
    let compiler = file_hash(&bin.join("rustc"), false, None)?;
    let cargo = file_hash(&bin.join("cargo"), false, None)?;
    ensure!(
        compiler == COMPILER && cargo == CARGO,
        "Rust 1.100.1 toolchain mismatch"
    );
    Ok(())
}

fn controls(root: &Path, upstream: &Path, control: &Path, target: &Path) -> Result<Tree> {
    private(root)?;
    canonical(control)?;
    canonical(upstream)?;
    let paths = [root, upstream, control, target];
    for (i, p) in paths.iter().enumerate() {
        ensure!(
            p.is_absolute()
                && paths
                    .iter()
                    .enumerate()
                    .all(|(j, q)| i == j || !q.starts_with(p)),
            "overlapping build inputs"
        );
    }
    // Both server images are large. Hash independent inputs concurrently
    // during preparation and again on every offline replay.
    std::thread::scope(|scope| {
        let original = scope.spawn(|| pristine(upstream));
        ensure!(
            file_hash(control, false, None)? == CONTROL,
            "wrong control executable"
        );
        original.join().map_err(|_| eyre!("source worker failed"))?
    })
}

fn record(root: &Path, upstream: &Path, control: &Path, target: &Path) -> Result<Value> {
    let source = root.join("source");
    private(&source)?;
    let stamp = format!("emo-effects:v1:{}/crates/pumpkin-core", source.display());
    let (binary, expected) = std::thread::scope(|scope| -> Result<_> {
        let checked = scope.spawn(|| controls(root, upstream, control, target));
        let actual = scope.spawn(|| sources(&source, false));
        let binary = file_hash(&root.join("pumpkin"), true, Some(stamp.as_bytes()))?;
        let original = checked
            .join()
            .map_err(|_| eyre!("control worker failed"))??;
        let expected = transformed(upstream, original, None)?;
        ensure!(
            actual.join().map_err(|_| eyre!("copy worker failed"))?? == expected,
            "overlay tree differs from exact insertions"
        );
        for hook in hooks::FILES {
            let mut real = Vec::new();
            regular(&source.join(hook.path), true)?.read_to_end(&mut real)?;
            ensure!(
                sha(&hook.undo(&real)?) == hook.sha256,
                "failed reverse verification for {}",
                hook.path
            );
        }
        Ok((binary, expected))
    })?;
    ensure!(binary != CONTROL, "control executable reused");
    toolchain()?;
    manifest(
        upstream,
        control,
        target,
        &source,
        &binary,
        &digest(&expected),
    )
}

fn manifest(
    upstream: &Path,
    control: &Path,
    target: &Path,
    source: &Path,
    binary: &str,
    source_hash: &str,
) -> Result<Value> {
    let build = json!({"rustc":"1.100.1","rustc_sha256":COMPILER, "cargo_sha256":CARGO, "args":ARGS,
        "CARGO_PROFILE_DEV_DEBUG":"0","CARGO_INCREMENTAL":"0","CARGO_NET_OFFLINE":"true"});
    Ok(json!({
        "upstream":upstream,"commit":COMMIT,"upstream_sha256":UPSTREAM,"cargo_lock_sha256":LOCK,
        "control":control,"control_sha256":CONTROL,"source":source,"source_sha256":source_hash,
        "observer_sha256":sha(CODE),"recorder_sha256":sha(DATA),
        "hooks_sha256":sha(include_bytes!("hooks.rs")),"insertions":hooks::coordinates(),"count":hooks::count(),
        "target":target,"build_sha256":sha(&serde_json::to_vec(&build)?),
        "build":build,"instrumented_sha256":binary
    }))
}

pub(super) fn build(root: &Path) -> Result<Value> {
    let upstream = PathBuf::from(env::var("EMO_USE_UPSTREAM")?);
    let control = PathBuf::from(env::var("EMO_USE_CONTROL")?);
    let target = PathBuf::from(env::var("EMO_USE_BUILD")?);
    let original = controls(root, &upstream, &control, &target)?;
    toolchain()?;
    canonical(
        target
            .parent()
            .ok_or_else(|| eyre!("target parent missing"))?,
    )?;
    if !target.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&target)?;
    }
    check_cache(&target)?;
    if let Some(parent_target) = env::var_os("CARGO_TARGET_DIR") {
        let parent = PathBuf::from(parent_target);
        ensure!(
            !parent.starts_with(&target) && !target.starts_with(parent),
            "shared build cache"
        );
    }
    let source = root.join("source");
    let expected = transformed(&upstream, original, Some(&source))?;
    ensure!(
        sources(&source, false)? == expected,
        "prebuild tree mismatch"
    );
    compile(
        &source,
        &target,
        create(&root.join("pumpkin-build.log"), 0o600)?,
    )?;
    let artifact = target.join("debug/pumpkin");
    canonical(&artifact)?;
    let mut input = regular(&artifact, false)?;
    let mut output = create(&root.join("pumpkin"), 0o700)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    record(root, &upstream, &control, &target)
}

/// Structural check only. Full replay also reopens and verifies all inputs.
pub(super) fn metadata(info: &Value) -> Result<()> {
    let path = |key: &str| -> Result<&Path> {
        let value = Path::new(info[key].as_str().wrap_err("observer manifest")?);
        ensure!(value.is_absolute(), "observer manifest");
        Ok(value)
    };
    let digest = |key: &str| -> Result<&str> {
        let value = info[key].as_str().wrap_err("observer manifest")?;
        ensure!(
            value.len() == 64
                && value
                    .bytes()
                    .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f')),
            "observer manifest"
        );
        Ok(value)
    };
    let binary = digest("instrumented_sha256")?;
    let source = digest("source_sha256")?;
    let expected = manifest(
        path("upstream")?,
        path("control")?,
        path("target")?,
        path("source")?,
        binary,
        source,
    )?;
    ensure!(
        binary != CONTROL && source != UPSTREAM && info == &expected,
        "observer manifest"
    );
    Ok(())
}

pub(super) fn verify(root: &Path, info: &Value) -> Result<()> {
    metadata(info)?;
    let path = |key: &str| -> Result<&Path> {
        Ok(Path::new(
            info[key].as_str().wrap_err("missing build path")?,
        ))
    };
    let expected = record(root, path("upstream")?, path("control")?, path("target")?)?;
    ensure!(&expected == info, "private build manifest mismatch");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_paths_use_byte_order_and_nul_terminators() {
        let tree = Tree::from([("a/b".into(), sha(b"b")), ("a+".into(), sha(b"+"))]);
        let expected = format!("{}  a+\0{}  a/b\0", sha(b"+"), sha(b"b"));
        assert_eq!(digest(&tree), sha(expected.as_bytes()));
    }

    #[test]
    fn copy_and_cache_reject_escapes_and_stale_outputs() -> Result<()> {
        let root = env::temp_dir().canonicalize()?.join(format!(
            "emo-effects-copy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        fs::DirBuilder::new().mode(0o700).create(&root)?;
        let cache = root.join("cache");
        fs::DirBuilder::new().mode(0o700).create(&cache)?;
        let original = root.join("original");
        let mut bytes = vec![0; 1024 * 1024 - 5];
        bytes.extend_from_slice(b"emo-effects:v1:current");
        create(&original, 0o600)?.write_all(&bytes)?;
        assert!(create(&original, 0o600).is_err());
        assert_eq!(
            file_hash(&original, true, Some(b"emo-effects:v1:current"))?,
            sha(&bytes)
        );
        assert!(file_hash(&original, true, Some(b"emo-effects:v1:other")).is_err());
        let link = cache.join("aliased");
        std::os::unix::fs::symlink(&original, &link)?;
        assert!(check_cache(&cache).is_err());
        assert!(sources(&cache, false).is_err());
        fs::remove_file(&link)?;
        fs::hard_link(&original, &link)?;
        assert!(check_cache(&cache).is_err());
        assert!(sources(&cache, true).is_err());
        fs::remove_file(&link)?;
        create(&link, 0o600)?;
        fs::hard_link(&link, cache.join("artifact"))?;
        check_cache(&cache)?;
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
