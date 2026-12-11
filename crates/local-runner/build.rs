use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn collect(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    println!("cargo:rerun-if-changed={}", path.display());
    if path.is_dir() {
        for next in fs::read_dir(path)? {
            collect(&next?.path(), files)?;
        }
    } else {
        files.push(path.to_owned());
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo package directory"))
        .join("../..")
        .canonicalize()?;
    let mut files = vec![];
    for name in [
        "local-runner",
        "reference-run",
        "persistence",
        "value-formation",
    ] {
        let path = root.join("crates").join(name);
        for item in ["Cargo.toml", "src"] {
            collect(&path.join(item), &mut files)?;
        }
    }
    for item in [
        "crates/local-runner/build.rs",
        "crates/persistence/migrations",
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
    ] {
        collect(&root.join(item), &mut files)?;
    }
    files.sort();
    let mut hash = Sha256::new();
    for file in files {
        let name = file
            .strip_prefix(&root)
            .expect("workspace-relative source")
            .to_str()
            .expect("UTF-8 source name")
            .as_bytes();
        let bytes = fs::read(&file)?;
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name);
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
    println!("cargo:rustc-env=EMO_REFERENCE_INPUTS={:x}", hash.finalize());
    Ok(())
}
