use super::{AppWindow, Controller, Shared, State, ViewState};
use crate::domain::ThreadId;
use crate::ui::{IssuesModel, VoiceSpace, attachment_editor::find_editor, issues};
use i_slint_core::input::{InternalKeyEvent, KeyEvent, KeyEventType};
use i_slint_core::item_tree::{ItemRc, ItemWeak};
use i_slint_core::items::{Item, TextInput};
use i_slint_core::window::WindowInner;
use slint::{ComponentHandle, SharedString, platform::Key};

#[derive(Default)]
pub(super) struct SpaceDictation {
    pending: Option<Editor>,
    pub(super) target: Option<Editor>,
    consumed: bool,
}

impl SpaceDictation {
    pub(super) fn clear_pending(&mut self) {
        if let Some(editor) = self.pending.take() {
            editor.clear_preview();
            self.consumed = true;
        }
    }

    pub(super) fn clear_target(&mut self) {
        if let Some(editor) = self.target.take() {
            editor.clear_preview();
        }
    }

    pub(super) fn validate(&mut self, ui: &AppWindow, chat: Option<ThreadId>) -> bool {
        if self.pending.as_ref().is_some_and(|editor| {
            !editor.is_at_caret(ui, chat) || !editor.preview_is(" ")
        }) {
            self.clear_pending();
        }
        self.target.as_ref().is_none_or(|editor| {
            editor.is_at_caret(ui, chat) && editor.preview_is("  ")
        })
    }
}

pub(super) struct Editor {
    item: ItemWeak,
    label: SharedString,
    context: Context,
    text: SharedString,
    anchor: i32,
    cursor: i32,
}

#[derive(PartialEq, Eq)]
enum Context {
    Chat(Option<ThreadId>),
    Issue(i32),
}

impl Context {
    fn current(ui: &AppWindow, chat: Option<ThreadId>) -> Self {
        let model = ui.global::<IssuesModel>();
        if model.get_open() {
            Self::Issue(model.get_number())
        } else {
            Self::Chat(chat)
        }
    }
}

impl Editor {
    fn new(ui: &AppWindow, chat: Option<ThreadId>, label: SharedString) -> Option<Self> {
        let root = ItemRc::new_root(WindowInner::from_pub(ui.window()).component());
        let item = find_editor(root, &label)?;
        let input = item.downcast::<TextInput>()?;
        let input = input.as_pin_ref();
        if !input.has_focus() || !input.preedit_text().is_empty() {
            return None;
        }
        Some(Self {
            item: item.downgrade(),
            label,
            context: Context::current(ui, chat),
            text: input.text(),
            anchor: input.anchor_position_byte_offset(),
            cursor: input.cursor_position_byte_offset(),
        })
    }

    fn is_at_caret(&self, ui: &AppWindow, chat: Option<ThreadId>) -> bool {
        self.context == Context::current(ui, chat)
            && self.item.upgrade()
                .and_then(|item| item.downcast::<TextInput>())
                .is_some_and(|input| {
                    let input = input.as_pin_ref();
                    input.enabled()
                        && input.has_focus()
                        && input.text() == self.text
                        && input.anchor_position_byte_offset() == self.anchor
                        && input.cursor_position_byte_offset() == self.cursor
                })
    }

    fn preview_is(&self, spaces: &str) -> bool {
        self.item.upgrade()
            .and_then(|item| item.downcast::<TextInput>())
            .is_some_and(|input| input.as_pin_ref().preedit_text() == spaces)
    }

    // Display the spaces inline without putting temporary text in the draft
    // or its undo history.
    fn show_preview(&self, spaces: &str) {
        let Some(item) = self.item.upgrade() else { return };
        let Some(input) = item.downcast::<TextInput>() else { return };
        let Some(window) = item.window_adapter() else { return };
        let end = spaces.len() as i32;
        let event = InternalKeyEvent {
            event_type: KeyEventType::UpdateComposition,
            preedit_text: spaces.into(),
            preedit_selection: (!spaces.is_empty()).then_some(end..end),
            ..Default::default()
        };
        input.as_pin_ref().key_event(&event, &window, &item);
    }

    pub(super) fn clear_preview(&self) {
        if self.preview_is(" ") || self.preview_is("  ") {
            self.show_preview("");
        }
    }

