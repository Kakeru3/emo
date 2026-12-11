//! Re-experiments write only to the operator's artifact directory. The physical DB may be read-only.
use super::Result;
use serde_json::Value;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};
pub(super) struct Experiment {
    pub id: String,
    pub directory: PathBuf,
}
impl Experiment {
    pub fn begin() -> Result<Self> {
        let parent = match env::var_os("EMO_RECOMPUTE_DIR") {
            Some(p) => PathBuf::from(p),
            None => {
                let state = env::var_os("XDG_STATE_HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".local/state")))
                    .ok_or("set EMO_RECOMPUTE_DIR to the re-experiment artifact directory")?;
                state.join("emo/continuous-hud/reexperiments")
            }
        };
        fs::create_dir_all(&parent)?;
        let parent = fs::canonicalize(parent)?;
        let directory = tempfile::Builder::new()
            .prefix("hud-recompute-")
            .rand_bytes(24)
            .tempdir_in(&parent)?
            .keep();
        fs::File::open(parent)?.sync_all()?;
        let id = directory
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or("invalid experiment ID")?
            .to_owned();
        Ok(Self { id, directory })
    }
    pub fn publish(&self, name: &str, record: &Value) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(&mut file, record)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist_noclobber(self.directory.join(Path::new(name)))?;
        fs::File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}
