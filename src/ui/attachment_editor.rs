use super::{AppWindow, AttachmentEditorLayout, AttachmentLinkFragment, DraftAttachment};
use i_slint_core::accessibility::AccessibleStringProperty;
use i_slint_core::cursor::MouseCursorInner;
use i_slint_core::input::MouseEvent;
use i_slint_core::item_tree::{ItemRc, ItemWeak};
use i_slint_core::items::{Item, PointerEventKind, TextCursorAffinity, TextInput};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::properties::evaluate_no_tracking;
use i_slint_core::renderer::RendererSealed;
use i_slint_core::window::WindowInner;
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use unicode_segmentation::UnicodeSegmentation;

pub(super) fn bind(ui: &AppWindow) {
    let layout = ui.global::<AttachmentEditorLayout>();
    let editors = Rc::new(RefCell::new(HashMap::new()));
    layout.on_fragments({
        let weak = ui.as_weak();
        let editors = editors.clone();
        move |label, text, cards, markdown, width, height, _, _, _| {
            let Some(ui) = weak.upgrade() else {
                return ModelRc::default();
            };
            if width <= 0.0 || height <= 0.0 {
                return ModelRc::default();
            }
            let links = ranges(&text, &cards, markdown);
            // Slint tracks the text, geometry and font inputs to this callback.
            // Shaping also reads the caret and selection, which must not replace
            // the link surfaces during a pointer gesture.
            evaluate_no_tracking(|| {
                let Some(item) = editor(&ui, &editors, &label) else {
                    return ModelRc::default();
                };
                let window = WindowInner::from_pub(ui.window());
                let adapter = window.window_adapter();
                ModelRc::new(VecModel::from(fragments(
                    adapter.renderer(),
                    &item,
                    &text,
                    links,
                    width,
                )))
            })
        }
    });
    let weak = ui.as_weak();
    layout.on_editor_pointer(move |label, event, point| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(item) = editor(&ui, &editors, &label) else { return };
        let Some(input) = item.downcast::<TextInput>() else { return };
        let window = WindowInner::from_pub(ui.window());
        let position = LogicalPoint::new(point.x, point.y);
        let button = event.button;
        let touch_finger_id = event.touch_finger_id;
        let mouse = match event.kind {
            PointerEventKind::Down => MouseEvent::Pressed {
                position,
                button,
                touch_finger_id,
                click_count: 0,
                event_time: None,
            },
            PointerEventKind::Up => MouseEvent::Released {
                position,
                button,
                touch_finger_id,
                click_count: 0,
                event_time: None,
            },
            PointerEventKind::Move => MouseEvent::Moved {
                position,
                touch_finger_id,
                event_time: None,
                history: Default::default(),
            },
            PointerEventKind::Cancel => MouseEvent::Exit,
            _ => return,
        };
        // The link surface only adds hover and preview. Let the native editor
        // process the same gesture for caret placement, selection and focus.
        input.as_pin_ref().input_event(
            &mouse,
            &window.window_adapter(),
            &item,
            &mut MouseCursorInner::default(),
        );
    });
}

fn editor(
    ui: &AppWindow,
    editors: &RefCell<HashMap<SharedString, ItemWeak>>,
    label: &SharedString,
) -> Option<ItemRc> {
    if let Some(item) = editors.borrow().get(label).and_then(ItemWeak::upgrade)
        && item.accessible_string_property(AccessibleStringProperty::Label).as_ref() == Some(label)
    {
        return Some(item);
    }
    let root = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
    let item = find_editor(root, label)?;
    editors.borrow_mut().insert(label.clone(), item.downgrade());
    Some(item)
}

// This runs in a Slint binding, where asking the window to instantiate its
// repeaters again could re-enter the binding that is being evaluated.
pub(super) fn find_editor(item: ItemRc, label: &SharedString) -> Option<ItemRc> {
    if item.downcast::<TextInput>().is_some()
        && item.accessible_string_property(AccessibleStringProperty::Label).as_ref() == Some(label)
    {
        return Some(item);
    }
    let mut child = item.first_child();
    while let Some(item) = child {
        if let Some(editor) = find_editor(item.clone(), label) {
            return Some(editor);
        }
        child = item.next_sibling();
    }
    None
}

fn ranges(text: &str, cards: &ModelRc<DraftAttachment>, markdown: bool) -> Vec<(usize, Range<usize>)> {
    if markdown {
        return crate::issues::file_links(text)
            .into_iter()
            .enumerate()
            .map(|(card, link)| (card, link.range))
            .collect();
    }
    let mut links = Vec::new();
    for (card, attachment) in cards.iter().enumerate() {
        let marker = attachment.marker;
        if !marker.is_empty() {
            links.extend(text.match_indices(marker.as_str()).map(|(start, matched)| {
                (card, start..start + matched.len())
            }));
        }
    }
    links
}

fn fragments(
    renderer: &dyn RendererSealed,
    item: &ItemRc,
    text: &str,
    links: Vec<(usize, Range<usize>)>,
    width: f32,
) -> Vec<AttachmentLinkFragment> {
    let Some(input) = item.downcast::<TextInput>() else {
        return Vec::new();
    };
    let input = input.as_pin_ref();
    let mut result = Vec::new();
    for (card, range) in links {
        let mut glyphs = Vec::new();
        // The two affinities put each grapheme on the correct side of a soft
        // wrap or a change in text direction.
        for (start, grapheme) in text[range.clone()].grapheme_indices(true) {
            let start = range.start + start;
            let end = start + grapheme.len();
            let first = renderer.text_input_cursor_rect_for_byte_offset(
                input,
                item,
                start,
                TextCursorAffinity::NextCharacter,
            );
            let last = renderer.text_input_cursor_rect_for_byte_offset(
                input,
                item,
                end,
                TextCursorAffinity::PreviousCharacter,
            );
            let left = first.min_x().min(last.min_x()).clamp(0.0, width);
            let right = first.min_x().max(last.min_x()).clamp(0.0, width);
            if first.min_y() == last.min_y() && right > left {
                glyphs.push(AttachmentLinkFragment {
                    card: card as i32,
                    x: left,
                    y: first.min_y(),
                    width: right - left,
                    height: first.height(),
                });
            }
        }
        glyphs.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
        for fragment in glyphs {
            if let Some(previous) = result.last_mut()
                && merge(previous, &fragment)
            {
                continue;
            }
            result.push(fragment);
        }
    }
    result
}

fn merge(previous: &mut AttachmentLinkFragment, next: &AttachmentLinkFragment) -> bool {
    if previous.card == next.card
        && previous.y == next.y
        && previous.height == next.height
        && previous.x <= next.x
        && next.x <= previous.x + previous.width + 0.01
    {
        previous.width = previous.width.max(next.x + next.width - previous.x);
        true
    } else {
        false
    }
}
