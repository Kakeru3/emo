use crate::{
    wire::{
        CancelAck, TaskCancel,
        worker_server::{Worker, WorkerServer},
    },
    *,
};
use language_worker::{OUTPUT, RESULT, TASK, inference::Backend};
use rustls_pki_types::{CertificateDer, pem::PemObject};
use serde_json::json;
use std::{
    collections::BTreeMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;
use tonic::{
    Response,
    transport::{Server, ServerTlsConfig},
};

type Terminal = std::result::Result<(Envelope, u64), Status>;
type Key = (String, String);
struct Attempt {
    last_sim_ms: u64,
    digest: String,
    deadline: Instant,
    cancel: Arc<AtomicBool>,
    result: watch::Receiver<Option<Terminal>>,
}
#[derive(Default)]
struct Book {
    attempts: BTreeMap<Key, Attempt>,
    tombstones: BTreeMap<Key, u64>,
    cancels: BTreeMap<String, (TaskCancel, CancelAck)>,
}
struct Settings {
    input: PathBuf,
    blobs: PathBuf,
    exe: PathBuf,
    model: PathBuf,
    cert: Vec<u8>,
    agent: String,
    branch: String,
    boot: String,
    contracts: Contracts,
}
#[derive(Clone)]
struct Service {
    settings: Arc<Settings>,
    book: Arc<Mutex<Book>>,
}
impl Service {
    fn auth<T>(&self, r: &Request<T>) -> std::result::Result<(), Status> {
        let certs = r
            .peer_certs()
            .ok_or_else(|| Status::unauthenticated("verified client certificate required"))?;
        if !certs
            .first()
            .is_some_and(|c| c.as_ref() == self.settings.cert)
        {
            return Err(Status::permission_denied(
                "certificate has no coordinator role for this worker",
            ));
        }
        Ok(())
    }
    fn control(&self) -> std::result::Result<Control, Status> {
        let c = validated_control(&self.settings.contracts, &self.settings.input)
            .map_err(|e| Status::failed_precondition(e.to_string()))?;
        if c.identity["agent_id"] != self.settings.agent
            || c.identity["branch_id"] != self.settings.branch
        {
            return Err(Status::permission_denied(
                "coordinator record outside bound scope",
            ));
        }
        Ok(c)
    }
    async fn perform(
        &self,
        job: Job,
        admitted: Control,
        deadline: Instant,
        cancel: Arc<AtomicBool>,
    ) -> Terminal {
        let temp = tempfile::tempdir().map_err(|e| Status::internal(e.to_string()))?;
        let path = temp.path().join("attempt-control.json");
        // Watch the actual coordinator bytes across atomic replacements. R3
        // validates every read and retains its last validated logical clock.
        // A worker deadline or Cancel can override only this private alias.
        let source = fs::canonicalize(&self.settings.input)
            .map_err(|e| Status::internal(e.to_string()))?
            .join("control.json");
        std::os::unix::fs::symlink(source, &path).map_err(|e| Status::internal(e.to_string()))?;
        let mut stop_written = false;
        let settings = self.settings.clone();
        let control = path.clone();
        let initial_control = admitted.clone();
        let mut task = tokio::task::spawn_blocking(move || {
            Backend {
                executable: settings.exe.clone(),
                model: settings.model.clone(),
                control,
            }
            .run_with_clock(&settings.contracts, &job, Some(&initial_control))
            .map_err(err)
        });
        let mut failure = None;
        let (outcome, backend_clock) = loop {
            tokio::select! {v=&mut task=>break v.map_err(|_|Status::internal("inference thread terminated"))?.map_err(Status::internal)?,
                _=tokio::time::sleep(Duration::from_millis(10))=>{
                    if Instant::now()>=deadline { failure=Some(Status::deadline_exceeded("original attempt deadline elapsed")); }
                    if !stop_written && (cancel.load(Ordering::Acquire) || failure.is_some()) {
                        let mut latest=self.control().unwrap_or_else(|_|admitted.clone());
                        latest.cancelled=true;
                        let stop=serde_json::to_vec(&latest).map_err(invalid)?;
                        match atomic_write(&path,&stop) {
                            Ok(())=>stop_written=true,
                            Err(e)=>{let _=fs::remove_file(&path);failure=Some(Status::internal(e.to_string()));}
                        }
                    }
                }
            }
        };
        if let Some(e) = failure {
            return Err(e);
        }
        if Instant::now() >= deadline {
            return Err(Status::deadline_exceeded(
                "original attempt deadline elapsed",
            ));
        }
        let result = &outcome["worker_result"];
        if result["status"] != "proposed" {
            emit(
                json!({"event":"worker_result_without_proposal","task":result["task_id"],"attempt":result["attempt_id"],"reason":result["error_code"]}),
            );
        }
        if result["status"] == "proposed" {
            if cancel.load(Ordering::Acquire) {
                return Err(Status::cancelled("cancelled before publication"));
            }
            let bytes = outcome["candidate_utf8_json"]
                .as_str()
                .ok_or_else(|| Status::internal("missing candidate"))?
                .as_bytes();
            let digest = sha256(bytes);
            let r = &result["outputs"][0];
            if r["digest"] != digest || safe_integer(&r["byte_length"]) != Some(bytes.len() as u64)
            {
                return Err(Status::data_loss("candidate reference mismatch"));
            }
            let candidate = self
                .settings
                .contracts
                .validate_record(OUTPUT, bytes)
                .map_err(invalid)?;
            let created = proposal_clock(result, &candidate).map_err(invalid)?;
            if created < admitted.sim_ms {
                return Err(Status::failed_precondition(
                    "logical_clock_regression during generation",
                ));
            }
            atomic_write(
                &artifact_path(&self.settings.blobs, &digest).map_err(invalid)?,
                bytes,
            )
            .map_err(|e| Status::internal(e.to_string()))?;
        }
        envelope(
            &self.settings.contracts,
            RESULT,
            serde_json::to_vec(result).map_err(invalid)?,
        )
        .map(|envelope| (envelope, backend_clock))
        .map_err(invalid)
    }
    async fn execute_inner(
        &self,
        r: Request<Envelope>,
    ) -> std::result::Result<Response<Envelope>, Status> {
        self.auth(&r)?;
        let start = Instant::now();
        let remaining = rpc_budget(&r)?;
        let raw = r.into_inner();
        let task = self
            .settings
            .contracts
            .verify_envelope(TASK, &raw)
            .map_err(invalid)?;
        let key = (
            task["task_id"].as_str().unwrap().to_string(),
            task["attempt_id"].as_str().unwrap().to_string(),
        );
        let job = prepare(
            &self.settings.contracts,
            &self.settings.input,
            &raw.payload_utf8_json,
        )
        .map_err(invalid)?;
        let live = self.control()?;
        job.check(&live)
            .map_err(|e| Status::failed_precondition(e.to_string()))?;
        let deadline = start + remaining.min(Duration::from_millis(job.budget_ms()));
        let (mut result, end, admission_regressed) = {
            let mut b = self.book.lock().unwrap();
            if b.tombstones.contains_key(&key) {
                return Err(Status::cancelled("attempt cancelled"));
            }
            if let Some(prior) = b.attempts.get_mut(&key) {
                if prior.digest != raw.payload_sha256 {
                    return Err(Status::already_exists(
                        "attempt ID reused with different bytes",
                    ));
                }
                if let Some(Ok((_, backend_clock))) = prior.result.borrow().as_ref() {
                    prior.last_sim_ms = prior.last_sim_ms.max(*backend_clock);
                }
                let regressed = live.sim_ms < prior.last_sim_ms;
                prior.last_sim_ms = prior.last_sim_ms.max(live.sim_ms);
                (
                    prior.result.clone(),
                    deadline.min(prior.deadline),
                    regressed,
                )
            } else {
                if Instant::now() >= deadline {
                    return Err(Status::deadline_exceeded("no original budget remaining"));
                }
                if b.attempts.values().any(|a| a.result.borrow().is_none()) {
                    return Err(Status::resource_exhausted("language slot occupied"));
                }
                let (tx, rx) = watch::channel(None);
                let cancel = Arc::new(AtomicBool::new(false));
                b.attempts.insert(
                    key.clone(),
                    Attempt {
                        last_sim_ms: live.sim_ms,
                        digest: raw.payload_sha256.clone(),
                        deadline,
                        cancel: cancel.clone(),
                        result: rx.clone(),
                    },
                );
                let service = self.clone();
                emit(
                    json!({"event":"execute_started","task":key.0,"attempt":key.1,"payload_sha256":raw.payload_sha256}),
                );
                tokio::spawn(async move {
                    let res = service.perform(job, live, deadline, cancel).await;
                    tx.send_replace(Some(res));
                });
                (rx, deadline, false)
            }
        };
        let (v, backend_clock) =
            tokio::time::timeout_at(end.into(), result.wait_for(Option::is_some))
                .await
                .map_err(|_| Status::deadline_exceeded("attempt elapsed"))?
                .map_err(|_| Status::internal("worker terminated"))?
                .clone()
                .unwrap()?;
        let payload = self
            .settings
            .contracts
            .verify_envelope(RESULT, &v)
            .map_err(invalid)?;
        if payload["status"] == "proposed" {
            if admission_regressed {
                return Err(Status::failed_precondition(
                    "logical_clock_regression at cached admission",
                ));
            }
            let created = safe_integer(&payload["provenance"]["created_sim_time_ms"])
                .ok_or_else(|| invalid("missing result creation clock"))?;
            let job = prepare(
                &self.settings.contracts,
                &self.settings.input,
                &raw.payload_utf8_json,
            )
            .map_err(invalid)?;
            let live = self.control()?;
            job.check(&live)
                .map_err(|e| Status::failed_precondition(e.to_string()))?;
            let mut book = self.book.lock().unwrap();
            if book.tombstones.contains_key(&key) {
                return Err(Status::cancelled("cancelled at publication"));
            }
            let attempt = book
                .attempts
                .get_mut(&key)
                .ok_or_else(|| Status::internal("lost attempt"))?;
            check_publication_time(created, attempt.last_sim_ms.max(backend_clock), live.sim_ms)
                .map_err(|e| Status::failed_precondition(e.to_string()))?;
            attempt.last_sim_ms = live.sim_ms;
        }
        if Instant::now() >= end {
            return Err(Status::deadline_exceeded("attempt elapsed at publication"));
        }
        Ok(Response::new(v))
    }
    fn cancel_inner(
        &self,
        r: Request<TaskCancel>,
    ) -> std::result::Result<Response<CancelAck>, Status> {
        self.auth(&r)?;
        let start = Instant::now();
        let remaining = rpc_budget(&r)?;
        if remaining.is_zero() {
            return Err(Status::deadline_exceeded("cancel deadline elapsed"));
        }
        let req = r.into_inner();
        let live = self.control()?;
        let scope = req.scope.as_ref().ok_or_else(|| invalid("missing scope"))?;
        let fence = req
            .caller_fence
            .as_ref()
            .ok_or_else(|| invalid("missing epoch fence"))?;
        if scope.agent_id != self.settings.agent || scope.branch_id != self.settings.branch {
            return Err(Status::permission_denied("out of scope"));
        }
        if [fence.writer_epoch, fence.embodiment_epoch, fence.goal_epoch]
            .into_iter()
            .any(|epoch| epoch.is_none_or(|n| n > 9_007_199_254_740_991))
        {
            return Err(invalid("caller epochs out of range"));
        }
        if req.task_id != live.task_id
            || req.attempt_id != live.attempt_id
            || fence.writer_epoch.is_none()
            || fence.writer_epoch != safe_integer(&live.state["writer_epoch"])
            || fence.embodiment_epoch != Some(live.embodiment_epoch)
            || fence.goal_epoch != Some(live.goal_epoch)
        {
            return Err(Status::failed_precondition(
                "incorrect caller fence or attempt",
            ));
        }
        if !valid_id(&req.request_id) {
            return Err(invalid("invalid request ID"));
        }
        let g = req
            .cancellation_generation
            .ok_or_else(|| invalid("missing generation"))?;
        let mut b = self.book.lock().unwrap();
        if let Some((saved, ack)) = b.cancels.get(&req.request_id) {
            return if saved == &req {
                Ok(Response::new(ack.clone()))
            } else {
                Err(Status::already_exists("cancel ID conflict"))
            };
        }
        let bytes = bounded_task(&self.settings.input)?;
        if live.task_sha256 != sha256(&bytes) {
            return Err(Status::failed_precondition("cancel target digest mismatch"));
        }
        let immutable = self
            .settings
            .contracts
            .validate_record(TASK, &bytes)
            .map_err(invalid)?;
        if immutable["task_id"] != req.task_id
            || immutable["attempt_id"] != req.attempt_id
            || immutable["identity"] != live.identity
            || g != live.cancellation_generation
            || g <= safe_integer(&immutable["cancellation_generation"])
                .ok_or_else(|| invalid("invalid generation"))?
            || g > 9_007_199_254_740_991
        {
            return Err(Status::failed_precondition(
                "cancel generation not advanced by coordinator",
            ));
        }
        let key = (req.task_id.clone(), req.attempt_id.clone());
        if b.tombstones.get(&key).is_some_and(|old| *old > g) {
            return Err(Status::failed_precondition("generation regression"));
        }
        if start.elapsed() >= remaining {
            return Err(Status::deadline_exceeded("cancel deadline elapsed"));
        }
        let disposition = match b.attempts.get(&key) {
            None => 3,
            Some(a) if a.result.borrow().is_some() => 2,
            Some(a) => {
                a.cancel.store(true, Ordering::Release);
                1
            }
        };
        b.tombstones.insert(key, g);
        let ack = CancelAck {
            request_id: req.request_id.clone(),
            task_id: req.task_id.clone(),
            attempt_id: req.attempt_id.clone(),
            cancellation_generation: Some(g),
            disposition,
            worker_boot_id: self.settings.boot.clone(),
        };
        b.cancels.insert(req.request_id.clone(), (req, ack.clone()));
        Ok(Response::new(ack))
    }
}
fn bounded_task(root: &Path) -> std::result::Result<Vec<u8>, Status> {
    language_worker::inference::bounded(&root.join("task.json")).map_err(invalid)
}
#[tonic::async_trait]
impl Worker for Service {
    async fn execute(
        &self,
        r: Request<Envelope>,
    ) -> std::result::Result<Response<Envelope>, Status> {
        let result = self.execute_inner(r).await;
        if let Err(e) = &result {
            emit(
                json!({"event":"execute_rejected","reason":e.message(),"code":format!("{:?}",e.code())}),
            );
        }
        result
    }
    async fn cancel(
        &self,
        r: Request<TaskCancel>,
    ) -> std::result::Result<Response<CancelAck>, Status> {
        let result = self.cancel_inner(r);
        if let Err(e) = &result {
            emit(json!({"event":"cancel_rejected","reason":e.message()}));
        }
        result
    }
}

pub async fn serve(
    address: SocketAddr,
    keys: &Path,
    input: &Path,
    blobs: &Path,
    exe: &Path,
    model: &Path,
) -> Result<()> {
    Launch {
        listen: address,
        keys: keys.into(),
        inputs: input.into(),
        blobs: blobs.into(),
        llama_completion: exe.into(),
        model: model.into(),
    }
    .run(None, |_| Ok(()))
    .await
}

#[derive(clap::Args)]
pub struct Launch {
    #[arg(long)]
    pub listen: SocketAddr,
    #[arg(long)]
    pub keys: PathBuf,
    #[arg(long)]
    pub inputs: PathBuf,
    #[arg(long)]
    pub blobs: PathBuf,
    #[arg(long)]
    pub llama_completion: PathBuf,
    #[arg(long)]
    pub model: PathBuf,
}

impl Launch {
    pub async fn guarded(
        self,
        login: guard::Login,
        probe: impl FnOnce(&mut postgres::Client) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.run(Some(login), probe).await
    }

    async fn run(
        self,
        login: Option<guard::Login>,
        probe: impl FnOnce(&mut postgres::Client) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let Self {
            listen: address,
            keys,
            inputs: input,
            blobs,
            llama_completion: exe,
            model,
        } = &self;
        if !address.ip().is_loopback() {
            return Err("single-host worker requires loopback".into());
        }
        let contracts = Contracts::new()?;
        let c = validated_control(&contracts, input)?;
        let settings = Settings {
            input: input.into(),
            blobs: blobs.into(),
            exe: exe.into(),
            model: model.into(),
            cert: CertificateDer::from_pem_file(keys.join("coordinator.pem"))?.to_vec(),
            agent: c.identity["agent_id"]
                .as_str()
                .ok_or("missing agent")?
                .into(),
            branch: c.identity["branch_id"]
                .as_str()
                .ok_or("missing branch")?
                .into(),
            boot: format!(
                "worker.{}.{}",
                std::process::id(),
                SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos()
            ),
            contracts,
        };
        // Verify the exact same PEM that is passed to the TLS listener.
        let server_cert = fs::read(keys.join("worker.pem"))?;
        if let Some(login) = login {
            let leaf = CertificateDer::from_pem_slice(&server_cert)?;
            guard::admit(
                login,
                guard::Binding {
                    leaf: sha256(leaf.as_ref()),
                    agent: settings.agent.clone(),
                    branch: settings.branch.clone(),
                },
                probe,
            )
            .await?;
        }
        fs::create_dir_all(blobs)?;
        let ca = Certificate::from_pem(fs::read(keys.join("ca.pem"))?);
        let identity = Identity::from_pem(server_cert, fs::read(keys.join("worker.key"))?);
        let listener = tokio::net::TcpListener::bind(address).await?;
        println!("listening {}", listener.local_addr()?);
        Server::builder()
            .tls_config(ServerTlsConfig::new().identity(identity).client_ca_root(ca))?
            .add_service(
                WorkerServer::new(Service {
                    settings: Arc::new(settings),
                    book: Default::default(),
                })
                .max_decoding_message_size(emo_contracts::MAX_ENVELOPE_BYTES)
                .max_encoding_message_size(emo_contracts::MAX_ENVELOPE_BYTES),
            )
            .serve_with_incoming(tokio_stream::wrappers::TcpListenerStream::new(listener))
            .await?;
        Ok(())
    }
}
