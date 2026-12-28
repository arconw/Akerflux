//! Height index for a virtual VerticalScrollView. Indices follow display
//! order. Stable keys and revisions let a refresh retain measured rows.

use super::ScrollWindow;
use std::collections::HashMap;
use std::hash::Hash;

/// A sum tree over the current row order. Point updates, the distance
/// before a row and the inverse lookup all visit one path through the tree.
#[derive(Default)]
pub(super) struct RowHeights {
    estimate: f64,
    sums: Vec<f64>,
    measured: Vec<bool>,
    pending: Vec<usize>,
    top: (usize, f32),
}

impl RowHeights {
    fn base(&self) -> usize {
        self.sums.len() / 2
    }

    pub(super) fn reset(&mut self, len: usize, estimate: f32) {
        self.estimate = f64::from(estimate.max(1.));
        let base = len.next_power_of_two();
        self.sums = vec![0.0; base * 2];
        self.sums[base..base + len].fill(self.estimate);
        self.rebuild();
        self.top = (0, 0.0);
        self.measured.resize(len, false);
        self.remeasure();
    }

    fn rebuild(&mut self) {
        for i in (1..self.base()).rev() {
            self.sums[i] = self.sums[2 * i] + self.sums[2 * i + 1];
        }
    }

    pub(super) fn remeasure(&mut self) {
        self.measured.fill(false);
        self.pending = (0..self.measured.len()).collect();
    }

    pub(super) fn reorder<K: Eq + Hash>(
        &mut self,
        old: impl Iterator<Item = (K, u64)>,
        new: impl ExactSizeIterator<Item = (K, u64)>,
    ) {
        let previous: HashMap<_, _> = old
            .enumerate()
            .map(|(i, (id, revision))| (id, (i, revision)))
            .collect();
        let mut next = Self {
            estimate: self.estimate,
            ..Self::default()
        };
        let len = new.len();
        let base = len.next_power_of_two();
        next.sums = vec![0.0; base * 2];
        next.measured = vec![false; len];
        for (row, (id, revision)) in new.enumerate() {
            let height = &mut next.sums[base + row];
            if let Some(&(i, old_revision)) = previous.get(&id) {
                if i == self.top.0 {
                    next.top = (row, self.top.1);
                }
                // Keep the old extent until a changed row is measured again.
                // A new first or last row also has different padding.
                *height = self.sums[self.base() + i];
                next.measured[row] = self.measured[i]
                    && old_revision == revision
                    && (i == 0) == (row == 0)
                    && (i + 1 == self.measured.len()) == (row + 1 == len);
            } else {
                *height = self.estimate;
            }
            if !next.measured[row] {
                next.pending.push(row);
            }
        }
        next.rebuild();
        *self = next;
    }

    pub(super) fn invalidate(&mut self, row: usize) {
        if let Some(valid) = self.measured.get_mut(row)
            && std::mem::take(valid)
        {
            self.pending.push(row);
        }
    }

    pub(super) fn record(&mut self, row: usize, height: f32) {
        if row >= self.measured.len() || !height.is_finite() || height < 0.0 {
            return;
        }
        let mut node = self.base() + row;
        self.measured[row] = true;
        self.sums[node] = f64::from(height);
        while node > 1 {
            node /= 2;
            self.sums[node] = self.sums[node * 2] + self.sums[node * 2 + 1];
        }
    }

    pub(super) fn total(&self) -> f32 {
        self.sums.get(1).copied().unwrap_or_default() as f32
    }

    pub(super) fn before(&self) -> f32 {
        self.prefix(self.top.0) + self.top.1
    }

    fn prefix(&self, row: usize) -> f32 {
        let mut node = self.base() + row;
        let mut distance = 0.0;
        while node > 1 {
            if node % 2 == 1 {
                distance += self.sums[node - 1];
            }
            node /= 2;
        }
        distance as f32
    }

    pub(super) fn locate(&self, offset: f32) -> (usize, f32) {
        let mut node = 1;
        let mut rest = f64::from(offset.max(0.0));
        while node < self.base() {
            node *= 2;
            if rest >= self.sums[node] && self.sums[node + 1] > 0.0 {
                rest -= self.sums[node];
                node += 1;
            }
        }
        let Some(&height) = self.sums.get(node) else {
            return (0, 0.0);
        };
        (node - self.base(), rest.min(height) as f32)
    }

