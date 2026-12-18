//! One timeline shared by the two crates. Bind the objects before publication
//! and retain their allocation identities with Weak handles in the caller.
//! Nothing here takes a game lock, waits for the reader or performs I/O.
#![cfg_attr(test, allow(dead_code))]

use std::cell::Cell;
#[cfg(test)]
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};

const MAX_ROWS: usize = 4096;
const MAX_LOGINS: usize = 8;
const MAX_OPEN: usize = 128;
const WIDTH: usize = 22;
const SLOT: &str = "slot";
const EAT: &str = "eat";
type Clock = fn() -> Option<u64>;
const IDLE: u64 = u64::MAX;

static JOURNAL: Journal = Journal::new();
struct Journal {
    owners: [OnceLock<Owner>; MAX_LOGINS],
    lifecycle: Mutex<()>,
    clock: OnceLock<Clock>,
    ordinal: AtomicU64,
    highest_ms: AtomicU64,
    open: AtomicUsize,
    writes: AtomicUsize,
    pending: AtomicU64,
    sealed: AtomicBool,
    failure: AtomicU32,
    reported: AtomicBool,
}

pub fn fail(reason: u32) {
    JOURNAL.fail(reason);
}

pub fn failure() -> u32 {
    JOURNAL.failure.load(SeqCst)
}

pub fn valid() -> bool {
    failure() == 0
}

pub fn address<T>(object: &T) -> usize {
    std::ptr::from_ref(object).addr()
}

struct Owner {
    addresses: [usize; 4],
    connection: u64,
    visitor: bool,
    book: Mutex<Book>,
    fifo: Mutex<Option<u64>>,
}

fn owner(address: usize) -> Option<&'static Owner> {
    JOURNAL.owner(address)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Traffic {
    Marker,
    Use,
    Action,
    Other,
}
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Delivery {
    Idle,
    Route(u64),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub o: u64,
    pub ms: u64,
}

#[derive(Copy, Clone, Debug)]
pub struct Row {
    pub connection: u64,
    pub generation: u64,
    pub site: &'static str,
    pub first: Mark,
    pub last: Mark,
    pub values: [i64; WIDTH],
    pub len: usize,
}

struct Book {
    latest: Mark,
    started: u64,
    finished: u64,
    actor: Option<u64>,
    open: [Option<(u64, Mark)>; MAX_OPEN],
    rows: Vec<Row>,
    sealed: bool,
}

impl Book {
    fn new() -> Self {
        Self {
            latest: Mark { o: 0, ms: 0 },
            started: 0,
            finished: 0,
            actor: None,
            open: [None; MAX_OPEN],
            rows: Vec::with_capacity(MAX_ROWS),
            sealed: false,
        }
    }

    fn mark(&mut self, now: Mark) -> Option<Mark> {
        (!self.sealed && now.ms >= self.latest.ms && now.o > self.latest.o).then_some(())?;
        self.latest = now;
        Some(self.latest)
    }

    fn join(&mut self, conn: u64, now: Mark) -> Option<Mark> {
        (self.actor.is_none() && self.latest.o == 0).then_some(())?;
        self.actor = Some(conn);
        self.mark(now)
    }

    fn leave(&mut self, conn: u64, now: Mark) -> Option<Mark> {
        (!self.open.iter().flatten().any(|(id, _)| *id == conn)).then_some(())?;
        (self.actor == Some(conn)).then_some(())?;
        self.actor = None;
        self.mark(now)
    }

    fn begin(&mut self, conn: u64, site: &'static str, line: i64, now: Mark) -> Option<Row> {
        (self.actor == Some(conn)).then_some(())?;
        self.started = self.started.checked_add(1)?;
        let first = self.mark(now)?;
        *self.open.iter_mut().find(|id| id.is_none())? = Some((conn, first));
        let mut values = [0; WIDTH];
        values[0] = line;
        Some(Row {
            connection: conn,
            site,
            first,
            last: first,
            values,
            len: 1,
            generation: 0,
        })
    }

    fn close(&mut self, mut row: Row, written: bool, now: Mark) -> Option<Row> {
        (self.actor == Some(row.connection)).then_some(())?;
        *self
            .open
            .iter_mut()
            .find(|id| **id == Some((row.connection, row.first)))? = None;
        row.last = self.mark(now)?;
        self.finished = self.finished.checked_add(1)?;
        (self.finished <= self.started && row.first.o < row.last.o).then_some(())?;
        if written {
            (self.rows.len() < MAX_ROWS).then_some(())?;
            self.rows.push(row);
        }
        Some(row)
    }

