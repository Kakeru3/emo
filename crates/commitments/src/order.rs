//! Enumerate linear extensions of the product order. A key is one whole
//! synthetic tick; equal clocks cannot be separated while resolving ties.
use crate::{Clock, MAX_SEARCH_NODES, Result, Work, limit};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type Ranks = BTreeMap<Clock, usize>;

pub(crate) fn enumerate(
    ticks: BTreeSet<Clock>,
    receipts: usize,
    work: &mut Work,
    mut visit: impl FnMut(&Ranks) -> Result<()>,
) -> Result<usize> {
    let ticks: Vec<_> = ticks.into_iter().collect();
    let n = ticks.len();
    work.charge(receipts)?;
    if ticks
        .windows(2)
        .all(|pair| pair[0].strictly_before(pair[1]))
    {
        visit(&ticks.into_iter().enumerate().map(|(i, t)| (t, i)).collect())?;
        return Ok(1);
    }
    work.charge(n * n)?;
    let mut search = Search {
        ticks,
        incoming: vec![0; n],
        following: vec![vec![]; n],
        ranks: BTreeMap::new(),
        nodes: 0,
        orders: 0,
        receipts,
        work,
    };
    for i in 0..n {
        for j in 0..n {
            if search.ticks[i].strictly_before(search.ticks[j]) {
                search.incoming[j] += 1;
                search.following[i].push(j);
            }
        }
    }
    search.walk(&mut visit)?;
    Ok(search.orders)
}

struct Search<'a> {
    ticks: Vec<Clock>,
    incoming: Vec<usize>,
    following: Vec<Vec<usize>>,
    ranks: Ranks,
    nodes: usize,
    orders: usize,
    receipts: usize,
    work: &'a mut Work,
}

impl Search<'_> {
    fn walk(&mut self, visit: &mut impl FnMut(&Ranks) -> Result<()>) -> Result<()> {
        self.nodes += 1;
        limit(self.nodes <= MAX_SEARCH_NODES, "order search nodes")?;
        let n = self.ticks.len();
        self.work.charge(n)?;
        if self.ranks.len() == n {
            self.work.charge(self.receipts)?;
            self.orders += 1;
            return visit(&self.ranks);
        }
        for i in 0..n {
            let tick = self.ticks[i];
            if self.incoming[i] != 0 || self.ranks.contains_key(&tick) {
                continue;
            }
            self.ranks.insert(tick, self.ranks.len());
            for &next in &self.following[i] {
                self.incoming[next] -= 1;
            }
            self.walk(visit)?;
            for &next in &self.following[i] {
                self.incoming[next] += 1;
            }
            self.ranks.remove(&tick);
        }
        Ok(())
    }
}