    pub(super) fn window(&self, offset: f32, viewport: f32) -> ScrollWindow {
        if self.measured.is_empty() {
            return ScrollWindow::default();
        }
        let first = self.locate(offset).0.saturating_sub(2);
        let end = (self.locate(offset + viewport).0 + 3).min(self.measured.len());
        ScrollWindow {
            first: first as i32,
            count: (end - first) as i32,
            top: self.prefix(first),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.measured.is_empty()
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(super) fn anchor(&mut self, offset: f32) {
        self.top = self.locate(offset);
    }

    /// The renderer may not have laid out the previous batch yet. Retry any
    /// missing reports and leave most of the frame for visible rows on input.
    pub(super) fn batch(
        &mut self,
        previous: impl Iterator<Item = i32>,
        scrolling: bool,
    ) -> Vec<i32> {
        for row in previous {
            if self.measured.get(row as usize) == Some(&false) {
                self.pending.push(row as usize);
            }
        }
        std::iter::from_fn(|| self.next_unmeasured())
            .take(if scrolling { 4 } else { 12 })
            .map(|row| row as i32)
            .collect()
    }

    fn next_unmeasured(&mut self) -> Option<usize> {
        while let Some(row) = self.pending.pop() {
            if !self.measured[row] {
                return Some(row);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_can_retry_skipped_frames_and_keep_its_anchor() {
        let mut h = RowHeights::default();
        h.reset(1000, 35.);
        assert_eq!(h.total(), 35_000.);
        h.anchor(15_003.);
        let first = h.batch(std::iter::empty(), true);
        let retry = h.batch(first.iter().copied(), false);
        assert!(first.iter().all(|row| retry.contains(row)));
        assert!(retry.len() > first.len());
        h.record(8, 95.);
        assert_eq!(h.before(), 15_063.);
        let window = h.window(h.before(), 600.);
        assert_eq!(window.first, 426);
        assert!(window.count < 25);
        assert_eq!(window.top, 426. * 35. + 60.);
    }

    #[test]
    fn distances_include_each_tall_row_once_and_ignore_empty_rows() {
        let mut heights = RowHeights::default();
        heights.reset(5, 65.);
        for (row, height) in [40., 5000., 0., 60., 70.].into_iter().enumerate() {
            heights.record(row, height);
        }
        assert_eq!(heights.total(), 5170.);
        assert_eq!(heights.locate(1040.), (1, 1000.));
        assert_eq!(heights.locate(5040.), (3, 0.));
        assert_eq!(heights.locate(9000.), (4, 70.));
        heights.top = (3, 12.);
        assert_eq!(heights.before(), 5052.);
        heights.record(1, 50.);
        assert_eq!(heights.before(), 102.);
        assert_eq!(heights.total(), 220.);
        assert_eq!(heights.locate(102.), (3, 12.));
    }

    #[test]
    fn editing_or_inserting_rows_preserves_the_anchor_and_remeasures_changes() {
        let mut h = RowHeights::default();
        h.reset(4, 42.);
        for i in 0..4 {
            h.record(i, 50.);
        }
        h.top = (2, 10.);
        let ids = |v: u64| (v, 0);
        h.reorder((1..=4).map(ids), [1, 5, 2, 3, 4].into_iter().map(ids));
        assert_eq!(h.top, (3, 10.));
        assert_eq!(h.next_unmeasured(), Some(1));
        assert_eq!(h.next_unmeasured(), None);
        h.invalidate(2);
        assert_eq!(h.next_unmeasured(), Some(2));
        h.record(2, 50.);
        h.record(1, 200.);
        assert_eq!(h.before(), 310.);
        h.reorder(
            [1, 5, 2, 3, 4].into_iter().map(ids),
            [1, 5, 2, 3, 4, 6]
                .into_iter()
                .map(|id| (id, u64::from(id == 3))),
        );
        assert_eq!(h.top, (3, 10.));
        assert_eq!(h.pending, [3, 4, 5]);
        h.reset(0, 42.);
        assert_eq!(h.total(), 0.);
        assert_eq!(h.before(), 0.);
    }
}
