use crate::{
    Result,
    state::{Database, Spec, connect},
};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    os::unix::{fs::OpenOptionsExt, process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

pub struct Observer {
    child: Child,
    pub address: SocketAddr,
    pub sha256: String,
}
impl Observer {
    pub fn spawn(s: &Spec, db: &Database, url: &str, dir: &Path, genesis: &str) -> Result<Self> {
        let (mut reader, identity) = connect(url)?;
        if &identity != db {
            return Err("observer is connected to another database".into());
        }
        let allowed:bool=reader.query_one("SELECT session_user=current_user AND NOT (SELECT rolsuper OR rolcreaterole OR rolcreatedb OR rolreplication FROM pg_roles WHERE rolname=session_user) AND NOT EXISTS(SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname IN('emo_store','emo_reference_world','emo_local_runner') AND c.relkind='r' AND (has_table_privilege(current_user,c.oid,'INSERT,UPDATE,DELETE,TRUNCATE') OR pg_has_role(session_user,c.relowner,'SET')))",&[])?.get(0);
        if !allowed {
            return Err("supply a separate SELECT-only observer role".into());
        }
        let binary = std::env::current_exe()?.with_file_name("emo-observer");
        let mut hash = Sha256::new();
        std::io::copy(&mut File::open(&binary)?, &mut hash)?;
        let mut cmd = Command::new(binary);
        cmd.env_clear()
            .env("EMO_DATABASE_URL", url)
            .args(["--agent", &s.agent, "--branch", &s.branch, "--port", "0"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(
                OpenOptions::new()
                    .create(true)
                    .append(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(dir.join("observer.log"))?,
            );
        // Only the observer child receives the three optional scoped profile fields.
        for key in [
            "EMO_REFLECTION_READER",
            "EMO_REFLECTION_PASSWORD",
            "EMO_REFLECTION_RUN",
        ] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let parent = std::process::id();
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0
                    || libc::getppid() as u32 != parent
                {
                    return Err(std::io::Error::other("observer supervisor unavailable"));
                }
                Ok(())
            });
        }
        let mut guard = Self {
            child: cmd.spawn()?,
            address: "127.0.0.1:0".parse()?,
            sha256: hex::encode(hash.finalize()),
        };
        let out = guard.child.stdout.take().ok_or("observer output missing")?;
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(out).take(256).read_line(&mut line);
            let _ = tx.send(line);
        });
        let addr = rx.recv_timeout(Duration::from_secs(10))?;
        guard.address = addr
            .trim()
            .strip_prefix("http://")
            .ok_or("observer startup failed")?
            .parse()?;
        if !guard.address.ip().is_loopback() || guard.address.port() == 0 {
            return Err("invalid observer listener".into());
        }
        // Verify the actual scoped HTTP route and its source frame before advertising it.
        let mut sock = TcpStream::connect_timeout(&guard.address, Duration::from_secs(2))?;
        sock.set_read_timeout(Some(Duration::from_secs(3)))?;
        write!(
            sock,
            "GET /export/state/1 HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )?;
        let mut response = String::new();
        sock.take(1 << 20).read_to_string(&mut response)?;
        if !response.starts_with("HTTP/1.0 200") && !response.starts_with("HTTP/1.1 200")
            || response
                .split_once("\r\n\r\n")
                .is_none_or(|(_, body)| hex::encode(Sha256::digest(body.as_bytes())) != genesis)
        {
            return Err(
                "observer did not serve the verified genesis frame (check SELECT grants)".into(),
            );
        }
        Ok(guard)
    }
    pub fn alive(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_some() {
            return Err("observer exited".into());
        }
        Ok(())
    }
}
impl Drop for Observer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
