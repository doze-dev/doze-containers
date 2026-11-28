//! Which blocks are in use, as a set of ranges, and the searches `mke2fs` makes over its block bitmap.
//!
//! A bitmap of a 16 TiB file system is half a gigabyte; the ranges of a freshly made one are a few per flex group.

use std::collections::BTreeMap;

/// The blocks in use: disjoint ranges that never touch, keyed by their first block, holding the block after their last.
#[derive(Debug, Clone)]
pub(crate) struct Used {
    ranges: BTreeMap<u64, u64>,
    total: u64,
}

impl Used {
    pub(crate) fn new(total: u64) -> Self {
        Self {
            ranges: BTreeMap::new(),
            total,
        }
    }

    /// Marks `len` blocks from `start` as used; ranges that touch or overlap become one.
    pub(crate) fn mark(&mut self, start: u64, len: u64) {
        let (mut lo, mut hi) = (start, start.saturating_add(len).min(self.total));
        if lo >= hi {
            return;
        }
        if let Some((&s, &e)) = self.ranges.range(..=lo).next_back()
            && e >= lo
        {
            lo = s;
            hi = hi.max(e);
        }
        let swallowed: Vec<u64> = self.ranges.range(lo..=hi).map(|(&s, _)| s).collect();
        for s in swallowed {
            if let Some(e) = self.ranges.remove(&s) {
                hi = hi.max(e);
            }
        }
        self.ranges.insert(lo, hi);
    }

    /// The first used range that has a block in `[start, end)`.
    fn first_overlap(&self, start: u64, end: u64) -> Option<(u64, u64)> {
        if let Some((&s, &e)) = self.ranges.range(..=start).next_back()
            && e > start
        {
            return Some((s, e));
        }
        self.ranges.range(start..end).next().map(|(&s, &e)| (s, e))
    }

    /// The first block `b` in `[lo, hi)` from which `num` blocks are free and inside the file system.
    fn fit(&self, lo: u64, hi: u64, num: u64) -> Option<u64> {
        let mut b = lo;
        while b < hi && b.checked_add(num)? <= self.total {
            match self.first_overlap(b, b + num) {
                None => return Some(b),
                Some((_, end)) => b = end,
            }
        }
        None
    }

    /// `ext2fs_get_free_blocks2`: the first block from `start`, searching up to but not including `finish`, from
    /// which `num` blocks are free. With `finish` at or before `start` the search wraps past the end of the file
    /// system to block 0, as the original does.
    pub(crate) fn free_blocks(&self, start: u64, finish: u64, num: u64) -> Option<u64> {
        let num = num.max(1);
        let finish = if finish == 0 { start } else { finish };
        if finish > start {
            return self.fit(start, finish, num);
        }
        self.fit(start, self.total, num)
            .or_else(|| self.fit(0, finish, num))
    }

    /// `ext2fs_new_block2`: the first free block at or after `goal`, else the first free block before it.
    pub(crate) fn first_free(&self, goal: u64) -> Option<u64> {
        let goal = if goal >= self.total { 0 } else { goal };
        self.fit(goal, self.total, 1)
            .or_else(|| self.fit(0, goal, 1))
    }

    /// `ext2fs_new_range` without flags: the free run that starts at the first free block at or after `goal`
    /// (wrapping to block 0), cut at the first used block or at `len` blocks. Returns its start and length.
    pub(crate) fn free_run(&self, goal: u64, len: u64) -> Option<(u64, u64)> {
        let start = self.first_free(goal)?;
        let limit = start.saturating_add(len).min(self.total);
        let end = self
            .first_overlap(start, limit)
            .map_or(limit, |(s, _)| s.max(start));
        (end > start).then_some((start, end - start))
    }

    /// How many blocks of `[start, end)` are in use.
    pub(crate) fn used_in(&self, start: u64, end: u64) -> u64 {
        self.pieces(start, end).map(|(s, e)| e - s).sum()
    }

    /// The used ranges inside `[start, end)`, cut to it, in order.
    pub(crate) fn pieces(&self, start: u64, end: u64) -> impl Iterator<Item = (u64, u64)> + '_ {
        let before = self
            .ranges
            .range(..start)
            .next_back()
            .filter(|&(_, &e)| e > start)
            .map(|(_, &e)| (start, e.min(end)));
        let inside = self
            .ranges
            .range(start..end)
            .map(move |(&s, &e)| (s, e.min(end)));
        before.into_iter().chain(inside)
    }

    /// Every used block.
    pub(crate) fn count(&self) -> u64 {
        self.ranges.iter().map(|(s, e)| e - s).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::Used;

    fn sample() -> Used {
        let mut u = Used::new(100);
        u.mark(0, 3);
        u.mark(10, 5);
        u.mark(15, 1); // touches: one range 10..16
        u.mark(40, 10);
        u
    }

    #[test]
    fn ranges_merge() {
        let mut u = sample();
        assert_eq!(u.count(), 3 + 6 + 10);
        u.mark(2, 9); // joins 0..3 and 10..16
        assert_eq!(u.pieces(0, 100).collect::<Vec<_>>(), [(0, 16), (40, 50)]);
        u.mark(95, 50); // cut at the end
        assert_eq!(u.count(), 16 + 10 + 5);
    }

    #[test]
    fn searches() {
        let u = sample();
        assert_eq!(u.first_free(0), Some(3));
        assert_eq!(u.first_free(12), Some(16));
        assert_eq!(u.first_free(200), Some(3));
        assert_eq!(u.free_blocks(0, 99, 8), Some(16));
        assert_eq!(u.free_blocks(0, 99, 30), Some(50));
        assert_eq!(u.free_blocks(0, 99, 60), None);
        assert_eq!(u.free_blocks(3, 5, 7), Some(3));
        assert_eq!(
            u.free_blocks(4, 5, 7),
            None,
            "the search ends before `finish`"
        );
        assert_eq!(
            u.free_blocks(60, 20, 45),
            None,
            "45 from 60 runs off the end"
        );
        assert_eq!(u.free_blocks(60, 20, 7), Some(60));
        assert_eq!(u.free_blocks(96, 20, 7), Some(3), "wraps to the start");
        assert_eq!(u.free_run(0, 100), Some((3, 7)));
        assert_eq!(u.free_run(16, 10), Some((16, 10)));
        assert_eq!(u.free_run(45, 100), Some((50, 50)));
        assert_eq!(u.used_in(12, 45), 4 + 5);
        assert_eq!(u.pieces(12, 45).collect::<Vec<_>>(), [(12, 16), (40, 45)]);
    }

    #[test]
    fn a_full_disk_has_nothing_free() {
        let mut u = Used::new(8);
        u.mark(0, 8);
        assert_eq!(u.first_free(0), None);
        assert_eq!(u.free_run(3, 2), None);
        assert_eq!(u.free_blocks(0, 7, 1), None);
    }
}
