//! The static table and one direction's dynamic table (RFC 7541, 2.3 and 4).

use std::collections::VecDeque;

use super::static_table::STATIC;

/// What an entry costs beyond its bytes (RFC 7541, 4.1).
const OVERHEAD: usize = 32;

#[derive(Debug)]
pub(super) struct Table {
    /// The newest entry first.
    entries: VecDeque<(Vec<u8>, Vec<u8>)>,
    size: usize,
    max: usize,
}

impl Table {
    pub(super) fn new(max: usize) -> Table {
        Table {
            entries: VecDeque::new(),
            size: 0,
            max,
        }
    }

    /// The entry at `index`, counted from 1: the static table, then the dynamic one.
    pub(super) fn get(&self, index: usize) -> Option<(&[u8], &[u8])> {
        let at = index.checked_sub(1)?;
        if let Some((name, value)) = STATIC.get(at) {
            return Some((name.as_bytes(), value.as_bytes()));
        }
        let (name, value) = self.entries.get(at - STATIC.len())?;
        Some((name, value))
    }

    /// Adds an entry at the front, dropping the oldest until it fits; one larger than the table empties it.
    pub(super) fn insert(&mut self, name: Vec<u8>, value: Vec<u8>) {
        let cost = name.len() + value.len() + OVERHEAD;
        self.shrink_to(self.max.saturating_sub(cost));
        if cost <= self.max {
            self.size += cost;
            self.entries.push_front((name, value));
        }
    }

    pub(super) fn set_max(&mut self, max: usize) {
        self.max = max;
        self.shrink_to(max);
    }

    pub(super) fn size(&self) -> usize {
        self.size
    }

    fn shrink_to(&mut self, size: usize) {
        while self.size > size {
            match self.entries.pop_back() {
                Some((name, value)) => self.size -= name.len() + value.len() + OVERHEAD,
                None => self.size = 0,
            }
        }
    }
}

/// Where the static table holds `name`, and whether with this `value` too: `(index, whole)`.
pub(super) fn static_index(name: &[u8], value: &[u8]) -> Option<(usize, bool)> {
    let mut named = None;
    for (index, (n, v)) in (1..).zip(STATIC.iter()) {
        if n.as_bytes() != name {
            continue;
        }
        if v.as_bytes() == value {
            return Some((index, true));
        }
        named.get_or_insert((index, false));
    }
    named
}
