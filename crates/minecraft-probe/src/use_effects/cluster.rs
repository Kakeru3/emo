const POSTGRES: &str = "41bc8eaf07249db0a36e251156bdc4005bfab851136c961c059c75a80bbfc2b8";
const INITDB: &str = "22b78c771ec5a3654b7f5ad9ab16f85e3dc3d562013a7f2ed7024f3ee789c1d1";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Identity {
    pub(super) bin: PathBuf,
    system: String,
    version: i32,
    pub(super) started_us: i64,
    pub(super) configs: Vec<String>,
    pub(super) process: Process,
    read_only: bool,
}

impl Identity {
    pub fn check(&self, owner: &Process) -> Result<()> {
        self.process.child_of(owner, POSTGRES)?;
        ensure!(
            self.version / 10000 == 17 && !self.read_only && self.system.parse::<u64>()? > 0,
            "original PostgreSQL identity"
        );
        Ok(())
    }
}

pub(super) struct Cluster {
    process: Owned,
    _socket: File,
    pub identity: Identity,
    pub dsn: String,
}

fn configs(root: &Path) -> Result<Vec<String>> {
    [
        "PG_VERSION",
        "postgresql.conf",
        "postgresql.auto.conf",
        "pg_hba.conf",
        "pg_ident.conf",
    ]
    .iter()
    .map(|name| digest(&root.join(name)))
    .collect()
}

impl Cluster {
    pub fn start(root: &Path, old: Option<&Identity>) -> Result<Self> {
        let cold = old.is_some();
        let bin = match old {
            Some(id) => id.bin.clone(),
            None => PathBuf::from(std::env::var("EMO_PG17_BIN")?).canonicalize()?,
        };
        ensure!(
            digest(&bin.join("postgres"))? == POSTGRES && digest(&bin.join("initdb"))? == INITDB,
            "unregistered PG17"
        );
        let data = root.join("pg");
        let dir = root.join("pg-socket");
        if !cold {
            ensure!(!data.try_exists()?, "prior PostgreSQL");
            mkdir(&dir)?;
            let out = File::create_new(root.join("initdb.log"))?;
            let mut cmd = Owned::command(&bin.join("initdb"), root);
            cmd.arg("-D")
                .arg(&data)
                .args([
                    "--no-locale",
                    "--encoding=UTF8",
                    "--auth-local=trust",
                    "--auth-host=reject",
                    "-U",
                    "resident",
                ])
                .stdout(out.try_clone()?)
                .stderr(out);
            Owned::launch(&mut cmd, None)?.wait(60)?;
        }
        machine::private(&data)?;
        machine::private(&dir)?;
        ensure!(
            fs::read_to_string(data.join("PG_VERSION"))? == "17\n"
                && fs::read_dir(&dir)?.next().is_none(),
            "stale PG socket"
        );
        let configs = configs(&data)?;
        if let Some(id) = old {
            ensure!(configs == id.configs, "PG configuration changed")
        }
        // socket_path must fit sockaddr_un even on deeply nested SSD mounts.
        let socket = File::open(&dir)?;
        let short = format!("/proc/{}/fd/{}", std::process::id(), socket.as_raw_fd());
        let mut cmd = Owned::command(&bin.join("postgres"), root);
        cmd.arg("-D").arg(&data).args([
            "-h",
            "",
            "-k",
            &short,
            "-p",
            "5432",
            "-c",
            "unix_socket_permissions=0700",
            "-c",
            "fsync=on",
            "-c",
            "synchronous_commit=on",
            "-c",
            "log_statement=none",
            "-c",
            "statement_timeout=5000",
            "-c",
            "lock_timeout=1500",
        ]);
        if cold {
            cmd.args(["-c", "default_transaction_read_only=on"]);
        } else {
            cmd.stderr(File::create_new(root.join("postgres.log"))?);
        }
        let mut process = Owned::launch(&mut cmd, None)?;
        let dsn = format!("host={short} port=5432 dbname=postgres user=resident connect_timeout=2");
        let limit = Instant::now() + Duration::from_secs(25);
        let mut client = loop {
            process.alive()?;
            if let Ok(c) = Client::connect(&dsn, NoTls) {
                break c;
            }
            ensure!(Instant::now() < limit, "postgres startup");
            sleep(Duration::from_millis(40));
        };
        let row = client.query_one(
            "SELECT (pg_control_system()).system_identifier::text,
            (extract(epoch FROM pg_postmaster_start_time())*1000000)::bigint,
            current_setting('server_version_num')::int, current_setting('listen_addresses'),
            current_setting('transaction_read_only'), current_setting('fsync'),
            current_setting('synchronous_commit'),current_setting('unix_socket_directories'),
            current_setting('data_directory'),inet_server_addr() IS NULL",
            &[],
        )?;
        let identity = Identity {
            bin,
            system: row.get(0),
            version: row.get(2),
            started_us: row.get(1),
            configs,
            process: Process::read(process.0.id())?,
            read_only: cold,
        };
        ensure!(
            identity.process.exe == POSTGRES
                && identity.version / 10000 == 17
                && row.get::<_, String>(3).is_empty()
                && row.get::<_, String>(4) == if cold { "on" } else { "off" }
                && row.get::<_, String>(5) == "on"
                && row.get::<_, String>(6) == "on"
                && row.get::<_, String>(7) == short
                && Path::new(row.get::<_, &str>(8)) == data
                && row.get::<_, bool>(9),
            "unsafe PostgreSQL"
        );
        if let Some(prior) = old {
            ensure!(
                prior.system == identity.system
                    && prior.version == identity.version
                    && prior.started_us < identity.started_us
                    && prior.process != identity.process,
                "different cold storage"
            );
        } else {
            Store::connect(&dsn)?.init()?;
        }
        Ok(Self {
            process,
            _socket: socket,
            dsn,
            identity,
        })
    }
    pub fn stop(mut self) -> Result<()> {
        self.process.alive()?;
        ensure!(
            unsafe { libc::kill(self.process.0.id() as i32, libc::SIGINT) } == 0,
            "postgres stop"
        );
        self.process.wait(25)
    }
}
impl Drop for Cluster {
    fn drop(&mut self) {
        if self.process.alive().is_ok() {
            unsafe {
                libc::kill(self.process.0.id() as i32, libc::SIGINT);
            }
            let _ = self.process.wait(8);
        }
    }
}
