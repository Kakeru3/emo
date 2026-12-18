//! The live parent and offline reader replay the same ordinary evidence.
//! A native frame can arrive after a receipt. A later frame cannot repair
//! a contradiction with an event already present in the authenticated ledger.
use super::*;
use own::{Cut, Guard, Page, Rx};
#[derive(Debug, Clone, Serialize)]
pub struct Point {
    pub packet: u64,
    pub received: Stamp,
    pub generated: Option<(usize, u64)>,
    pub cut: Cut,
    pub ingested: Stamp,
}

pub fn witness(g: &Guard, l: &native::Ledger, complete: bool) -> Result<()> {
    if let Some((_, entity, at)) = g.login
        && (complete || l.join != 0)
    {
        ensure!(
            l.peer[2] == i64::from(entity) && l.join != 0 && l.join <= at.ms,
            "wrong login connection"
        );
    }
    for (i, t) in g.times.iter().enumerate() {
        if let Some(e) = l.sends.get(i) {
            ensure!(
                e.ms <= t.received.ms
                    && e.age == t.age
                    && e.personal == t.day.is_some()
                    && e.day == t.day.unwrap_or(0),
                "SetTime origin, order or value at receipt {}",
                t.seq
            );
        } else {
            // Periodic generation and attempted sends precede this tick's
            // increment. A personal enqueue can follow a later increment.
            ensure!(
                !complete && l.leave == 0 && (t.day.is_some() || l.age as u64 <= t.age),
                "missing native send at receipt {}",
                t.seq
            );
        }
    }
    if complete {
        ensure!(g.times.len() == l.sends.len(), "unreceived SetTime");
    }
    Ok(())
}

fn coverage(l: &native::Ledger, spawned: Stamp, through: Stamp, complete: bool) -> Result<()> {
    if l.spawn_at != 0 || complete {
        ensure!(
            l.spawn_at != 0 && l.spawn_at <= spawned.ms,
            "native spawn order"
        );
    }
    if l.leave != 0 || complete {
        ensure!(through.ms <= l.leave, "cut beyond native endpoint");
    }
    let sent: BTreeSet<_> = l.sends.iter().filter_map(|s| s.generated).collect();
    ensure!(
        l.generations.iter().enumerate().all(|(i, g)| {
            // A frame may end after generation but before the send. Absence
            // becomes conclusive at the increment, or at the final seal.
            (!complete && l.age < (i as i64 + 1) * 20)
                || g.1 <= spawned.ms
                || through.ms <= g.1
                || sent.contains(g)
        }),
        "missing active periodic send"
    );
    Ok(())
}

pub fn inspect(
    pages: &[Page],
    ingested: &[Stamp],
    pid: u32,
    permit: Stamp,
    end: Option<Stamp>,
    ledger: Option<&native::Ledger>,
) -> Result<Vec<Point>> {
    let complete = end.is_some();
    ensure!(
        pages.len() <= 3 && pages.len() == ingested.len() && (!complete || pages.len() == 3),
        "missing page or disconnect"
    );
    let mut guard = Guard::default();
    let mut points = vec![];
    let mut previous = permit;
    let mut sent = 0;
    let mut prior = (0, 0);
    for (which, page) in pages.iter().enumerate() {
        deadline(permit, ingested.first().copied(), ingested[which])?;
        let spawned = page.spawned;
        range(permit, spawned, 18000)?;
        ensure!(
            page.pid == pid
                && spawned == pages[0].spawned
                && !page.invalid
                && page.sent >= sent
                && (1..=4096).contains(&page.sent),
            "gateway PID, action or trace"
        );
        sent = page.sent;
        for row in &page.records {
            range(previous, row.at, 18000)?;
            previous = row.at;
            ensure!(row.batch > prior.1, "packet sequence or receipt unit");
            guard
                .receive(row)
                .wrap_err_with(|| format!("receipt {}", row.seq))?;
        }
        if let Some(l) = ledger {
            witness(&guard, l, complete && which == 2)?;
        }
        if which == 2 {
            ensure!(page.cut.is_none(), "unregistered extra cut");
        } else {
            let c = page.cut.as_ref().ok_or_else(|| eyre!("missing cut"))?;
            range(previous, c.begin, 18000)?;
            let t = guard.cut(c, spawned, which as u64 + 1, prior.0)?;
            previous = c.end;
            if let Some(l) = ledger {
                coverage(l, spawned, c.end, complete)?;
            }
            let generated = ledger
                .and_then(|l| l.sends.get(guard.times.len() - 1))
                .and_then(|s| s.generated);
            if ledger.is_some() && complete {
                ensure!(generated.is_some(), "missing period generation");
            }
            prior = (guard.seq, c.batch);
            points.push(Point {
                packet: t.seq,
                received: t.received,
                generated,
                cut: c.clone(),
                ingested: ingested[which],
            });
        }
        range(previous, page.archived, 18000)?;
        range(page.archived, ingested[which], 18000)?;
        if let Some(exit) = end {
            range(ingested[which], exit, 18000)?;
        }
        if which > 0 {
            range(ingested[which - 1], ingested[which], 18000)?;
        }
        previous = page.archived;
    }
    Ok(points)
}

