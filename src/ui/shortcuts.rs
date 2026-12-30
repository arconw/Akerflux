use super::Shortcut;
use slint::SharedString;
use slint::platform::WindowEvent;
use slint::winit_030::winit::{
    event::{ElementState, WindowEvent as NativeEvent},
    keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey},
};

#[derive(Default)]
pub(crate) struct EditingShortcuts {
    modifiers: ModifiersState,
    /// The held AltGr key. A layout switch can change the symbol its release
    /// reports, so the release is matched by position.
    alt_graph: Option<PhysicalKey>,
}

impl EditingShortcuts {
    pub(crate) fn diagnose(&self, native: &NativeEvent, normalized: bool) {
        let NativeEvent::KeyboardInput { event, is_synthetic: false, .. } = native else { return };
        if !event.state.is_pressed() || self.alt_graph.is_some() {
            return;
        }
        let primary = if i_slint_core::is_apple_platform() {
            self.modifiers.super_key()
        } else {
            self.modifiers.control_key()
        };
        if !primary {
            return;
        }
        let physical_action = match event.physical_key {
            PhysicalKey::Code(KeyCode::KeyC) => Some("copy"),
            PhysicalKey::Code(KeyCode::KeyX) => Some("cut"),
            PhysicalKey::Code(KeyCode::KeyV) => Some("paste"),
            _ => None,
        };
        let logical_action = match &event.logical_key {
            Key::Character(text) => match text.as_str() {
                "c" | "C" => Some("copy"),
                "x" | "X" => Some("cut"),
                "v" | "V" => Some("paste"),
                _ => None,
            },
            _ => None,
        };
        let Some(operation) = logical_action.or_else(|| {
            (is_non_latin(&event.logical_key) || matches!(event.logical_key, Key::Unidentified(_)))
                .then_some(physical_action).flatten()
        }) else { return };
        crate::diagnostics::record("shortcut", || {
            use slint::winit_030::winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
            let (logical, script) = diagnostic_symbol(&event.logical_key);
            let (unmodified, _) = diagnostic_symbol(&event.key_without_modifiers());
            // Winit exposes the symbol from the active keymap, rather than a
            // portable layout name. The configured layout list is in system facts.
            format!(
                "operation={operation} physical={:?} logical={logical} layout_symbol={unmodified} layout_script={script} ctrl={} shift={} alt={} super={} repeat={} route={}",
                event.physical_key, self.modifiers.control_key(), self.modifiers.shift_key(),
                self.modifiers.alt_key(), self.modifiers.super_key(), event.repeat,
                if normalized { "normalized" } else { "backend" },
            )
        });
    }

    pub(crate) fn translate(&mut self, event: &NativeEvent) -> Option<WindowEvent> {
        match event {
            NativeEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            NativeEvent::Focused(false) => *self = Self::default(),
            NativeEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => {
                self.track_alt_graph(&event.logical_key, event.physical_key, event.state);
                if !is_synthetic {
                    let text = self
                        .command_key(&event.logical_key, event.physical_key)?
                        .into();
                    return Some(match event.state {
                        ElementState::Pressed if event.repeat => {
                            WindowEvent::KeyPressRepeated { text }
                        }
                        ElementState::Pressed => WindowEvent::KeyPressed { text },
                        ElementState::Released => WindowEvent::KeyReleased { text },
                    });
                }
            }
            _ => {}
        }
        None
    }

    /// Whether a press is the in-window dictation shortcut. It is taken here,
    /// so that its keys never reach the composer as text.
    pub(crate) fn voice_shortcut(&self, event: &NativeEvent, bound: &Shortcut) -> bool {
        let NativeEvent::KeyboardInput {
            event,
            is_synthetic: false,
            ..
        } = event
        else {
            return false;
        };
        event.state == ElementState::Pressed
            && !event.repeat
            && self.matches(bound, &event.logical_key, event.physical_key)
    }

    fn matches(&self, bound: &Shortcut, key: &Key, position: PhysicalKey) -> bool {
        let (control, command) = (self.modifiers.control_key(), self.modifiers.super_key());
        let primary = if i_slint_core::is_apple_platform() {
            control || command
        } else if command {
            return false;
        } else {
            control
        };
        self.alt_graph.is_none()
            && primary == bound.primary
            && self.modifiers.shift_key() == bound.shift
            && self.modifiers.alt_key() == bound.alt
            && key_text(key, position).is_some_and(|text| text == bound.key || text == bound.upper)
    }

    fn track_alt_graph(&mut self, key: &Key, position: PhysicalKey, state: ElementState) {
        if state.is_pressed() {
            if *key == Key::Named(NamedKey::AltGraph) {
                self.alt_graph = Some(position);
            }
        } else if self.alt_graph == Some(position) {
            self.alt_graph = None;
        }
    }