    pub(super) fn insert(&self, ui: &AppWindow, chat: Option<ThreadId>, text: &str) {
        if self.context != Context::current(ui, chat) || text.is_empty() {
            return;
        }
        let Some(item) = self.item.upgrade() else { return };
        let Some(input) = item.downcast::<TextInput>() else { return };
        let input = input.as_pin_ref();
        if !input.enabled() || input.read_only() || !input.preedit_text().is_empty() {
            return;
        }
        let replacement_range = (input.text() == self.text).then(|| {
            let cursor = input.cursor_position_byte_offset();
            (self.anchor.min(self.cursor) - cursor)..(self.anchor.max(self.cursor) - cursor)
        });
        let mut key_event = KeyEvent::default();
        key_event.text = text.into();
        let event = InternalKeyEvent {
            key_event,
            event_type: KeyEventType::CommitComposition,
            replacement_range,
            ..Default::default()
        };
        input.key_event(&event, &WindowInner::from_pub(ui.window()).window_adapter(), &item);
    }
}

fn modifier_key(event: &KeyEvent) -> bool {
    [Key::Shift, Key::ShiftR, Key::Control, Key::ControlR, Key::Alt, Key::AltGr, Key::Meta, Key::MetaR]
        .into_iter()
        .map(char::from)
        .any(|modifier| event.text.starts_with(modifier))
}

pub(super) fn bind(ui: &AppWindow, controller: Shared<Controller>, view: &Shared<ViewState>) {
    let model = ui.global::<VoiceSpace>();
    model.on_press({
        let (weak, view) = (ui.as_weak(), view.clone());
        move |label, reply, event| {
            let Some(ui) = weak.upgrade() else { return false };
            if event.text != " " {
                if modifier_key(&event) {
                    return false;
                }
                let (chat, pending, recording) = {
                    let mut state = view.borrow_mut();
                    let recording = state.voice.state == State::Recording
                        && state.voice.space.target.is_some();
                    let pending = state.voice.space.pending.take();
                    state.voice.space.consumed |= pending.is_some();
                    (state.current, pending, recording)
                };
                if let Some(editor) = pending {
                    editor.clear_preview();
                    if editor.label == label && editor.is_at_caret(&ui, chat) {
                        editor.insert(&ui, chat, " ");
                    }
                }
                if recording {
                    ui.invoke_voice_cancel();
                    return event.text == SharedString::from(Key::Escape);
                }
                return false;
            }

            let mut state = view.borrow_mut();
            if event.repeat && state.voice.space.consumed {
                return true;
            }
            if !event.repeat {
                state.voice.space.clear_pending();
                state.voice.space.consumed = false;
            }
            let mods = event.modifiers;
            if mods.alt
                || mods.control
                || mods.meta
                || mods.shift
                || !state.voice.available
                || state.voice.animating()
            {
                return event.repeat && state.voice.space.pending.is_some();
            }
            if !event.repeat {
                if let Some(editor) = Editor::new(&ui, state.current, label) {
                    editor.show_preview(" ");
                    state.voice.space.pending = Some(editor);
                    return true;
                }
                return false;
            }
            let Some(editor) = state.voice.space.pending.take() else { return false };
            state.voice.space.consumed = true;
            if editor.label != label
                || !editor.is_at_caret(&ui, state.current)
                || !editor.preview_is(" ")
            {
                editor.clear_preview();
                return true;
            }
            if matches!(editor.context, Context::Issue(_)) {
                issues::aim_voice(&ui, &mut state.issues, reply);
            }
            let controller = controller.borrow();
            let settings = controller.voice_settings();
            let roots = controller.voice_roots();
            state.voice.start(settings, roots);
            if state.voice.state == State::Recording {
                editor.show_preview("  ");
                state.voice.space.target = Some(editor);
            } else {
                editor.clear_preview();
            }
            state.voice.sync(&ui, settings, roots);
            true
        }
    });
    model.on_release({
        let (weak, view) = (ui.as_weak(), view.clone());
        move |label| {
            let Some(ui) = weak.upgrade() else { return false };
            let (chat, pending, consumed, stop) = {
                let mut state = view.borrow_mut();
                let stop = state.voice.state == State::Recording
                    && state.voice.space.target.as_ref().is_some_and(|editor| {
                        editor.label == label
                            && editor.is_at_caret(&ui, state.current)
                            && editor.preview_is("  ")
                    });
                (
                    state.current,
                    state.voice.space.pending.take(),
                    std::mem::take(&mut state.voice.space.consumed),
                    stop,
                )
            };
            if let Some(editor) = pending {
                editor.clear_preview();
                if editor.label == label && editor.is_at_caret(&ui, chat) {
                    editor.insert(&ui, chat, " ");
                }
                return true;
            }
            if stop {
                ui.invoke_voice_toggle();
            }
            consumed || stop
        }
    });
}
