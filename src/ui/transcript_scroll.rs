//! Pixel coordinates for the virtual transcript. ListView's content height
//! extrapolates the current screen, so it cannot serve as a scroll range.

use super::{AppWindow, TranscriptModel, TranscriptScroll, TranscriptWindow};
use crate::domain::MessageId;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::rc::Rc;

const INITIAL_HEIGHT: f64 = 80.0;

/// A sum tree over the current message order. Point updates, the distance
/// before a row and the inverse lookup all visit one path through the tree.
#[derive(Default)]
pub(super) struct Heights {
    sums: Vec<f64>,
    measured: Vec<bool>,
    pending: Vec<usize>,
    top: (usize, f32),
}

impl Heights {
    fn base(&self) -> usize {
        self.sums.len() / 2
    }

    pub(super) fn reset(&mut self, len: usize) {
        let base = len.next_power_of_two();
        self.sums = vec![0.0; base * 2];
        self.sums[base..base + len].fill(INITIAL_HEIGHT);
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

    fn remeasure(&mut self) {
        self.measured.fill(false);
        self.pending = (0..self.measured.len()).collect();
    }

    pub(super) fn reorder(
        &mut self,
        old: impl Iterator<Item = (MessageId, u64)>,
        new: impl ExactSizeIterator<Item = (MessageId, u64)>,
    ) {
        let previous: HashMap<_, _> = old
            .enumerate()
            .map(|(i, (id, revision))| (id, (i, revision)))
            .collect();
        let mut next = Self::default();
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
                *height = INITIAL_HEIGHT;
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

    fn record(&mut self, row: usize, height: f32) {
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

    fn total(&self) -> f32 {
        self.sums.get(1).copied().unwrap_or_default() as f32
    }

    fn before(&self) -> f32 {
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

    fn window(&self, offset: f32, viewport: f32) -> TranscriptWindow {
        if self.measured.is_empty() {
            return TranscriptWindow::default();
        }
        let first = self.locate(offset).0.saturating_sub(2);
        let end = (self.locate(offset + viewport).0 + 3).min(self.measured.len());
        TranscriptWindow {
            first: first as i32,
            count: (end - first) as i32,
            top: self.prefix(first),
        }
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

pub(super) fn publish(ui: &AppWindow, transcript: &TranscriptModel) {
    let heights = transcript.heights.borrow();
    let metrics = ui.global::<TranscriptScroll>();
    metrics.set_indexed(!heights.measured.is_empty());
    metrics.set_total(heights.total());
    let distance = heights.before();
    let delta = distance - metrics.get_before();
    if delta != 0.0 {
        metrics.set_correction(metrics.get_correction() + delta);
        metrics.set_before(distance);
    }
    if !heights.pending.is_empty() {
        metrics.set_measuring(true);
    }
}

pub(super) fn attach(ui: &AppWindow, transcript: Rc<TranscriptModel>) {
    let metrics = ui.global::<TranscriptScroll>();
    let weak = ui.as_weak();
    metrics.on_measured({
        let (weak, transcript) = (weak.clone(), transcript.clone());
        move |row, height| {
            let Some(ui) = weak.upgrade() else { return };
            transcript.heights.borrow_mut().record(row as usize, height);
            publish(&ui, &transcript);
        }
    });
    metrics.on_top({
        let (weak, transcript) = (weak.clone(), transcript.clone());
        move |offset| {
            let Some(ui) = weak.upgrade() else { return };
            let mut heights = transcript.heights.borrow_mut();
            heights.top = heights.locate(offset);
            ui.global::<TranscriptScroll>().set_before(heights.before());
        }
    });
    metrics.on_window({
        let transcript = transcript.clone();
        move |offset, viewport, _total| transcript.heights.borrow().window(offset, viewport)
    });
    // Insert and remove only the rows crossing the viewport boundary.
    // Replacing the whole model would lay out large outputs on every frame.
    let slots = transcript.visible.clone();
    let source = transcript.clone();
    metrics.set_slots(ModelRc::from(slots.clone()));
    metrics.on_display(move |first, count| {
        let end = first + count;
        let slot = |row| source.visible_item(row);
        while slots.row_data(0).is_some_and(|item| item.row_index < first) {
            slots.remove(0);
        }
        while let Some(last) = slots.row_count().checked_sub(1) {
            if slots.row_data(last).unwrap().row_index < end {
                break;
            }
            slots.remove(last);
        }
        if let Some(head) = slots.row_data(0) {
            for i in (first..head.row_index).rev() {
                slots.insert(0, slot(i));
            }
        }
        for i in first + slots.row_count() as i32..end {
            slots.push(slot(i));
        }
    });
    metrics.on_reflow({
        let (weak, transcript) = (weak.clone(), transcript.clone());
        move || {
            let Some(ui) = weak.upgrade() else { return };
            transcript.heights.borrow_mut().remeasure();
            publish(&ui, &transcript);
        }
    });
    metrics.on_measure_more(move |scrolling| {
        let Some(ui) = weak.upgrade() else { return };
        let mut heights = transcript.heights.borrow_mut();
        // A busy renderer may not have laid out the previous batch yet.
        // Never discard those pending measurements on the next timer tick.
        for row in ui.global::<TranscriptScroll>().get_samples().iter() {
            if heights.measured.get(row as usize) == Some(&false) {
                heights.pending.push(row as usize);
            }
        }
        // Leave most of the frame for visible delegates during input.
        let rows: Vec<_> = std::iter::from_fn(|| heights.next_unmeasured())
            .take(if scrolling { 4 } else { 12 })
            .map(|row| row as i32)
            .collect();
        drop(heights);
        let metrics = ui.global::<TranscriptScroll>();
        metrics.set_measuring(!rows.is_empty());
        metrics.set_samples(ModelRc::new(VecModel::from(rows)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_include_each_tall_row_once_and_ignore_empty_rows() {
        let mut heights = Heights::default();
        heights.reset(5);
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
        let mut h = Heights::default();
        h.reset(4);
        for i in 0..4 {
            h.record(i, 50.);
        }
        h.top = (2, 10.);
        let ids = |v: u64| (MessageId::new(v), 0);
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
                .map(|id| (MessageId::new(id), u64::from(id == 3))),
        );
        assert_eq!(h.top, (3, 10.));
        assert_eq!(h.pending, [3, 4, 5]);
        h.reset(0);
        assert_eq!(h.total(), 0.);
        assert_eq!(h.before(), 0.);
    }
}