pub fn cuts(
    pages: &[Page],
    ingested: &[Stamp],
    pid: u32,
    permit: Stamp,
    exit: Stamp,
    ledger: Option<&native::Ledger>,
) -> Result<[Point; 2]> {
    inspect(pages, ingested, pid, permit, Some(exit), ledger)?
        .try_into()
        .map_err(|_| eyre!("cut count"))
}

pub fn status(line: &str) -> Result<()> {
    ensure!(
        unique::decode::<Value>(line.as_bytes())? == json!({"name":"26.3","protocol":777}),
        "Java 26.3/777 status"
    );
    Ok(())
}

// The ordinary process writes its decoded journal independently of the two
// cuts. It is never read by the player as a source of input.
pub fn journal(dir: &Path) -> PathBuf {
    dir.join("actor/receipts.jsonl")
}
pub fn fault(dir: &Path) -> PathBuf {
    dir.join("actor/aborted.json")
}

pub fn complete_journal(dir: &Path, pages: &[Page]) -> Result<()> {
    let all = rows::<Rx>(&journal(dir))?;
    ensure!(
        !fault(dir).try_exists()?
            && !dir.join("actor/aborted.tmp").try_exists()?
            && all.iter().eq(pages.iter().flat_map(|p| &p.records)),
        "player receipt journal or abort"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exit {
    pub pid: u32,
    pub at: Stamp,
    pub code: Option<i32>,
}

pub fn deadline(permit: Stamp, first: Option<Stamp>, now: Stamp) -> Result<()> {
    range(permit, now, 18000).wrap_err("player deadline")?;
    if let Some(first) = first {
        range(first, now, 12000).wrap_err("actor exit deadline")?;
    }
    Ok(())
}

pub fn present(
    pages: usize,
    ledger: Option<&native::Ledger>,
    exit: Option<Exit>,
    log: &str,
    actor: &str,
) -> Result<()> {
    ensure!(pages < 3, "final page before identity check");
    ensure!(
        ledger.is_none_or(|l| l.leave == 0),
        "native leave before identity check"
    );
    ensure!(
        !log.contains(&format!("{ACTOR} left the game")) && !actor.contains(" was disconnected"),
        "disconnect before identity check"
    );
    ensure!(exit.is_none(), "actor exit before identity check");
    Ok(())
}

pub struct Arrival {
    pub pid: u32,
    pub permit: Stamp,
    pub ingested: Vec<Stamp>,
    pub pages: Vec<Page>,
    packets: Vec<Rx>,
    offset: usize,
    pub guard: Guard,
    pub lines: usize,
    pub verified: usize,
    pub received: usize,
    pub connected: Option<(String, u64)>,
    pub checked: Option<u64>,
    pub exit: Option<Exit>,
    pub log_bytes: (usize, usize),
    failed: bool,
}
impl Arrival {
    pub fn new(pid: u32, permit: Stamp) -> Self {
        Self {
            pid,
            permit,
            ingested: vec![],
            pages: vec![],
            packets: vec![],
            offset: 0,
            guard: Guard::default(),
            lines: 0,
            verified: 0,
            received: 0,
            connected: None,
            checked: None,
            exit: None,
            log_bytes: (0, 0),
            failed: false,
        }
    }
    pub fn poll(&mut self, dir: &Path, ledger: Option<&native::Ledger>) -> Result<()> {
        self.refresh(dir, ledger, Stamp::now)
    }
    pub fn ready(&self) -> bool {
        !self.failed
            && self.verified > 0
            && self.pages.len() < 3
            && self.checked.is_none()
            && self.exit.is_none()
    }
    pub fn progress(&mut self, now: Stamp, log: &str, actor: &str) -> Result<()> {
        ensure!(!self.failed, "rejected arrival cannot resume");
        self.failed = true;
        self.log_bytes = (log.len(), actor.len());
        deadline(self.permit, self.ingested.first().copied(), now)?;
        if self.checked.is_none() {
            present(self.pages.len(), None, self.exit, log, actor)?;
        }
        if let Some(exit) = self.exit {
            ensure!(exit.code == Some(0), "actor failed {exit:?}");
        }
        self.failed = false;
        Ok(())
    }
    pub fn refresh(
        &mut self,
        dir: &Path,
        ledger: Option<&native::Ledger>,
        now: impl Fn() -> Result<Stamp>,
    ) -> Result<()> {
        ensure!(!self.failed, "rejected arrival cannot resume");
        self.failed = true;
        let file = journal(dir);
        let stdout = text(&dir.join("actor.jsonl"))?;
        let finished = stdout
            .split_inclusive('\n')
            .filter(|s| s.ends_with('\n'))
            .take(5)
            .collect::<Vec<_>>();
        ensure!(finished.len() >= self.lines, "actor output truncated");
        // Preserve each complete line even when an earlier one will reject.
        for (i, line) in finished.iter().enumerate().skip(self.lines) {
            let at = now()?;
            self.lines = i + 1;
            if i == 0 {
                status(line)?;
            } else {
                append(&dir.join("arrivals.jsonl"), &(at, hash(line.as_bytes())))?;
                ensure!(i <= 3, "extra actor record");
                self.ingested.push(at);
            }
        }
        if let Some((peer, at)) = &self.connected {
            ensure!(
                self.permit.ms <= *at && self.ingested.first().is_none_or(|s| *at <= s.ms),
                "connection chronology"
            );
            if let Some(l) = ledger {
                ensure!(
                    l.accepts
                        .get(1)
                        .is_none_or(|(_, port)| *peer == format!("127.0.0.1:{port}"))
                        && (l.join == 0 || l.join <= *at)
                        && self.checked.is_none_or(|t| l.leave == 0 || t <= l.leave),
                    "native connection boundary"
                );
            }
        }
        if file.try_exists()? {
            let bytes = raw(&file)?;
            let tail = bytes
                .get(self.offset..)
                .ok_or_else(|| eyre!("receipt journal truncated"))?;
            for line in tail
                .split_inclusive(|b| *b == b'\n')
                .take_while(|s| s.ends_with(b"\n"))
            {
                self.received += 1;
                let row: Rx = unique::decode(line)?;
                range(self.permit, row.at, 18000)?;
                self.guard
                    .receive(&row)
                    .wrap_err_with(|| format!("actor/receipts.jsonl line {}", self.received))?;
                self.packets.push(row);
                self.offset += line.len();
                if let Some(l) = ledger {
                    witness(&self.guard, l, false)?;
                }
            }
        }
        if let Some(l) = ledger {
            witness(&self.guard, l, false)?;
        }
        // Repeat with newly available native evidence even if there is no
        // new page. Multiple lines are checked before control is returned.
        loop {
            if let Some(line) = finished.get(1 + self.pages.len()) {
                self.pages.push(unique::decode(line.as_bytes())?);
            }
            let points = inspect(
                &self.pages,
                &self.ingested[..self.pages.len()],
                self.pid,
                self.permit,
                None,
                ledger,
            )?;
            ensure!(
                self.pages.iter().flat_map(|p| &p.records).eq(self
                    .packets
                    .iter()
                    .take(self.pages.iter().map(|p| p.records.len()).sum())),
                "receipt/page journal mismatch"
            );
            self.verified = points.len();
            if self.pages.len() == self.ingested.len() {
                break;
            }
        }
        if let Some(l) = ledger
            && l.leave != 0
            && self.pages.len() == 3
        {
            witness(&self.guard, l, true)?;
        }
        if fault(dir).try_exists()? {
            bail!("player abort recorded");
        }
        if self.checked.is_none() {
            present(self.pages.len(), ledger, self.exit, "", "")?;
        }
        self.failed = false;
        Ok(())
    }

    pub fn ended(&self, dir: &Path) -> Result<bool> {
        if self.pages.len() != 3 {
            return Ok(false);
        }
        complete_journal(dir, &self.pages)?;
        ensure!(
            text(&dir.join("actor.jsonl"))?.ends_with('\n'),
            "truncated actor line"
        );
        Ok(true)
    }
}
