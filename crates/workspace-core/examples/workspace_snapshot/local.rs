use crate::MAX_ARCHIVE;
use emo_workspace_core::Result;
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{ErrorKind, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, MetadataExt},
    },
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn uid() -> Result<u32> {
    Ok(fs::metadata("/proc/self")?.uid())
}

fn private(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !path.is_absolute()
        || path.as_os_str() != path.canonicalize()?.as_os_str()
        || !meta.is_dir()
        || meta.mode() & 0o7777 != 0o700
        || meta.uid() != uid()?
    {
        return Err("expected a private directory".into());
    }
    Ok(meta)
}

fn name(text: &str) -> bool {
    (1..=63).contains(&text.len())
        && !text.as_bytes()[0].is_ascii_digit()
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn socket_path(text: &str) -> bool {
    text.starts_with('/')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
}

pub struct Connection {
    pub socket: String,
    pub db: String,
    pub reader: String,
}

impl Connection {
    pub fn from_env() -> Result<Self> {
        let settings = Self {
            socket: env::var("EMO_WORKSPACE_PG_SOCKET")?,
            db: env::var("EMO_WORKSPACE_PG_DB")?,
            reader: env::var("EMO_WORKSPACE_PG_READER")?,
        };
        settings.check()?;
        Ok(settings)
    }

    pub fn check(&self) -> Result<()> {
        if !socket_path(&self.socket) || !name(&self.db) || !name(&self.reader) {
            return Err("invalid local connection parameters".into());
        }
        let dir = Path::new(&self.socket);
        private(dir)?;
        let socket = fs::symlink_metadata(dir.join(".s.PGSQL.5432"))?;
        if !socket.file_type().is_socket() || socket.uid() != uid()? {
            return Err("unexpected local socket".into());
        }
        Ok(())
    }

    pub fn params(&self) -> String {
        format!(
            "host={} port=5432 dbname={} user={}",
            self.socket, self.db, self.reader
        )
    }
}

fn outside_build(path: &Path) -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let executable = env::current_exe()?;
    // In a Cargo build the example runs from TARGET/PROFILE/examples/.
    let target = executable
        .parent()
        .filter(|dir| dir.ends_with("examples"))
        .and_then(Path::parent)
        .and_then(Path::parent);
    let explicit = env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
    if path.starts_with(root)
        || target.is_some_and(|t| path.starts_with(t))
        || explicit.is_some_and(|t| t.canonicalize().is_ok_and(|dir| path.starts_with(dir)))
    {
        return Err("workspace or build tree".into());
    }
    for ancestor in path.ancestors() {
        if ancestor.join(".git").try_exists()? || ancestor.join(".rustc_info.json").try_exists()? {
            return Err("workspace or build tree".into());
        }
    }
    Ok(())
}

pub struct Destination<'a> {
    path: &'a Path,
    directory: File,
    name: &'a OsStr,
}

impl<'a> Destination<'a> {
    pub fn new(path: &'a Path) -> Result<Self> {
        let parent = path.parent().ok_or("missing parent")?;
        private(parent)?;
        let name = path.file_name().ok_or("missing filename")?;
        if parent.join(name).as_os_str() != path.as_os_str() {
            return Err("noncanonical destination".into());
        }
        outside_build(parent)?;
        let directory = File::from(rustix::fs::open(
            parent,
            rustix::fs::OFlags::RDONLY
                | rustix::fs::OFlags::DIRECTORY
                | rustix::fs::OFlags::CLOEXEC
                | rustix::fs::OFlags::NOFOLLOW,
            rustix::fs::Mode::empty(),
        )?);
        let output = Self {
            path,
            directory,
            name,
        };
        output.check()?;
        Ok(output)
    }

    fn check(&self) -> Result<()> {
        let opened = self.directory.metadata()?;
        let named = private(self.path.parent().ok_or("missing directory")?)?;
        if opened.dev() != named.dev()
            || opened.ino() != named.ino()
            || !matches!(fs::symlink_metadata(self.path), Err(e) if e.kind() == ErrorKind::NotFound)
        {
            return Err("destination changed or already exists".into());
        }
        Ok(())
    }

    pub fn publish(self, data: &[u8]) -> Result<()> {
        if data.is_empty() || data.len() > MAX_ARCHIVE {
            return Err("invalid output length".into());
        }
        self.check()?;
        // Keep the directory pinned across both file operations. Publish only
        // complete, synced bytes and never replace another name, even in a race.
        let dir = PathBuf::from(format!("/proc/self/fd/{}", self.directory.as_raw_fd()));
        let mut temp = NamedTempFile::new_in(&dir)?;
        let meta = temp.as_file().metadata()?;
        if !meta.is_file()
            || meta.uid() != uid()?
            || meta.nlink() != 1
            || meta.mode() & 0o7777 != 0o600
        {
            return Err("unexpected temporary file attributes".into());
        }
        temp.write_all(data)?;
        temp.as_file().sync_all()?;
        self.check()?;
        temp.persist_noclobber(dir.join(self.name))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn options_or_multiple_hosts_cannot_enter_connection_parameters() {
        assert!(socket_path("/private/test_2/run.1"));
        assert!(name("reader_1"));
        assert!(name(&"r".repeat(63)));
        for v in ["", "localhost", "/tmp host=other", "/a,/b", "/s'", "/a\nb"] {
            assert!(!socket_path(v));
        }
        for v in ["", "0", "db user=x", "reader,owner", "a-b", &"d".repeat(64)] {
            assert!(!name(v));
        }
    }

    fn private_dir() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o700)).unwrap();
        d
    }

    #[test]
    fn publishes_one_private_file_without_overwriting_a_late_arrival() {
        let d = private_dir();
        let path = d.path().join("history");
        let chosen = Destination::new(&path).unwrap();
        let bytes = b"{}\n";
        Destination::new(&path).unwrap().publish(bytes).unwrap();
        assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
        assert!(chosen.publish(b"different").is_err());
        assert!(Destination::new(&path).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn rejects_shared_paths_links_and_workspace_locations() {
        let d = private_dir();
        let parent = d.path();
        let path = parent.join("archive");
        assert!(Destination::new(Path::new("relative")).is_err());
        assert!(outside_build(Path::new(env!("CARGO_MANIFEST_DIR"))).is_err());
        symlink(parent, parent.join("dir")).unwrap();
        symlink(&path, parent.join("dangling")).unwrap();
        for bad in ["dir/file", "dangling", "./file", "file/"] {
            assert!(Destination::new(&parent.join(bad)).is_err());
        }
        assert!(Destination::new(&path).unwrap().publish(&[]).is_err());
        assert!(!path.exists());
        fs::set_permissions(parent, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(Destination::new(&path).is_err());
    }
}
