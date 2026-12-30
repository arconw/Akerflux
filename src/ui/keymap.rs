//! The shortcuts that the user can change: their defaults, what may be chosen,
//! and how the choice reaches the window.

use std::collections::BTreeMap;

use slint::platform::Key;
use slint::{ComponentHandle, SharedString};

use super::{AppWindow, Keymap, Shared, Shortcut};
use crate::app::Controller;

/// Where an action listens. Two actions of one place cannot share keys.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Composer,
    Anywhere,
    Issues,
    Git,
}

struct Action {
    id: &'static str,
    name: &'static str,
    default: &'static str,
    place: Place,
}

const ACTIONS: [Action; 5] = [
    Action { id: "send", name: "Send or queue", default: "Enter", place: Place::Composer },
    Action { id: "steer", name: "Interrupt and send", default: "Ctrl+Enter", place: Place::Composer },
    Action { id: "dictate", name: "Start or stop dictation", default: "Ctrl+Shift+Space", place: Place::Anywhere },
    Action { id: "save-issue", name: "Save an issue or reply", default: "Ctrl+Enter", place: Place::Issues },
    Action { id: "commit", name: "Commit", default: "Ctrl+Enter", place: Place::Git },
];

const FUNCTION_KEYS: [Key; 12] = [
    Key::F1, Key::F2, Key::F3, Key::F4, Key::F5, Key::F6,
    Key::F7, Key::F8, Key::F9, Key::F10, Key::F11, Key::F12,
];

const REFUSED: &str = "Use Enter, a function key, or Ctrl with a letter, digit or Space.";

/// The index of the Shortcuts page in SettingsDialog.
const SETTINGS_PAGE: i32 = 8;

fn primary_label() -> &'static str {
    if i_slint_core::is_apple_platform() { "⌘" } else { "Ctrl" }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyName {
    Enter,
    Space,
    Function(u8),
    Char(char),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Chord {
    primary: bool,
    shift: bool,
    alt: bool,
    key: KeyName,
}

impl Chord {
    /// Reads the stored form, such as `Ctrl+Shift+Space`.
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('+').collect::<Vec<_>>();
        let key = match parts.pop()? {
            "Enter" => KeyName::Enter,
            "Space" => KeyName::Space,
            key => match key.strip_prefix('F').and_then(|number| number.parse::<u8>().ok()) {
                Some(number @ 1..=12) => KeyName::Function(number),
                _ => {
                    let mut chars = key.chars();
                    let letter = chars.next().filter(char::is_ascii_alphanumeric)?;
                    chars.next().is_none().then_some(KeyName::Char(letter.to_ascii_lowercase()))?
                }
            },
        };
        let mut chord = Self { primary: false, shift: false, alt: false, key };
        for part in parts {
            match part {
                "Ctrl" => chord.primary = true,
                "Shift" => chord.shift = true,
                "Alt" => chord.alt = true,
                _ => return None,
            }
        }
        Some(chord)
    }

    /// The chord of a key press that Slint reports; `None` for other keys.
    fn pressed(text: &str, primary: bool, shift: bool, alt: bool) -> Option<Self> {
        let mut chars = text.chars();
        let symbol = chars.next().filter(|_| chars.next().is_none())?;
        let key = if symbol == char::from(Key::Return) {
            KeyName::Enter
        } else if symbol == ' ' {
            KeyName::Space
        } else if let Some(index) = FUNCTION_KEYS.iter().position(|key| char::from(*key) == symbol) {
            KeyName::Function(index as u8 + 1)
        } else if symbol.is_ascii_alphanumeric() {
            KeyName::Char(symbol.to_ascii_lowercase())
        } else {
            return None;
        };
        Some(Self { primary, shift, alt, key })
    }

    fn written(&self, primary: &str) -> String {
        let mut text = String::new();
        for (held, name) in [(self.primary, primary), (self.shift, "Shift"), (self.alt, "Alt")] {
            if held {
                text.push_str(name);
                text.push('+');
            }
        }
        match self.key {
            KeyName::Enter => text.push_str("Enter"),
            KeyName::Space => text.push_str("Space"),
            KeyName::Function(number) => text.push_str(&format!("F{number}")),
            KeyName::Char(letter) => text.push(letter.to_ascii_uppercase()),
        }
        text
    }

    fn label(&self) -> String {
        self.written(primary_label())
    }

    fn shown(&self, changed: bool) -> Shortcut {
        let (key, upper): (SharedString, SharedString) = match self.key {
            KeyName::Enter => (Key::Return.into(), Key::Return.into()),
            KeyName::Space => (" ".into(), " ".into()),
            KeyName::Function(number) => {
                let key = FUNCTION_KEYS[usize::from(number) - 1];
                (key.into(), key.into())
            }
            KeyName::Char(letter) => (
                letter.to_string().into(),
                letter.to_ascii_uppercase().to_string().into(),
            ),
        };
        Shortcut {
            primary: self.primary,
            shift: self.shift,
            alt: self.alt,
            key,
            upper,
            label: self.label().into(),
            changed,
        }
    }

    /// Keys that would get in the way of typing or editing are refused.
    fn allowed(&self, place: Place) -> Result<(), String> {
        match self.key {
            KeyName::Enter if self.primary || self.alt => Ok(()),
            KeyName::Enter if self.shift => Err("Shift+Enter adds a new line.".into()),
            KeyName::Enter if place == Place::Composer => Ok(()),
            KeyName::Enter => Err("Enter alone is taken by text editing there.".into()),
            KeyName::Function(_) => Ok(()),
            _ if !self.primary || self.alt => Err(REFUSED.into()),
            KeyName::Char('a' | 'c' | 'v' | 'x' | 'y' | 'z') => {
                Err(format!("{} is an editing key.", self.label()))
            }
            _ => Ok(()),
        }
    }
}

