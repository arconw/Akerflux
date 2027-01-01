//! Lays out wrapped File Diff lines. The selectable text layer of a file decides
//! where its lines break; the colored rows below it are placed to match.

use super::{AppWindow, DiffLayout, DiffToken, DiffWrapped, DiffWrappedLine};
use i_slint_core::item_tree::{ItemRc, ItemWeak};
use i_slint_core::items::{TextCursorAffinity, TextInput, TextWrap};
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::styled_text::get_raw_text;
use i_slint_core::window::WindowInner;
use slint::{Color, ComponentHandle, Model, ModelRc, StyledText, VecModel};
use std::{cell::RefCell, ops::ControlFlow};

/// A longer line, such as minified code, wraps without colors.
const MAX_COLORED_BYTES: usize = 4096;

pub(super) fn bind(ui: &AppWindow) {
    let layout = ui.global::<DiffLayout>();
    let inputs = RefCell::new(Vec::new());
    let weak = ui.as_weak();
    layout.on_wrapped(move |body, width, top, bottom, target| {
        let Some(ui) = weak.upgrade() else {
            return DiffWrapped::default();
        };
        input(&ui, &inputs, &body, width)
            .and_then(|item| wrapped(&ui, &item, top, bottom, target))
            .unwrap_or_default()
    });
    layout.on_line_at(|lines, y| {
        lines
            .iter()
            .find(|line| line.y <= y && y < line.y + line.height)
            .unwrap_or(DiffWrappedLine { row: -1, ..Default::default() })
    });
    layout.on_colored(|tokens, colors| colored(&tokens, &colors));
}

/// The text layer that shows `body` at `width`. Two files with the same body and
/// width break the same way, so either one will do.
fn input(ui: &AppWindow, known: &RefCell<Vec<ItemWeak>>, body: &str, width: f32) -> Option<ItemRc> {
    let shows = |item: &ItemRc| {
        item.downcast::<TextInput>().is_some_and(|input| {
            let input = input.as_pin_ref();
            input.width().get() == width && input.text().as_str() == body
        })
    };
    let find = |items: &[ItemWeak]| items.iter().filter_map(ItemWeak::upgrade).find(shows);
    if let Some(item) = find(&known.borrow()) {
        return Some(item);
    }
    let mut items = Vec::new();
    ItemRc::new_root(WindowInner::from_pub(ui.window()).component()).visit_descendants::<()>(|item| {
        if item.downcast::<TextInput>().is_some_and(|input| {
            let input = input.as_pin_ref();
            input.read_only() && input.wrap() == TextWrap::WordWrap
        }) {
            items.push(item.downgrade());
        }
        ControlFlow::Continue(())
    });
    let item = find(&items);
    *known.borrow_mut() = items;
    item
}

fn wrapped(ui: &AppWindow, item: &ItemRc, top: f32, bottom: f32, target: i32) -> Option<DiffWrapped> {
    let input = item.downcast::<TextInput>()?;
    let input = input.as_pin_ref();
    let text = input.text();
    let height = input.height().get();
    let adapter = WindowInner::from_pub(ui.window()).window_adapter();
    let renderer = adapter.renderer();
    let rect = |offset| {
        renderer.text_input_cursor_rect_for_byte_offset(input, item, offset, TextCursorAffinity::NextCharacter)
    };
    let first = rect(0);
    let y_of = |offset| rect(offset).min_y() - first.min_y();
    let next_line = |offset: usize| text[offset..].find('\n').map(|end| offset + end + 1);

    let start = LogicalPoint::new(0.0, top.clamp(0.0, height));
    let (start, _) = renderer.text_input_byte_offset_for_position(input, item, start);
    let mut offset = text[..start].rfind('\n').map_or(0, |end| end + 1);
    let mut row = text[..offset].bytes().filter(|byte| *byte == b'\n').count() as i32;
    let mut y = y_of(offset);
    let mut lines = Vec::new();
    while y < bottom {
        let next = next_line(offset);
        let end = next.map_or(height, y_of);
        lines.push(DiffWrappedLine { row, y, height: end - y });
        let Some(next) = next else { break };
        (offset, y, row) = (next, end, row + 1);
    }

    let target_y = usize::try_from(target)
        .ok()
        .and_then(|target| (0..target).try_fold(0, |offset, _| next_line(offset)))
        .map_or(0.0, y_of);
    Some(DiffWrapped {
        lines: ModelRc::new(VecModel::from(lines)),
        line_height: first.height(),
        target_y,
    })
}