    fn finish(&mut self) -> Option<Vec<Row>> {
        (!self.sealed
            && self.open.iter().all(Option::is_none)
            && self.actor.is_none()
            && self.finished == self.started)
            .then_some(())?;
        self.sealed = true;
        Some(std::mem::take(&mut self.rows))
    }
}

impl Journal {
    const fn new() -> Self {
        Self {
            owners: [const { OnceLock::new() }; MAX_LOGINS],
            lifecycle: Mutex::new(()),
            clock: OnceLock::new(),
            ordinal: AtomicU64::new(0),
            highest_ms: AtomicU64::new(0),
            open: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
            pending: AtomicU64::new(IDLE),
            sealed: AtomicBool::new(false),
            failure: AtomicU32::new(0),
            reported: AtomicBool::new(false),
        }
    }

    fn fail(&self, code: u32) {
        let _ = self.failure.compare_exchange(0, code, SeqCst, SeqCst);
    }

    fn fault_once(&self) -> Option<u32> {
        let code = self.failure.load(SeqCst);
        (code != 0 && !self.reported.swap(true, SeqCst)).then_some(code)
    }

    fn check<T>(&self, code: u32, f: impl FnOnce() -> Option<T>) -> Option<T> {
        if self.failure.load(SeqCst) != 0 {
            return None;
        }
        let result = f();
        if result.is_none() {
            self.fail(code);
        }
        result.filter(|_| self.failure.load(SeqCst) == 0)
    }

    fn owner(&self, key: usize) -> Option<&Owner> {
        self.owners
            .iter()
            .filter_map(OnceLock::get)
            .find(|o| o.addresses.contains(&key))
    }

    fn actor(&self, conn: u64) -> Option<&Owner> {
        self.owners
            .iter()
            .filter_map(OnceLock::get)
            .find(|o| o.connection == conn)
    }

    // The millisecond is sampled in the gap immediately preceding the
    // atomic ordinal, or demonstrated stable across it by a second sample.
    // A stale/inverted sample is rejected, never advanced or interpolated.
    fn stamp(&self) -> Option<Mark> {
        self.check(1, || {
            (!self.sealed.load(SeqCst)).then_some(())?;
            let clock = self.clock.get()?;
            let prior = self.ordinal.load(SeqCst);
            if prior == u64::MAX {
                self.fail(2);
                return None;
            }
            let ms = clock()?;
            let old = self.ordinal.fetch_add(1, SeqCst);
            let o = self.check(2, || old.checked_add(1))?;
            if old != prior && clock()? != ms {
                self.fail(3);
                return None;
            }
            if self.highest_ms.fetch_max(ms, SeqCst) > ms {
                self.fail(4);
                return None;
            }
            Some(Mark { o, ms })
        })
    }

    fn join(&self, conn: u64, addresses: [usize; 4], clock: Clock, visitor: bool) -> Option<Mark> {
        self.check(5, || {
            let _life = self.lifecycle.try_lock().ok()?;
            (conn != IDLE && self.actor(conn).is_none()).then_some(())?;
            for (i, key) in addresses.iter().enumerate() {
                (*key != 0 && !addresses[..i].contains(key) && self.owner(*key).is_none())
                    .then_some(())?;
            }
            let slot = self.owners.iter().find(|e| e.get().is_none())?;
            if self.clock.get().is_none() {
                self.clock.set(clock).ok()?;
            }
            let mut book = Book::new();
            let mark = book.join(conn, self.stamp()?)?;
            slot.set(Owner {
                addresses,
                connection: conn,
                visitor,
                book: Mutex::new(book),
                fifo: Mutex::new(Some(0)),
            })
            .ok()?;
            Some(mark)
        })
    }

    fn leave(&self, conn: u64) -> Option<Mark> {
        self.check(6, || {
            let actor = self.actor(conn)?;
            let mut fifo = actor.fifo.try_lock().ok()?;
            fifo.take()?;
            (self.pending.load(SeqCst) == IDLE).then_some(())?;
            self.change(conn, |book, at| book.leave(conn, at))
        })
    }

    // Called only for short ledger operations. An owner's open guard does
    // not retain this lock. No other owner's book is ever acquired here.
    fn change<T>(&self, conn: u64, f: impl FnOnce(&mut Book, Mark) -> Option<T>) -> Option<T> {
        self.check(7, || {
            let actor = self.actor(conn)?;
            let mut book = self.check(8, || actor.book.try_lock().ok())?;
            (book.actor == Some(conn)).then_some(())?;
            f(&mut book, self.stamp()?)
        })
    }