    /// The Latin letter or the digit of a shortcut typed in another layout.
    /// Latin layouts keep the letter they produce, wherever the key is.
    fn command_key(&self, key: &Key, position: PhysicalKey) -> Option<&'static str> {
        // Slint maps Command to Control on Apple platforms.
        let primary = if i_slint_core::is_apple_platform() {
            self.modifiers.super_key() && !self.modifiers.control_key()
        } else {
            self.modifiers.control_key() && !self.modifiers.super_key()
        };
        if !primary || self.modifiers.alt_key() || self.alt_graph.is_some() {
            return None;
        }
        let PhysicalKey::Code(code) = position else {
            return None;
        };
        // Normalize only shortcuts. Text entry still uses the layout and IME
        // through the native backend.
        match key {
            // Shift and some layouts put symbols on the digit row.
            Key::Character(_) if digit(code).is_some() => digit(code),
            _ if is_non_latin(key) => letter(code),
            _ => None,
        }
    }
}

fn digit(code: KeyCode) -> Option<&'static str> {
    const CODES: [KeyCode; 10] = [
        KeyCode::Digit0, KeyCode::Digit1, KeyCode::Digit2, KeyCode::Digit3, KeyCode::Digit4,
        KeyCode::Digit5, KeyCode::Digit6, KeyCode::Digit7, KeyCode::Digit8, KeyCode::Digit9,
    ];
    const NAMES: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    CODES.iter().position(|one| *one == code).map(|index| NAMES[index])
}

fn letter(code: KeyCode) -> Option<&'static str> {
    const CODES: [KeyCode; 26] = [
        KeyCode::KeyA, KeyCode::KeyB, KeyCode::KeyC, KeyCode::KeyD, KeyCode::KeyE, KeyCode::KeyF,
        KeyCode::KeyG, KeyCode::KeyH, KeyCode::KeyI, KeyCode::KeyJ, KeyCode::KeyK, KeyCode::KeyL,
        KeyCode::KeyM, KeyCode::KeyN, KeyCode::KeyO, KeyCode::KeyP, KeyCode::KeyQ, KeyCode::KeyR,
        KeyCode::KeyS, KeyCode::KeyT, KeyCode::KeyU, KeyCode::KeyV, KeyCode::KeyW, KeyCode::KeyX,
        KeyCode::KeyY, KeyCode::KeyZ,
    ];
    const NAMES: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m",
        "n", "o", "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    CODES.iter().position(|one| *one == code).map(|index| NAMES[index])
}

/// The text that Slint reports for a shortcut key, whatever the layout.
fn key_text(key: &Key, position: PhysicalKey) -> Option<SharedString> {
    use slint::platform::Key as Named;
    if position == PhysicalKey::Code(KeyCode::Space) {
        return Some(" ".into());
    }
    let named = match key {
        Key::Named(NamedKey::Enter) => Named::Return,
        Key::Named(NamedKey::F1) => Named::F1,
        Key::Named(NamedKey::F2) => Named::F2,
        Key::Named(NamedKey::F3) => Named::F3,
        Key::Named(NamedKey::F4) => Named::F4,
        Key::Named(NamedKey::F5) => Named::F5,
        Key::Named(NamedKey::F6) => Named::F6,
        Key::Named(NamedKey::F7) => Named::F7,
        Key::Named(NamedKey::F8) => Named::F8,
        Key::Named(NamedKey::F9) => Named::F9,
        Key::Named(NamedKey::F10) => Named::F10,
        Key::Named(NamedKey::F11) => Named::F11,
        Key::Named(NamedKey::F12) => Named::F12,
        Key::Character(text) => {
            let code = match position {
                PhysicalKey::Code(code) => Some(code),
                PhysicalKey::Unidentified(_) => None,
            };
            let latin = code.and_then(|code| {
                digit(code).or_else(|| is_non_latin(key).then(|| letter(code)).flatten())
            });
            return Some(latin.map_or_else(|| text.to_lowercase().into(), Into::into));
        }
        _ => return None,
    };
    Some(named.into())
}

fn diagnostic_symbol(key: &Key) -> (String, &'static str) {
    let Key::Character(text) = key else { return ("unavailable".into(), "unavailable") };
    let mut chars = text.chars();
    let Some(symbol) = chars.next() else { return ("unavailable".into(), "unavailable") };
    if chars.next().is_some() || !symbol.is_alphabetic() {
        return ("unavailable".into(), "unavailable");
    }
    let script = match symbol {
        'A'..='Z' | 'a'..='z' | '\u{00c0}'..='\u{024f}' => "latin",
        '\u{0370}'..='\u{03ff}' => "greek",
        '\u{0400}'..='\u{052f}' => "cyrillic",
        '\u{0590}'..='\u{05ff}' => "hebrew",
        '\u{0600}'..='\u{06ff}' => "arabic",
        _ => "other",
    };
    (format!("U+{:04X}", u32::from(symbol)), script)
}