fn colored(tokens: &ModelRc<DiffToken>, colors: &ModelRc<Color>) -> StyledText {
    let text = tokens.iter().map(|token| token.text.to_string()).collect::<String>();
    if text.len() > MAX_COLORED_BYTES {
        return StyledText::from_plain_text(&text);
    }
    let mut source = String::new();
    for token in tokens.iter() {
        let color = colors.row_data(token.kind as usize).unwrap_or_default().to_argb_u8();
        source.push_str(&format!(
            "<font color=\"#{:02x}{:02x}{:02x}{:02x}\">",
            color.red, color.green, color.blue, color.alpha
        ));
        super::transcript::encode_literal(&token.text, &mut source);
        source.push_str("</font>");
    }
    // The rows must break like the text layer, so the text has to stay the same.
    StyledText::from_markdown(&source)
        .ok()
        .filter(|styled| get_raw_text(styled) == text)
        .unwrap_or_else(|| StyledText::from_plain_text(&text))
}

#[cfg(test)]
mod tests {
    use super::super::{DiffFile, GitPanelModel, Settings, Thread, workspace_file};
    use super::*;
    use crate::git_diff::{DiffLine, LineKind};
    use i_slint_backend_testing::ElementHandle;
    use i_slint_core::items::StyledTextItem;
    use i_slint_core::lengths::SizeLengths;
    use i_slint_core::platform::Clipboard;
    use slint::platform::{Key, WindowEvent};
    use slint::{LogicalPosition, LogicalSize};

    const LONG: &str = "    let path = self.folder.join(format!(\"report-{}-{}.csv\", self.started.format(\"%Y-%m-%d\"), self.name)); // приклад 示例 🦀";

    fn file(path: &str, lines: usize) -> DiffFile {
        let lines = (1..=lines)
            .map(|number| DiffLine {
                kind: [LineKind::Added, LineKind::Context, LineKind::Removed][number % 3],
                old_no: None,
                new_no: Some(number as u32),
                text: match number % 5 {
                    0 => LONG.to_owned(),
                    1 => String::new(),
                    2 => format!("\tif ready {{ {} }}", "step(); ".repeat(12)),
                    3 => "word".repeat(60),
                    _ => format!("let value_{number} = {number};"),
                },
            })
            .collect::<Vec<_>>();
        workspace_file(&crate::git_diff::DiffFile {
            path: path.into(),
            added: lines.len(),
            removed: 0,
            body: lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>().join("\n"),
            lines,
            binary: false,
            truncated: false,
        })
    }

    fn window(files: Vec<DiffFile>, wrap: bool) -> AppWindow {
        let _ = i_slint_core::platform::set_platform(Box::new(
            i_slint_backend_testing::TestingBackend::new(
                i_slint_backend_testing::TestingBackendOptions {
                    mock_time: true,
                    renderer_name: Some("software".into()),
                    ..Default::default()
                },
            ),
        ));
        let ui = AppWindow::new().unwrap();
        bind(&ui);
        ui.on_diff_annotate_reference(|reference| reference);
        ui.global::<Settings>().set_diff_wrap(wrap);
        ui.set_threads(ModelRc::new(VecModel::from(vec![Thread {
            id: "thread-1".into(),
            ..Default::default()
        }])));
        ui.set_current_thread(0);
        ui.set_right_visible(true);
        ui.set_right_tab(2);
        ui.set_diff_files(ModelRc::new(VecModel::from(files)));
        ui.window().set_size(LogicalSize::new(1280.0, 800.0));
        ui.show().unwrap();
        frame(&ui);
        ui
    }