    fn begin(&self, conn: u64, site: &'static str, line: i64) -> Option<Row> {
        self.check(9, || {
            (self.open.fetch_add(1, SeqCst) < MAX_OPEN).then_some(())?;
            self.change(conn, |book, stamp| book.begin(conn, site, line, stamp))
        })
    }

    fn close(&self, row: Row, written: bool) -> Option<Row> {
        self.check(10, || {
            if written && self.writes.fetch_add(1, SeqCst) >= MAX_ROWS {
                return None;
            }
            let result = self.change(row.connection, |book, stamp| {
                book.close(row, written, stamp)
            })?;
            (self.open.fetch_sub(1, SeqCst) > 0).then_some(result)
        })
    }

    // Every packet reaches this local gate. Only the connection with the
    // sole reservation may advance the shared use path. Validate raw bytes
    // before distinguishing idle packets from prohibited unmarked actions.
    fn receive(
        &self,
        key: usize,
        conn: u64,
        visitor: bool,
        classify: impl FnOnce() -> Option<Traffic>,
    ) -> Option<Delivery> {
        self.check(11, || {
            let actor = self.actor(conn)?;
            (actor.addresses[0] == key && actor.visitor == visitor).then_some(())?;
            let mut fifo = self.check(12, || actor.fifo.try_lock().ok())?;
            let count = fifo.as_mut()?;
            let kind = self.check(13, classify)?;
            *count = self.check(14, || count.checked_add(1))?;
            if kind == Traffic::Marker {
                self.check(15, || {
                    self.pending
                        .compare_exchange(IDLE, conn, SeqCst, SeqCst)
                        .ok()
                })?;
                return Some(Delivery::Route(*count));
            }
            let pending = self.pending.load(SeqCst);
            if pending == conn {
                return Some(Delivery::Route(*count));
            }
            self.check(16, || {
                (kind == Traffic::Other
                    && (pending == IDLE || (!visitor && self.actor(pending)?.visitor)))
                    .then_some(Delivery::Idle)
            })
        })
    }

    fn cleared(&self, conn: u64) -> Option<()> {
        self.check(17, || {
            (conn != IDLE
                && self
                    .pending
                    .compare_exchange(conn, IDLE, SeqCst, SeqCst)
                    .is_ok())
            .then_some(())
        })
    }

    fn finish(&self) -> Option<Vec<Row>> {
        self.check(18, || {
            let _life = self.lifecycle.try_lock().ok()?;
            (!self.sealed.swap(true, SeqCst)
                && self.pending.load(SeqCst) == IDLE
                && self.open.load(SeqCst) == 0)
                .then_some(())?;
            let mut all = Vec::new();
            for actor in self.owners.iter().filter_map(OnceLock::get) {
                actor.fifo.try_lock().ok()?.is_none().then_some(())?;
                let rows = actor.book.try_lock().ok()?.finish()?;
                (all.len() + rows.len() <= MAX_ROWS).then_some(())?;
                all.extend(rows);
            }
            (all.len() == self.writes.load(SeqCst)).then_some(())?;
            all.sort_unstable_by_key(|r| r.last.o);
            all.windows(2)
                .all(|pair| pair[0].last.o < pair[1].last.o && pair[0].last.ms <= pair[1].last.ms)
                .then_some(all)
        })
    }
}

pub fn join(conn: u64, addresses: [usize; 4], clock: Clock, visitor: bool) -> Option<Mark> {
    JOURNAL.join(conn, addresses, clock, visitor)
}
pub fn leave(conn: u64) -> Option<Mark> {
    JOURNAL.leave(conn)
}
pub fn mark() -> Option<Mark> {
    JOURNAL.stamp()
}
pub fn finish() -> Option<Vec<Row>> {
    JOURNAL.finish()
}
pub fn fault_once() -> Option<u32> {
    JOURNAL.fault_once()
}
pub fn bound<T>(target: &T) -> bool {
    owner(address(target)).is_some()
}
pub fn receive<T>(
    key: &T,
    conn: u64,
    visitor: bool,
    classify: impl FnOnce() -> Option<Traffic>,
) -> Option<Delivery> {
    JOURNAL.receive(address(key), conn, visitor, classify)
}
pub fn cleared(conn: u64) -> Option<()> {
    JOURNAL.cleared(conn)
}

