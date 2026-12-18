//! An ordinary owner's append-only receipt journal. No parent input or
//! native witness is available here. This survives cancellation of the task
//! awaiting spawn, either cut, disconnect or client shutdown.
use super::*;
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering::SeqCst},
    },
};
use tokio::sync::Notify;

struct Journal {
    dir: PathBuf,
    stream: File,
    bytes: AtomicU64,
    processed: AtomicU64,
    through: AtomicU64,
    published: AtomicU64,
    spawned: OnceLock<Stamp>,
    failed: OnceLock<String>,
    signal: Notify,
}

#[derive(Clone)]
pub(crate) struct Recording(Arc<Journal>);

impl Recording {
    pub fn new(dir: &Path) -> Result<Self> {
        Ok(Self(Arc::new(Journal {
            dir: dir.to_owned(),
            stream: File::create_new(dir.join("receipts.jsonl"))?,
            bytes: AtomicU64::new(0),
            processed: AtomicU64::new(0),
            through: AtomicU64::new(0),
            published: AtomicU64::new(0),
            spawned: OnceLock::new(),
            failed: OnceLock::new(),
            signal: Notify::new(),
        })))
    }
    pub fn spawn(&self, at: Stamp) {
        let _ = self.0.spawned.set(at);
    }
    pub fn note(&self, row: &Rx) -> Result<()> {
        self.0.processed.store(row.seq, SeqCst);
        let mut line = serde_json::to_vec(row)?;
        line.push(b'\n');
        let n = self.0.bytes.fetch_add(line.len() as u64, SeqCst);
        if row.seq > 4096 || n + line.len() as u64 > 16 * 1024 * 1024 {
            if let Ok(mut f) = File::create_new(self.0.dir.join("over-limit.json")) {
                f.write_all(&line)?;
            }
            return Err(eyre!("receipt bound at {}", row.seq));
        }
        (&self.0.stream).write_all(&line)?;
        Ok(())
    }
    pub fn valid(&self, seq: u64) {
        self.0.through.store(seq, SeqCst);
    }
    pub fn ok(&self) -> Result<()> {
        if let Some(reason) = self.0.failed.get() {
            return Err(eyre!("{reason}"));
        }
        Ok(())
    }
    pub fn fail(&self, why: &str, cut: Option<&Cut>) {
        if self.0.failed.set(why.to_owned()).is_ok() {
            let preserve = || -> Result<()> {
                let fault = Aborted {
                    at: Stamp::now()?,
                    pid: std::process::id(),
                    cause: why.to_owned(),
                    processed: Some(self.0.processed.load(SeqCst)),
                    spawned: self.0.spawned.get().copied(),
                    through: self.0.through.load(SeqCst),
                    published: self.0.published.load(SeqCst),
                    rejected_cut: cut.cloned(),
                };
                let bytes = serde_json::to_vec(&fault)?;
                let pending = self.0.dir.join("aborted.tmp");
                File::create_new(&pending)?.write_all(&bytes)?;
                // The parent can begin cleanup as soon as it sees the
                // final name. Publish only after closing the complete file.
                std::fs::rename(pending, self.0.dir.join("aborted.json"))?;
                Ok(())
            };
            if let Err(e) = preserve() {
                eprintln!("could not preserve abort: {e:#}");
            }
            self.0.signal.notify_one();
        }
    }
    pub fn publish(&self, page: &Page, write: impl FnOnce(&Page) -> Result<()>) -> Result<()> {
        self.ok()?;
        write(page)?;
        if let Some(c) = &page.cut {
            self.0.published.store(c.watermark, SeqCst);
        }
        Ok(())
    }
    pub async fn samples(
        &self,
        mut take: impl AsyncFnMut(u64, usize) -> Result<Page>,
        mut emit: impl FnMut(&Page) -> Result<()>,
    ) -> Result<usize> {
        let mut from = 0;
        for index in 1..=2 {
            self.ok()?;
            let page = take(index, from).await?;
            self.publish(&page, &mut emit)?;
            from += page.records.len();
        }
        Ok(from)
    }
    pub async fn drive(
        &self,
        limit: Duration,
        controller: impl Future<Output = Result<()>>,
        client: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let result = tokio::select! {
            biased;
            _=self.0.signal.notified()=>self.ok(),
            outcome=timeout(limit,controller)=>outcome.unwrap_or_else(|_|Err(eyre!("controller timeout"))),
            outcome=client=>outcome,
        };
        if let Err(e) = &result {
            self.fail(&format!("{e:#}"), None);
        }
        self.ok()?;
        result
    }
}
