//! What a live reader plays at each frame: weights over a few compositions that move linearly toward
//! a target, draining first the composition whose audio runs out first.

use crate::deck::stem_window::{Direction, SegmentGrid};

const MAX_ITEMS: usize = 4;
/// Weights at or below this are treated as gone (they only carry rounding error).
pub(super) const SETTLED: f64 = 1e-9;

/// One way to fill the drums, bass and vocals buses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Comp {
    /// Each bus carries a quarter of the mix (fallback F1).
    Fallback,
    /// Segment `c` alone.
    Seg(u32),
    /// Segments `c - 1` and `c` overlap-added with the offline triangular weights.
    Blend(u32),
}

impl Comp {
    /// Where this composition runs out of audio when read in `dir`: the exclusive end going
    /// forward, the first frame going backward. A blend continues as the segment it hands over to.
    fn limit(self, grid: &SegmentGrid, dir: Direction) -> i64 {
        match (self, dir) {
            (Self::Fallback, Direction::Forward) => i64::MAX,
            (Self::Fallback, Direction::Backward) => i64::MIN,
            (Self::Seg(c) | Self::Blend(c), Direction::Forward) => grid.end(c),
            (Self::Seg(c), Direction::Backward) => grid.start(c),
            (Self::Blend(c), Direction::Backward) => grid.start(c.saturating_sub(1)),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Item {
    comp: Comp,
    weight: f64,
    limit: i64,
}

const NO_ITEM: Item = Item {
    comp: Comp::Fallback,
    weight: 0.0,
    limit: 0,
};

/// Weights summing to 1 over at most four compositions (all a frame can be covered by).
#[derive(Debug, Clone, Copy)]
pub(super) struct Mixture {
    items: [Item; MAX_ITEMS],
    len: usize,
    dir: Direction,
}

impl Mixture {
    pub(super) const fn empty(dir: Direction) -> Self {
        Self {
            items: [NO_ITEM; MAX_ITEMS],
            len: 0,
            dir,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(super) fn items(&self) -> impl Iterator<Item = (Comp, f64)> + '_ {
        self.items[..self.len].iter().map(|i| (i.comp, i.weight))
    }

    pub(super) fn weight(&self, comp: Comp) -> f64 {
        self.index_of(comp).map_or(0.0, |i| self.items[i].weight)
    }

    /// Plays `comp` alone from now on, with no crossfade.
    pub(super) fn snap(&mut self, comp: Comp, grid: &SegmentGrid) {
        self.len = 0;
        self.push(comp, 1.0, grid);
    }

    /// Moves up to `step` of weight to `target`, taken first from the composition that runs out
    /// of audio soonest, so it is silent before its segment ends.
    pub(super) fn chase(&mut self, target: Comp, step: f64, grid: &SegmentGrid) {
        let t = match self.index_of(target) {
            Some(t) => t,
            None => self.push(target, 0.0, grid),
        };
        let mut budget = step;
        while budget > 0.0 {
            let Some(k) = self.most_urgent_other(t) else {
                break;
            };
            let take = budget.min(self.items[k].weight);
            self.items[k].weight -= take;
            self.items[t].weight += take;
            budget -= take;
        }
        self.compact();
    }

    /// Renames `from` to `to` at a region boundary where both give the same audio.
    pub(super) fn relabel(&mut self, from: Comp, to: Comp, grid: &SegmentGrid) {
        let Some(i) = self.index_of(from) else {
            return;
        };
        match self.index_of(to) {
            Some(j) => {
                self.items[j].weight += self.items[i].weight;
                self.items[i].weight = 0.0;
                self.compact();
            }
            None => {
                self.items[i].comp = to;
                self.items[i].limit = to.limit(grid, self.dir);
            }
        }
    }

    /// Drops the compositions `usable` rejects, scales the rest back to 1 and returns the weight
    /// that was dropped (more than [`SETTLED`] means an audible hard switch).
    pub(super) fn retain(&mut self, usable: impl Fn(Comp) -> bool) -> f64 {
        let mut dropped = 0.0;
        for item in &mut self.items[..self.len] {
            if !usable(item.comp) {
                dropped += item.weight;
                item.weight = 0.0;
            }
        }
        if dropped > 0.0 {
            let kept = 1.0 - dropped;
            for item in &mut self.items[..self.len] {
                item.weight = if kept > SETTLED {
                    item.weight / kept
                } else {
                    0.0
                };
            }
        }
        self.compact();
        dropped
    }

    fn index_of(&self, comp: Comp) -> Option<usize> {
        self.items[..self.len].iter().position(|i| i.comp == comp)
    }

    fn push(&mut self, comp: Comp, weight: f64, grid: &SegmentGrid) -> usize {
        // A frame is covered by at most four compositions, so a full list means a logic error.
        debug_assert!(self.len < MAX_ITEMS, "mixture overflow");
        let index = self.len.min(MAX_ITEMS - 1);
        self.items[index] = Item {
            comp,
            weight,
            limit: comp.limit(grid, self.dir),
        };
        self.len = index + 1;
        index
    }

    /// The composition other than `target` that still carries weight and runs out first.
    fn most_urgent_other(&self, target: usize) -> Option<usize> {
        let others = self.items[..self.len]
            .iter()
            .enumerate()
            .filter(|&(i, item)| i != target && item.weight > 0.0);
        match self.dir {
            Direction::Forward => others.min_by_key(|(_, item)| item.limit),
            Direction::Backward => others.max_by_key(|(_, item)| item.limit),
        }
        .map(|(i, _)| i)
    }

    /// Removes settled compositions; a lone survivor gets exactly 1.
    fn compact(&mut self) {
        let mut kept = 0;
        for i in 0..self.len {
            if self.items[i].weight > SETTLED {
                self.items[kept] = self.items[i];
                kept += 1;
            }
        }
        self.len = kept;
        if kept == 1 {
            self.items[0].weight = 1.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> SegmentGrid {
        SegmentGrid::new(96, 64, 44_100, 44_100).expect("grid")
    }

    #[test]
    fn a_chase_is_a_linear_crossfade_of_one_step_per_frame() {
        let g = grid();
        let mut m = Mixture::empty(Direction::Forward);
        m.snap(Comp::Fallback, &g);
        for k in 1..=8 {
            m.chase(Comp::Seg(1), 1.0 / 8.0, &g);
            assert!((m.weight(Comp::Seg(1)) - k as f64 / 8.0).abs() < 1e-12);
        }
        assert_eq!(
            m.items().count(),
            1,
            "the old composition is gone after 8 frames"
        );
        assert_eq!(m.weight(Comp::Seg(1)), 1.0);
    }

    #[test]
    fn the_composition_that_ends_first_is_drained_first() {
        let g = grid();
        let mut m = Mixture::empty(Direction::Forward);
        m.snap(Comp::Fallback, &g);
        for _ in 0..4 {
            m.chase(Comp::Seg(0), 0.125, &g);
        }
        // Seg(0) ends at frame 96, the fallback never: Seg(0) drains first toward Seg(1).
        m.chase(Comp::Seg(1), 0.125, &g);
        assert!((m.weight(Comp::Seg(0)) - 0.375).abs() < 1e-12);
        assert!((m.weight(Comp::Fallback) - 0.5).abs() < 1e-12);

        let mut back = Mixture::empty(Direction::Backward);
        back.snap(Comp::Seg(1), &g);
        back.chase(Comp::Fallback, 0.5, &g);
        back.chase(Comp::Seg(0), 0.25, &g);
        assert!(
            (back.weight(Comp::Seg(1)) - 0.25).abs() < 1e-12,
            "going backward, Seg(1) (starts at 64) runs out before the fallback"
        );
    }

    #[test]
    fn relabel_merges_and_retain_renormalises() {
        let g = grid();
        let mut m = Mixture::empty(Direction::Forward);
        m.snap(Comp::Blend(1), &g);
        m.chase(Comp::Seg(1), 0.25, &g);
        m.relabel(Comp::Blend(1), Comp::Seg(1), &g);
        assert_eq!(m.items().count(), 1);
        assert_eq!(m.weight(Comp::Seg(1)), 1.0);

        m.chase(Comp::Fallback, 0.25, &g);
        let dropped = m.retain(|c| c != Comp::Seg(1));
        assert!((dropped - 0.75).abs() < 1e-12);
        assert_eq!(m.weight(Comp::Fallback), 1.0);
    }
}
