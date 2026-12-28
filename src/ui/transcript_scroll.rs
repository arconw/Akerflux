//! Connect the transcript model to its scroll view and measured row window.

use super::{AppWindow, TranscriptModel, TranscriptScroll};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::rc::Rc;

pub(super) fn publish(ui: &AppWindow, transcript: &TranscriptModel) {
    let heights = transcript.heights.borrow();
    let metrics = ui.global::<TranscriptScroll>();
    metrics.set_indexed(!heights.is_empty());
    metrics.set_total(heights.total());
    let distance = heights.before();
    let delta = distance - metrics.get_before();
    if delta != 0.0 {
        metrics.set_correction(metrics.get_correction() + delta);
        metrics.set_before(distance);
    }
    if heights.has_pending() {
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
            heights.anchor(offset);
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
        let samples = ui.global::<TranscriptScroll>().get_samples();
        let rows = heights.batch(samples.iter(), scrolling);
        drop(heights);
        let metrics = ui.global::<TranscriptScroll>();
        metrics.set_measuring(!rows.is_empty());
        metrics.set_samples(ModelRc::new(VecModel::from(rows)));
    });
}