fn is_non_latin(key: &Key) -> bool {
    let Key::Character(text) = key else {
        return false;
    };
    // Greek starts at U+0370; the later block holds accented Latin letters.
    text.chars()
        .next()
        .is_some_and(|c| c >= '\u{370}' && !('\u{1e00}'..='\u{1eff}').contains(&c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bound_dictation_keys_are_found_in_every_layout() {
        let mut shortcuts = EditingShortcuts {
            modifiers: primary() | ModifiersState::SHIFT,
            ..Default::default()
        };
        let space = bound(" ", " ", true);
        let (named, position) = (Key::Named(NamedKey::Space), PhysicalKey::Code(KeyCode::Space));
        assert!(shortcuts.matches(&space, &named, position));
        assert_eq!(
            shortcuts.command_key(&named, position),
            None,
            "the shortcut normalizer must ignore Ctrl+Shift+Space"
        );
        let k = bound("k", "K", true);
        for (text, code) in [("K", KeyCode::KeyK), ("Л", KeyCode::KeyR), ("K", KeyCode::KeyV)] {
            assert_eq!(
                shortcuts.matches(&k, &letter_key(text), PhysicalKey::Code(code)),
                text == "K",
                "{text}"
            );
        }
        assert!(shortcuts.matches(&k, &letter_key("Л"), PhysicalKey::Code(KeyCode::KeyK)));
        shortcuts.modifiers = primary();
        assert!(!shortcuts.matches(&space, &named, position));
        shortcuts.modifiers = primary() | ModifiersState::SHIFT | ModifiersState::ALT;
        assert!(!shortcuts.matches(&space, &named, position));
    }

    fn bound(key: &str, upper: &str, shift: bool) -> Shortcut {
        Shortcut {
            primary: true,
            shift,
            key: key.into(),
            upper: upper.into(),
            ..Default::default()
        }
    }

    fn primary() -> ModifiersState {
        if i_slint_core::is_apple_platform() {
            ModifiersState::SUPER
        } else {
            ModifiersState::CONTROL
        }
    }

    fn letter_key(text: &str) -> Key {
        Key::Character(text.into())
    }

    #[test]
    fn non_latin_editing_shortcuts_use_the_key_position() {
        let mut shortcuts = EditingShortcuts::default();
        let key = PhysicalKey::Code;
        assert_eq!(
            shortcuts.command_key(&letter_key("с"), key(KeyCode::KeyC)),
            None,
            "plain typing is not a shortcut"
        );
        // A layout switch often leaves Shift held; Latin layouts accept that too.
        for modifiers in [primary(), primary() | ModifiersState::SHIFT] {
            shortcuts.modifiers = modifiers;
            for (text, code, expected) in [
                ("ф", KeyCode::KeyA, "a"),
                ("с", KeyCode::KeyC, "c"),
                ("С", KeyCode::KeyC, "c"),
                ("м", KeyCode::KeyV, "v"),
                ("ч", KeyCode::KeyX, "x"),
                ("н", KeyCode::KeyY, "y"),
                ("я", KeyCode::KeyZ, "z"),
                ("ψ", KeyCode::KeyC, "c"),
                ("ב", KeyCode::KeyC, "c"),
            ] {
                assert_eq!(
                    shortcuts.command_key(&letter_key(text), key(code)),
                    Some(expected),
                    "{text} with {modifiers:?}"
                );
            }
        }
        assert_eq!(
            shortcuts.command_key(&letter_key("а"), key(KeyCode::KeyF)),
            Some("f")
        );
        assert_eq!(
            shortcuts.command_key(&letter_key("\""), key(KeyCode::Digit2)),
            Some("2")
        );
        assert_eq!(
            shortcuts.command_key(&letter_key("х"), key(KeyCode::BracketLeft)),
            None
        );
        shortcuts.modifiers = primary() | ModifiersState::ALT;
        assert_eq!(
            shortcuts.command_key(&letter_key("с"), key(KeyCode::KeyC)),
            None
        );
    }

    #[test]
    fn latin_editing_shortcuts_keep_the_produced_letter() {
        let shortcuts = EditingShortcuts {
            modifiers: primary(),
            ..Default::default()
        };
        for (layout, text, code) in [
            ("QWERTY", "c", KeyCode::KeyC),
            ("QWERTZ undo", "z", KeyCode::KeyY),
            ("AZERTY", "q", KeyCode::KeyA),
            ("Dvorak", "q", KeyCode::KeyX),
            ("Turkish F", "ö", KeyCode::KeyX),
        ] {
            assert_eq!(
                shortcuts.command_key(&letter_key(text), PhysicalKey::Code(code)),
                None,
                "{layout}"
            );
        }
    }

    #[test]
    fn alt_graph_is_released_after_a_layout_switch() {
        let mut shortcuts = EditingShortcuts {
            modifiers: primary(),
            ..Default::default()
        };
        let (c, right_alt) = (
            PhysicalKey::Code(KeyCode::KeyC),
            PhysicalKey::Code(KeyCode::AltRight),
        );
        shortcuts.track_alt_graph(
            &Key::Named(NamedKey::AltGraph),
            right_alt,
            ElementState::Pressed,
        );
        assert_eq!(shortcuts.command_key(&letter_key("с"), c), None);
        // Switching with AltGr+Shift changes what the same key reports.
        shortcuts.track_alt_graph(
            &Key::Named(NamedKey::GroupNext),
            right_alt,
            ElementState::Released,
        );
        assert_eq!(shortcuts.command_key(&letter_key("с"), c), Some("c"));
    }
}