    fn frame(ui: &AppWindow) {
        i_slint_backend_testing::mock_elapsed_time(std::time::Duration::from_millis(600));
        ui.window().take_snapshot().unwrap();
    }

    fn all(ui: &AppWindow, id: &str) -> Vec<ElementHandle> {
        ElementHandle::find_by_element_id(ui, id).collect()
    }

    fn one(ui: &AppWindow, id: &str) -> ElementHandle {
        all(ui, id).into_iter().next().unwrap_or_else(|| panic!("missing {id}"))
    }

    /// Whether the horizontal scrollbar takes its place under the list.
    fn sideways(ui: &AppWindow) -> bool {
        one(ui, "DiffPane::file-list").size().height < one(ui, "DiffPane::file-view").size().height
    }

    /// Top and height of the shown rows, relative to the list.
    fn rows(ui: &AppWindow) -> Vec<(f32, f32)> {
        let top = one(ui, "DiffPane::file-list").absolute_position().y;
        let mut rows = ElementHandle::find_by_element_type_name(ui, "DiffRow")
            .map(|row| (row.absolute_position().y - top, row.size().height))
            .collect::<Vec<_>>();
        rows.sort_by(|left, right| left.0.total_cmp(&right.0));
        rows
    }

    /// The colored rows must break exactly where the selectable layer does.
    fn assert_colored_rows_fit(ui: &AppWindow) {
        let adapter = WindowInner::from_pub(ui.window()).window_adapter();
        let mut wrapped = 0;
        ItemRc::new_root(WindowInner::from_pub(ui.window()).component()).visit_descendants::<()>(|item| {
            if let Some(text) = item.downcast::<StyledTextItem>()
                && get_raw_text(&text.as_pin_ref().text()).contains("let ")
            {
                let size = item.geometry().size;
                let needed = adapter.renderer().text_size(
                    text.as_pin_ref(),
                    item,
                    Some(size.width_length()),
                    TextWrap::WordWrap,
                );
                assert!((needed.height - size.height).abs() <= 1.0, "{needed:?} in {size:?}");
                wrapped += usize::from(size.height > 30.0);
            }
            ControlFlow::Continue(())
        });
        assert!(wrapped > 0, "a colored line wraps");
    }

    fn control(ui: &AppWindow, key: &str) {
        for (text, pressed) in [
            (Key::Control.into(), true),
            (key.into(), true),
            (key.into(), false),
            (Key::Control.into(), false),
        ] {
            ui.window().dispatch_event(if pressed {
                WindowEvent::KeyPressed { text }
            } else {
                WindowEvent::KeyReleased { text }
            });
        }
    }

    #[test]
    fn wrapped_lines_take_the_rows_of_the_selectable_text() {
        let source = file("src/export.rs", 60);
        let ui = window(vec![source.clone(), file("src/other.rs", 7)], true);
        frame(&ui);
        let list = one(&ui, "DiffPane::file-list");
        assert!(!sideways(&ui));

        for step in 0..12 {
            let rows = rows(&ui);
            for pair in rows.windows(2).filter(|pair| pair[1].0 - pair[0].0 - pair[0].1 < 30.0) {
                assert!((pair[0].0 + pair[0].1 - pair[1].0).abs() <= 0.1, "{pair:?} at step {step}");
            }
            assert!(rows.iter().any(|row| row.1 > 30.0), "long lines wrap at step {step}");
            assert!(rows.iter().any(|row| row.1 < 30.0), "short lines do not at step {step}");
            assert!(rows.len() < 60, "only the visible rows exist");
            assert_colored_rows_fit(&ui);
            list.scroll(0.0, -150.0);
            frame(&ui);
        }
        frame(&ui);
        list.scroll(0.0, 1_000_000.0);
        frame(&ui);

        // Line 3 fills several rows; each of them belongs to it.
        let third = rows(&ui)[2];
        let left = list.absolute_position();
        for y in [third.0 + 3.0, third.0 + third.1 - 3.0] {
            ui.window().dispatch_event(WindowEvent::PointerMoved {
                position: LogicalPosition::new(left.x + 200.0, left.y + y),
            });
            let ask = one(&ui, "DiffBody::ask-line");
            assert_eq!(ask.accessible_label().unwrap(), "Ask about line 3");
            assert!((ask.absolute_position().y - left.y - third.0).abs() <= 4.0);
        }

        let (position, button) = (
            LogicalPosition::new(left.x + 200.0, left.y + third.0 + 3.0),
            slint::platform::PointerEventButton::Left,
        );
        ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        control(&ui, "a");
        control(&ui, "c");
        frame(&ui);
        let clipboard = WindowInner::from_pub(ui.window()).context().platform();
        let copied = clipboard.clipboard_text(Clipboard::DefaultClipboard);
        assert_eq!(copied.unwrap(), source.body.as_str(), "wrapping adds no line breaks");

        let before = one(&ui, "DiffPane::sections").size().height;
        // Wider, but still narrow enough for the long lines to wrap.
        ui.set_right_width(468.0);
        frame(&ui);
        assert!(one(&ui, "DiffPane::sections").size().height < before);
        assert_colored_rows_fit(&ui);
    }