// Only the immediate, synchronous call may take an observation ticket.
// A replacement, re-entry, wrong receiver or missed return poisons the seal.
#[derive(Copy, Clone)]
struct Ticket {
    receiver: usize,
    conn: u64,
    generation: u64,
    site: &'static str,
    input: [i64; 4],
    output: [i64; 4],
}
thread_local! {
    static NEXT: Cell<Option<Ticket>> = const { Cell::new(None) };
    static RESULT: Cell<Option<Row>> = const { Cell::new(None) };
}
pub fn arm<T>(
    receiver: &T,
    conn: u64,
    generation: u64,
    site: &'static str,
    input: [i64; 4],
    output: [i64; 4],
) -> Option<()> {
    let receiver = address(receiver);
    let clean = owner(receiver)?.connection == conn && generation != 0 && RESULT.get().is_none();
    let ticket = Ticket {
        receiver,
        conn,
        generation,
        site,
        input,
        output,
    };
    (clean && NEXT.replace(Some(ticket)).is_none()).then_some(())
}

pub fn take(conn: u64, generation: u64, site: &str) -> Option<Row> {
    let row = RESULT.take()?;
    (NEXT.get().is_none()
        && row.connection == conn
        && row.generation == generation
        && row.site == site)
        .then_some(row)
}

pub struct Guard {
    row: Option<Row>,
    pub values: [i64; WIDTH],
    pub written: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let Some(mut row) = self.row.take() else {
            return;
        };
        if std::thread::panicking() {
            fail(19);
            return;
        }
        if row.len > 1 {
            row.values = self.values;
        }
        if let Some(done) = JOURNAL.close(row, self.written)
            && done.generation != 0
            && RESULT.replace(Some(done)).is_some()
        {
            fail(20);
        }
    }
}

impl Guard {
    fn start<T>(object: &T, site: &'static str, line: i64, len: usize) -> Self {
        let receiver = address(object);
        let ticket = NEXT.take();
        let mut guard = Self {
            row: None,
            values: [0; WIDTH],
            written: true,
        };
        if let Some(id) = owner(receiver) {
            guard.row = JOURNAL.check(21, || {
                let mut row = JOURNAL.begin(id.connection, site, line)?;
                row.len = len;
                if let Some(t) = ticket {
                    (t.receiver == receiver
                        && t.conn == id.connection
                        && ((site == "nutrition" && line == 110 && t.site == EAT)
                            || (site == "inventory" && line == 110 && t.site == SLOT)))
                        .then_some(())?;
                    row.generation = t.generation;
                    row.site = t.site;
                    row.len = if t.site == SLOT { 22 } else { 16 };
                    if t.site == SLOT {
                        guard.values[2..6].copy_from_slice(&t.input);
                        guard.values[6..10].copy_from_slice(&t.output);
                    }
                }
                Some(row)
            });
        } else if ticket.is_some() {
            fail(22);
        }
        guard
    }

    pub fn nutrition<T>(object: &T, line: i64) -> Self {
        let mut g = Self::start(object, "nutrition", line, 1);
        // The ordinary tick reads first. It becomes a recorded writer only
        // on the branch that stores level and saturation (including re-stores).
        g.written = line != 30;
        g
    }

    pub fn inventory<T>(object: &T, line: i64) -> Self {
        Self::start(object, "inventory", line, 1)
    }

    pub fn saturation<T>(object: &T) -> Self {
        Self::start(object, "saturation", 0, 5)
    }
    pub fn clear<T>(object: &T) -> Self {
        Self::start(object, "clear", 0, 10)
    }
}

/// Fixed-width capture only. The apple route requires a completely empty
/// patch. A stack of zero is kept in its actual internal representation.
#[cfg(not(test))]
pub fn stack(item: &pumpkin_data::item_stack::ItemStack) -> [i64; 4] {
    [
        i64::from(item.item.id),
        item.patch.len() as i64,
        i64::from(item.item_count),
        i64::from(item.uid.get()),
    ]
}

#[cfg(test)]
mod tests {
    // This module is included verbatim by the probe's Rust integration test.
    // Synthetic schedules exercise the same implementation as the observer.
    use super::*;
    use std::sync::Arc;
    use std::sync::Barrier;

    thread_local! {
        static PAUSE:Cell<Option<Arc<Barrier>>>=const {Cell::new(None)};
        static MS:Cell<u64>=const {Cell::new(10)};
    }

    fn pause() -> bool {
        if let Some(rendezvous) = PAUSE.take() {
            rendezvous.wait();
            rendezvous.wait();
            true
        } else {
            false
        }
    }