fn action(id: &str) -> Option<&'static Action> {
    ACTIONS.iter().find(|action| action.id == id)
}

fn bound(changed: &BTreeMap<String, String>, action: &Action) -> Chord {
    changed
        .get(action.id)
        .and_then(|text| Chord::parse(text))
        .or_else(|| Chord::parse(action.default))
        .expect("a default shortcut parses")
}

/// Gives `action` the keys, unless typing or another action needs them.
fn assign(changed: &mut BTreeMap<String, String>, action: &Action, chord: Chord) -> Result<(), String> {
    chord.allowed(action.place)?;
    let taken = ACTIONS.iter().find(|other| {
        other.id != action.id
            && (other.place == action.place
                || other.place == Place::Anywhere
                || action.place == Place::Anywhere)
            && bound(changed, other) == chord
    });
    if let Some(other) = taken {
        return Err(format!("{} is already used by {}.", chord.label(), other.name));
    }
    if Chord::parse(action.default) == Some(chord) {
        changed.remove(action.id);
    } else {
        changed.insert(action.id.into(), chord.written("Ctrl"));
    }
    Ok(())
}

/// Shows the chosen keys to every handler of the window.
pub(super) fn apply(ui: &AppWindow, changed: &BTreeMap<String, String>) {
    let keymap = ui.global::<Keymap>();
    keymap.set_primary_label(primary_label().into());
    for action in &ACTIONS {
        let chord = bound(changed, action);
        let shown = chord.shown(Chord::parse(action.default) != Some(chord));
        match action.id {
            "send" => keymap.set_send(shown),
            "steer" => keymap.set_send_all(shown),
            "dictate" => keymap.set_dictate(shown),
            "save-issue" => keymap.set_save_issue(shown),
            _ => keymap.set_commit(shown),
        }
    }
}

fn change(ui: &AppWindow, controller: &Shared<Controller>, id: &str, chord: Option<Chord>) {
    let Some(action) = action(id) else { return };
    let keymap = ui.global::<Keymap>();
    let Some(chord) = chord.or_else(|| Chord::parse(action.default)) else { return };
    let mut controller = controller.borrow_mut();
    let mut settings = controller.ui_settings().clone();
    match assign(&mut settings.shortcuts, action, chord) {
        Ok(()) => {
            apply(ui, &settings.shortcuts);
            controller.set_ui_settings(settings);
            keymap.set_recording("".into());
            keymap.set_error("".into());
        }
        Err(error) => refuse(ui, id, &error),
    }
}

fn refuse(ui: &AppWindow, id: &str, error: &str) {
    let keymap = ui.global::<Keymap>();
    keymap.set_error_action(id.into());
    keymap.set_error(error.into());
}

/// Whether Settings waits for new keys, which then must not act.
pub(crate) fn recording(ui: &AppWindow) -> bool {
    ui.get_settings_open()
        && ui.get_settings_page() == SETTINGS_PAGE
        && !ui.global::<Keymap>().get_recording().is_empty()
}

