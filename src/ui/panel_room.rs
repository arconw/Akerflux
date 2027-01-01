//! Makes room for a side panel that is brought back.

use super::{AppWindow, Settings};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, PhysicalSize, Timer};
use std::time::Duration;

/// How long the window system gets to follow a resize before the panels are
/// fitted into the window as it is.
const RESIZE_WAIT: Duration = Duration::from_millis(250);

pub(super) fn bind(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.on_panel_shown(move |needed, panel| {
        let Some(ui) = weak.upgrade() else { return };
        grow(&ui, needed);
        let weak = ui.as_weak();
        Timer::single_shot(RESIZE_WAIT, move || {
            if let Some(ui) = weak.upgrade() {
                ui.invoke_fit_panels(panel);
            }
        });
    });
}

/// Widens the window to `needed` pixels of its content, as far as the screen
/// allows. A maximized or full screen window keeps its size.
fn grow(ui: &AppWindow, needed: f32) {
    let window = ui.window();
    if window.is_maximized() || window.is_fullscreen() {
        return;
    }
    let scale = window.scale_factor();
    let mut width = (needed * ui.global::<Settings>().get_content_zoom() * scale).ceil() as u32;
    if let Some(screen) = window
        .with_winit_window(|native| native.current_monitor().map(|monitor| monitor.size().width))
        .flatten()
    {
        width = width.min(screen);
    }
    let size = window.size();
    if width > size.width {
        window.set_size(PhysicalSize::new(width, size.height));
    }
}