    // A pauses inside its first clock or packet classification callback.
    // B has to return before A can proceed. No sleep or scheduler assumption.
    fn overlap<T: Send, U>(first: impl FnOnce() -> T + Send, second: impl FnOnce() -> U) -> (T, U) {
        let rendezvous = Arc::new(Barrier::new(2));
        let a = rendezvous.clone();
        std::thread::scope(|scope| {
            let thread = scope.spawn(move || {
                PAUSE.set(Some(a));
                first()
            });
            rendezvous.wait();
            let result = second();
            rendezvous.wait();
            (thread.join().unwrap(), result)
        })
    }

    fn clock() -> Option<u64> {
        let t = MS.get();
        pause();
        Some(t)
    }

    fn keys(conn: u64) -> [usize; 4] {
        std::array::from_fn(|i| conn as usize * 10 + i)
    }

    fn pair() -> Journal {
        MS.set(10);
        let journal = Journal::new();
        journal.join(3, keys(3), clock, false).unwrap();
        journal.join(5, keys(5), clock, true).unwrap();
        journal
    }

    fn retire(j: &Journal) -> Vec<Row> {
        j.leave(3).unwrap();
        j.leave(5).unwrap();
        let rows = j.finish().unwrap();
        assert!(j.fault_once().is_none());
        rows
    }

    fn failed(j: &Journal, code: u32) {
        assert_eq!(j.failure.load(SeqCst), code);
        j.fail(987);
        assert!(j.finish().is_none());
        assert!(j.stamp().is_none());
        assert_eq!(j.fault_once(), Some(code));
        assert!(j.fault_once().is_none());
        assert_eq!(j.failure.load(SeqCst), code);
    }