pub(super) fn bind(ui: &AppWindow, controller: &Shared<Controller>) {
    let keymap = ui.global::<Keymap>();
    keymap.on_record({
        let (weak, controller) = (ui.as_weak(), controller.clone());
        move |id, event| {
            let Some(ui) = weak.upgrade() else { return };
            let keymap = ui.global::<Keymap>();
            if event.text == SharedString::from(Key::Escape) {
                keymap.set_recording("".into());
                keymap.set_error("".into());
                return;
            }
            // A modifier alone is the start of a chord.
            if [Key::Shift, Key::ShiftR, Key::Control, Key::ControlR, Key::Alt, Key::AltGr, Key::Meta, Key::MetaR]
                .into_iter()
                .any(|key| event.text == SharedString::from(key))
            {
                return;
            }
            let modifiers = event.modifiers;
            match Chord::pressed(
                &event.text,
                modifiers.control || modifiers.meta,
                modifiers.shift,
                modifiers.alt,
            ) {
                Some(chord) => change(&ui, &controller, &id, Some(chord)),
                None => refuse(&ui, &id, REFUSED),
            }
        }
    });
    keymap.on_reset({
        let (weak, controller) = (ui.as_weak(), controller.clone());
        move |id| {
            let Some(ui) = weak.upgrade() else { return };
            change(&ui, &controller, &id, None);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(text: &str) -> Chord {
        Chord::parse(text).unwrap()
    }

    #[test]
    fn chords_are_read_as_written() {
        for text in ["Enter", "Ctrl+Enter", "Ctrl+Shift+Space", "Alt+Enter", "F9", "Ctrl+K", "Ctrl+Shift+7"] {
            assert_eq!(chord(text).written("Ctrl"), text);
        }
        for text in ["", "Ctrl+", "Super+K", "F13", "Ctrl+KK", "Ctrl+/"] {
            assert_eq!(Chord::parse(text), None, "{text}");
        }
        assert_eq!(Chord::pressed("K", true, true, false), Some(chord("Ctrl+Shift+K")));
        assert_eq!(Chord::pressed("\n", true, false, false), Some(chord("Ctrl+Enter")));
        assert_eq!(Chord::pressed("л", true, false, false), None);
    }

    #[test]
    fn keys_that_type_or_edit_are_refused() {
        for text in ["K", "Space", "Shift+K", "Alt+K", "Ctrl+Alt+K", "Ctrl+C", "Ctrl+Shift+Z", "Shift+Enter"] {
            assert!(chord(text).allowed(Place::Composer).is_err(), "{text}");
        }
        for text in ["Enter", "Ctrl+Enter", "Alt+Enter", "F2", "Ctrl+K", "Ctrl+Space"] {
            assert_eq!(chord(text).allowed(Place::Composer), Ok(()), "{text}");
        }
        assert!(chord("Enter").allowed(Place::Git).is_err());
    }

    #[test]
    fn actions_of_one_place_keep_their_keys_apart() {
        let mut changed = BTreeMap::new();
        let steer = action("steer").unwrap();
        let send = action("send").unwrap();
        assert_eq!(
            assign(&mut changed, steer, chord("Enter")),
            Err("Enter is already used by Send or queue.".into())
        );
        // Commit keys can repeat those of the composer, dictation cannot.
        assert_eq!(assign(&mut changed, action("commit").unwrap(), chord("Ctrl+K")), Ok(()));
        assert!(assign(&mut changed, action("dictate").unwrap(), chord("Ctrl+K")).is_err());
        assert_eq!(assign(&mut changed, steer, chord("Ctrl+J")), Ok(()));
        assert_eq!(assign(&mut changed, send, chord("Ctrl+Enter")), Ok(()));
        assert_eq!(bound(&changed, send), chord("Ctrl+Enter"));
        // The default that another action took cannot be restored over it.
        assert!(assign(&mut changed, steer, chord("Ctrl+Enter")).is_err());
        assert_eq!(assign(&mut changed, send, chord("Enter")), Ok(()));
        assert_eq!(assign(&mut changed, steer, chord("Ctrl+Enter")), Ok(()));
        assert_eq!(changed.keys().collect::<Vec<_>>(), ["commit"]);
    }
}