    #[test]
    fn a_link_reveals_its_line_among_wrapped_ones() {
        let ui = window(vec![file("src/export.rs", 200)], true);
        let git = ui.global::<GitPanelModel>();
        git.set_diff_reveal_path("src/export.rs".into());
        git.set_diff_reveal_row(149);
        git.set_diff_reveal_token(1);
        frame(&ui);
        let list = one(&ui, "DiffPane::file-list");
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: LogicalPosition::new(
                list.absolute_position().x + 200.0,
                list.absolute_position().y + list.size().height / 3.0 + 4.0,
            ),
        });
        let ask = one(&ui, "DiffBody::ask-line");
        assert_eq!(ask.accessible_label().unwrap(), "Ask about line 150");
    }

    #[test]
    fn unwrapped_code_scrolls_sideways_under_fixed_headers() {
        let ui = window(vec![file("src/export.rs", 60), file("src/other.rs", 7)], false);
        frame(&ui);
        let list = one(&ui, "DiffPane::file-list");
        let input = || one(&ui, "DiffBody::text-input").absolute_position().x;
        let header = || one(&ui, "FileSection::header").absolute_position().x;
        assert!(sideways(&ui));
        assert!(rows(&ui).windows(2).all(|pair| (pair[0].1 - pair[1].1).abs() < 0.1));

        let (start, fixed) = (input(), header());
        list.scroll(-120.0, 0.0);
        frame(&ui);
        assert!((start - input() - 120.0).abs() <= 1.0);
        assert_eq!(header(), fixed);

        // Dragging a selection over the right edge brings more of the line into view.
        let (view, button) = (list.absolute_position(), slint::platform::PointerEventButton::Left);
        let third = rows(&ui)[2].0 + view.y + 5.0;
        let before = input();
        let position = LogicalPosition::new(view.x + 200.0, third);
        ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        let position = LogicalPosition::new(view.x + list.size().width + 40.0, third);
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        frame(&ui);
        assert!((20.0..=70.0).contains(&(before - input())), "moved by {}", before - input());

        list.scroll(-1_000_000.0, 0.0);
        frame(&ui);
        let code = one(&ui, "DiffBody::code");
        let text = one(&ui, "DiffBody::text-input");
        let hidden = text.absolute_position().x + text.size().width
            - code.absolute_position().x - code.size().width;
        assert!((-10.0..=0.5).contains(&hidden), "the longest line ends in view: {hidden}");

        ui.global::<Settings>().set_diff_wrap(true);
        frame(&ui);
        assert_eq!(input(), start, "wrapping starts at the first column");
        assert!(!sideways(&ui));
        assert_colored_rows_fit(&ui);

        ui.global::<Settings>().set_diff_wrap(false);
        ui.set_diff_files(ModelRc::new(VecModel::from(vec![file("src/short.rs", 1)])));
        frame(&ui);
        assert!(!sideways(&ui), "nothing to scroll when every line fits");
    }
}