    #[test]
    fn separate_books_preserve_all_ordinals_and_merge_only_on_close() {
        let j = pair();
        let (a, b) = overlap(
            || j.begin(3, "nutrition", 30),
            || j.begin(5, "inventory", 6667),
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!((b.first.o, a.first.o), (3, 4));
        let c = j.begin(3, "nutrition", 141).unwrap();
        let d = j.begin(5, "inventory", 48).unwrap();
        let (d, c) = overlap(|| j.close(d, true), || j.close(c, true));
        assert_eq!((c.unwrap().last.o, d.unwrap().last.o), (7, 8));
        // The first read can later select the store branch, even if the
        // actual store is a same-value re-store.
        j.close(a, true).unwrap();
        j.close(b, true).unwrap();
        let rows = retire(&j);
        let actual: Vec<_> = rows
            .iter()
            .map(|r| (r.connection, r.first.o, r.last.o))
            .collect();
        assert_eq!(actual, [(3, 5, 7), (5, 6, 8), (3, 4, 9), (5, 3, 10)]);
        assert!(rows.iter().all(|r| r.first.ms == 10 && r.last.ms == 10));
        assert!(j.finish().is_none());
        failed(&j, 18);
    }

    #[test]
    fn same_actor_lock_conflict_still_prevents_seal() {
        let j = pair();
        let (a, b) = overlap(
            || j.begin(3, "nutrition", 30),
            || j.begin(3, "inventory", 6667),
        );
        assert!(a.is_none() && b.is_none());
        failed(&j, 8);
        let j = pair();
        let (a, b) = overlap(
            || {
                j.receive(30, 3, false, || {
                    pause();
                    Some(Traffic::Other)
                })
            },
            || j.receive(30, 3, false, || Some(Traffic::Other)),
        );
        assert_eq!((a, b), (None, None));
        failed(&j, 12);
    }

    #[test]
    fn idle_fifo_is_independent_even_during_reservation() {
        let j = pair();
        let (a, b) = overlap(
            || {
                j.receive(30, 3, false, || {
                    pause();
                    Some(Traffic::Other)
                })
            },
            || j.receive(50, 5, true, || Some(Traffic::Marker)),
        );
        assert_eq!((a, b), (Some(Delivery::Idle), Some(Delivery::Route(1))));
        let (a, b) = overlap(
            || {
                j.receive(50, 5, true, || {
                    pause();
                    Some(Traffic::Use)
                })
            },
            || j.receive(30, 3, false, || Some(Traffic::Other)),
        );
        assert_eq!((a, b), (Some(Delivery::Route(2)), Some(Delivery::Idle)));
        assert_eq!(
            j.receive(50, 5, true, || Some(Traffic::Action)),
            Some(Delivery::Route(3))
        );
        j.cleared(5).unwrap();
        assert_eq!(
            j.receive(30, 3, false, || Some(Traffic::Marker)),
            Some(Delivery::Route(3))
        );
        j.cleared(3).unwrap();
        assert!(retire(&j).is_empty());
    }

    #[test]
    fn no_actor_can_steal_or_skip_a_reserved_route() {
        for action in [Traffic::Use, Traffic::Action] {
            for pending in [true, false] {
                let j = pair();
                if pending {
                    j.receive(50, 5, true, || Some(Traffic::Marker)).unwrap();
                }
                assert!(j.receive(30, 3, false, || Some(action)).is_none());
                failed(&j, 16);
            }
        }
        for duplicate in [true, false] {
            let j = pair();
            j.receive(50, 5, true, || Some(Traffic::Marker)).unwrap();
            if duplicate {
                assert!(j.receive(30, 3, false, || Some(Traffic::Marker)).is_none());
                failed(&j, 15);
            } else {
                assert!(j.cleared(3).is_none());
                failed(&j, 17);
            }
        }
        let j = pair();
        assert!(j.receive(30, 3, false, || None).is_none());
        failed(&j, 13);
        let j = pair();
        assert!(j.receive(50, 3, false, || Some(Traffic::Other)).is_none());
        failed(&j, 11);
        let j = pair();
        *j.actor(3).unwrap().fifo.try_lock().unwrap() = Some(u64::MAX);
        assert!(j.receive(30, 3, false, || Some(Traffic::Other)).is_none());
        failed(&j, 14);
    }

    #[test]
    fn reversed_clock_uncertain_order_or_exhausted_ordinal_invalidate_hidden_ticks() {
        let j = pair();
        let a = j.begin(3, "nutrition", 30).unwrap();
        MS.set(11);
        j.close(a, false).unwrap();
        MS.set(10);
        assert!(j.begin(5, "nutrition", 30).is_none());
        failed(&j, 4);
        let j = pair();
        j.ordinal.store(u64::MAX - 1, SeqCst);
        assert_eq!(j.stamp().unwrap().o, u64::MAX);
        assert!(j.stamp().is_none());
        failed(&j, 2);
        let j = Journal::new();
        let late: Clock = || {
            let before = MS.get();
            if pause() {
                MS.set(before + 1);
            }
            Some(before)
        };
        j.join(3, keys(3), late, false).unwrap();
        j.join(5, keys(5), late, true).unwrap();
        let (a, b) = overlap(
            || j.begin(3, "nutrition", 30),
            || j.begin(5, "nutrition", 30),
        );
        assert!(a.is_none() && b.is_some());
        failed(&j, 3);
    }

    #[test]
    fn capacity_is_global_at_and_after_each_boundary() {
        for excess in [false, true] {
            let j = Journal::new();
            for n in 1..=MAX_LOGINS as u64 {
                j.join(n, keys(n), clock, false).unwrap();
            }
            for n in 1..=MAX_LOGINS as u64 {
                j.leave(n).unwrap();
            }
            if excess {
                assert!(j.join(9, keys(9), clock, false).is_none());
                failed(&j, 5);
            } else {
                assert!(j.finish().unwrap().is_empty());
            }
            let j = pair();
            let active: Vec<_> = (0..MAX_OPEN)
                .map(|i| {
                    j.begin(if i % 2 == 0 { 3 } else { 5 }, "nutrition", 30)
                        .unwrap()
                })
                .collect();
            if excess {
                assert!(j.begin(5, "inventory", 48).is_none());
                failed(&j, 9);
            } else {
                for r in active {
                    j.close(r, false).unwrap();
                }
                assert!(retire(&j).is_empty());
            }
            let j = pair();
            for i in 0..MAX_ROWS {
                let row = j
                    .begin(if i % 2 == 0 { 3 } else { 5 }, "inventory", 48)
                    .unwrap();
                j.close(row, true).unwrap();
            }
            if excess {
                let extra = j.begin(3, "inventory", 110).unwrap();
                assert!(j.close(extra, true).is_none());
                failed(&j, 10);
            } else {
                assert_eq!(retire(&j).len(), MAX_ROWS);
            }
        }
    }

    #[test]
    fn refuse_unbound_late_reused_and_open_owners() {
        let j = pair();
        assert!(j.receive(70, 7, false, || Some(Traffic::Other)).is_none());
        failed(&j, 11);
        let j = pair();
        j.leave(3).unwrap();
        assert!(j.join(7, keys(3), clock, false).is_none());
        failed(&j, 5);
        let j = pair();
        j.leave(3).unwrap();
        assert!(j.begin(3, "nutrition", 30).is_none());
        failed(&j, 7);
        let j = pair();
        j.begin(3, "nutrition", 30).unwrap();
        assert!(j.leave(3).is_none());
        failed(&j, 7);
        let j = pair();
        j.receive(50, 5, true, || Some(Traffic::Marker)).unwrap();
        assert!(j.finish().is_none());
        failed(&j, 18);
    }
    use std::sync::atomic::{AtomicU8, AtomicU64};

    fn at(ms: u64) -> Mark {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        Mark {
            o: SEQ.fetch_add(1, SeqCst) + 1,
            ms,
        }
    }
    fn connected() -> Book {
        let mut book = Book::new();
        book.join(1, at(0)).unwrap();
        book
    }

    #[test]
    fn reject_missing_expired_duplicate_or_crossed_lifetimes() {
        let mut book = connected();
        assert!(book.begin(7, "inventory", 110, at(1)).is_none());
        assert!(book.join(1, at(1)).is_none());
        let x = book.begin(1, "nutrition", 30, at(1)).unwrap();
        let y = book.begin(1, "nutrition", 30, at(1)).unwrap();
        assert!(book.leave(1, at(1)).is_none());
        assert!(book.finish().is_none());
        book.close(y, false, at(1)).unwrap();
        assert!(book.close(y, false, at(1)).is_none());
        assert!(book.leave(1, at(1)).is_none());
        book.close(x, true, at(2)).unwrap();
        book.leave(1, at(3)).unwrap();
        assert!(book.begin(1, "nutrition", 30, at(3)).is_none());
        let rows = book.finish().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].first, x.first);
        assert!(book.finish().is_none());
        assert!(book.mark(at(4)).is_none());
    }

    #[test]
    fn refuse_overflow_without_wrapping_or_truncating() {
        let mut book = connected();
        assert!(book.mark(at(50)).is_some());
        assert!(book.mark(at(49)).is_none());
        book.latest.o = u64::MAX;
        assert!(book.mark(at(50)).is_none());
        let mut book = connected();
        book.started = u64::MAX;
        assert!(book.begin(1, "nutrition", 141, at(1)).is_none());
        let mut book = connected();
        for _ in 0..MAX_OPEN {
            book.begin(1, "inventory", 48, at(1)).unwrap();
        }
        assert!(book.begin(1, "inventory", 48, at(1)).is_none());
        let mut book = connected();
        for _ in 0..MAX_ROWS {
            let row = book.begin(1, "inventory", 48, at(1)).unwrap();
            book.close(row, true, at(1)).unwrap();
        }
        let extra = book.begin(1, "inventory", 48, at(1)).unwrap();
        assert!(book.close(extra, true, at(1)).is_none());
        assert_eq!(book.rows.len(), MAX_ROWS);
    }

    #[test]
    fn both_endpoints_of_a_sample_millisecond_are_ambiguous() {
        let mut book = connected();
        for (start, stop) in [(0, 9), (9, 10), (11, 13), (29, 30), (30, 31), (31, 31)] {
            let row = book.begin(1, "nutrition", 141, at(start)).unwrap();
            book.close(row, true, at(stop)).unwrap();
        }
        book.leave(1, at(32)).unwrap();
        let rows = book.finish().unwrap();
        // Independent inclusive-millisecond oracle, even if an ordinal
        // could place two server events one before the other.
        let actual: Vec<_> = rows
            .iter()
            .map(|r| (10..=30).any(|ms| (r.first.ms..=r.last.ms).contains(&ms)))
            .collect();
        assert_eq!(actual, [false, true, true, true, true, false]);
    }

    // Only this test touches the process-wide registry. The last action
    // deliberately marks after sealing. There is no reset path.
    #[test]
    fn concurrent_writers_same_value_and_restoration_are_visible() {
        static NOW: AtomicU64 = AtomicU64::new(1);
        let clock: Clock = || {
            pause();
            Some(NOW.load(Ordering::SeqCst))
        };
        let level = AtomicU8::new(6);
        let sat = Cell::new(0u32);
        let selected = Cell::new(0u8);
        let main = Cell::new((1007, 3, 7));
        let off = Cell::new(None);
        let other = Cell::new(0);
        let addresses = [
            address(&level),
            address(&selected),
            address(&main),
            address(&off),
        ];
        join(1, addresses, clock, false).unwrap();
        let spare = [0u64; 3];
        join(
            2,
            [
                address(&other),
                address(&spare[0]),
                address(&spare[1]),
                address(&spare[2]),
            ],
            clock,
            true,
        )
        .unwrap();
        // R1 lost both streams here. A is inside its actual guard's
        // clock callback and B completes while A still owns its book.
        overlap(
            || drop(Guard::nutrition(&level, 30)),
            || drop(Guard::nutrition(&other, 30)),
        );
        assert!(valid());
        let wait = Barrier::new(2);
        let (marker, food, slot, clear) = std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut tick = Guard::nutrition(&level, 30);
                let stale = level.load(Ordering::SeqCst);
                wait.wait();
                wait.wait();
                tick.written = true;
                level.store(stale, Ordering::SeqCst);
                drop(tick);
            });
            wait.wait();
            NOW.store(2, Ordering::SeqCst);
            let marker = mark().unwrap();
            // No ticket on an unrelated invocation. A read-only tick on
            // the same manager also cannot produce a row.
            drop(Guard::nutrition(&level, 110));
            drop(Guard::nutrition(&level, 30));
            arm(&level, 1, 1, EAT, [0; 4], [0; 4]).unwrap();
            let eat = Guard::nutrition(&level, 110);
            level.store(10, Ordering::SeqCst);
            {
                let _writer = Guard::nutrition(&level, 141);
                level.store(10, Ordering::SeqCst);
            }
            sat.set(2.4_f32.to_bits());
            drop(eat);
            let food = take(1, 1, EAT).unwrap();
            assert_eq!(food.len, 16);
            assert!(take(1, 1, EAT).is_none());
            let old = [1007, 0, 3, 7];
            let arg = [1007, 0, 2, 7];
            arm(&main, 1, 1, SLOT, old, arg).unwrap();
            let write = Guard::inventory(&main, 110);
            let index = selected.get();
            // Interpose and undo all three changes before the simulated
            // setter acquires the game lock. The visible values all agree.
            for (selection, stack, hand) in [(1, (1007, 3, 8), Some(1007)), (0, (1007, 3, 7), None)]
            {
                {
                    let _watch = Guard::inventory(&selected, 636);
                    selected.set(selection);
                }
                {
                    let _watch = Guard::inventory(&main, 607);
                    main.set(stack);
                }
                {
                    let _watch = Guard::inventory(&off, 48);
                    off.set(hand);
                }
            }
            assert_eq!(
                (selected.get(), main.get(), off.get()),
                (index, (1007, 3, 7), None)
            );
            main.set((1007, 2, 7));
            drop(write);
            let slot = take(1, 1, SLOT).unwrap();
            assert_eq!(slot.values[2..6], old);
            assert_eq!(slot.values[6..10], arg);
            {
                let _watch = Guard::inventory(&other, 636);
                other.set(1);
            }
            NOW.store(3, Ordering::SeqCst);
            let clear = mark().unwrap();
            {
                let _watch = Guard::inventory(&main, 110);
                main.set((1007, 2, 7));
            }
            NOW.store(4, Ordering::SeqCst);
            wait.wait();
            (marker, food, slot, clear)
        });
        assert_eq!(level.load(Ordering::SeqCst), 6);
        leave(1).unwrap();
        leave(2).unwrap();
        let rows = finish().unwrap();
        assert_eq!(rows.len(), 13);
        assert_eq!(rows.iter().filter(|r| r.connection == 2).count(), 1);
        let own: Vec<_> = rows
            .iter()
            .filter(|r| r.generation == 1)
            .map(|r| r.site)
            .collect();
        assert_eq!(own, [EAT, SLOT]);
        let foreign: Vec<_> = rows
            .iter()
            .filter(|r| r.connection == 1 && r.generation == 0)
            .collect();
        let inside = |row: Row| {
            foreign
                .iter()
                .filter(|r| row.first.o < r.first.o && r.last.o < row.last.o)
                .map(|r| r.values[0])
                .collect::<Vec<_>>()
        };
        assert_eq!(inside(food), [141]);
        assert_eq!(inside(slot), [636, 607, 48, 636, 607, 48]);
        let delayed = rows.last().unwrap();
        assert_eq!((delayed.site, delayed.values[0]), ("nutrition", 30));
        assert!(delayed.first.o < marker.o && delayed.last.o > clear.o);
        assert_eq!((delayed.first.ms, delayed.last.ms), (1, 4));
        let after = rows[rows.len() - 2];
        assert_eq!((after.site, after.values[0]), ("inventory", 110));
        assert!(after.first.o > clear.o && after.first.ms == clear.ms);
        assert!(valid());
        assert!(mark().is_none());
        assert!(!valid());
        assert!(finish().is_none());
    }
}
