use crate::ui::AppWindow;
use i_slint_core::input::{BackendMouseEvent, TouchPhase};
use i_slint_core::item_tree::{ItemRc, ItemVisitorResult, TraversalOrder, visit_items};
use i_slint_core::items::{Flickable, ItemRef, ScrollBehavior};
use i_slint_core::window::WindowInner;
use slint::platform::WindowEvent as SlintEvent;
use slint::{ComponentHandle, LogicalPosition};
use slint::winit_030::winit::{
    dpi::PhysicalPosition,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
};

const PIXELS_PER_WHEEL_STEP: f32 = 108.0;

pub(super) fn attach(ui: &AppWindow) {
    let weak = ui.as_weak();
    ui.on_transcript_wheel(move |x, y, delta| {
        if let Some(ui) = weak.upgrade() {
            // Slint animates unphased wheel notches delivered as Moved without
            // a preceding Started. PointerScrolled uses the immediate path.
            ui.window().dispatch_event(SlintEvent::internal(BackendMouseEvent::Wheel {
                position: (x, y).into(),
                delta_x: 0.0,
                delta_y: delta,
                phase: TouchPhase::Moved,
            }));
        }
    });
    let weak = ui.as_weak();
    ui.on_stop_transcript_wheel(move |x, y| {
        let Some(ui) = weak.upgrade() else { return };
        let Some(tree) = WindowInner::from_pub(ui.window()).try_component() else { return };
        visit_items(
            &tree,
            TraversalOrder::BackToFront,
            |tree, item, index, _| {
                let Some(flickable) = ItemRef::downcast_pin::<Flickable>(item) else {
                    return ItemVisitorResult::Continue(());
                };
                let item = ItemRc::new(tree.clone(), index);
                let geometry = item.geometry();
                let start = item.map_to_window(geometry.origin);
                let end = item.map_to_window(geometry.max());
                if x < start.x || x >= end.x || y < start.y || y >= end.y {
                    return ItemVisitorResult::SkipChildren;
                }
                // An instant scroll to the current position drops Slint's
                // running simulation, including its remaining wheel distance.
                let x = Flickable::FIELD_OFFSETS.content_x().apply_pin(flickable).get();
                let y = Flickable::FIELD_OFFSETS.content_y().apply_pin(flickable).get();
                let position = LogicalPosition::new(-x.get(), -y.get());
                flickable.scroll_to(&item, position, ScrollBehavior::Instant);
                ItemVisitorResult::Abort
            },
            (),
        );
    });
}

pub(super) fn scroll(ui: &AppWindow, x: f32, y: f32, steps: f32) -> bool {
    steps.is_finite()
        && steps != 0.0
        && WindowInner::from_pub(ui.window())
            .active_popups()
            .is_empty()
        && ui.invoke_scroll_chat_wheel(x, y, steps * PIXELS_PER_WHEEL_STEP)
}

#[derive(Default)]
pub(crate) struct WinitWheel {
    cursor: Option<PhysicalPosition<f64>>,
    selecting: bool,
    modified: bool,
}

impl WinitWheel {
    pub(crate) fn handle(
        &mut self,
        ui: &slint::Weak<AppWindow>,
        window: &slint::Window,
        event: &WindowEvent,
    ) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => self.cursor = Some(*position),
            WindowEvent::CursorLeft { .. } => self.cursor = None,
            WindowEvent::Focused(false) => {
                self.selecting = false;
                self.modified = false;
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modified = !modifiers.state().is_empty();
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                self.selecting = *state == ElementState::Pressed;
            }
            WindowEvent::MouseWheel {
                delta: MouseScrollDelta::LineDelta(x, y),
                ..
            } if !self.selecting && !self.modified && y.abs() > x.abs() => {
                if let (Some(position), Some(ui)) = (self.cursor, ui.upgrade()) {
                    let pos = position.to_logical::<f32>(f64::from(window.scale_factor()));
                    return scroll(&ui, pos.x, pos.y, *y);
                }
            }
            _ => {}
        }
        false
    }
}

#[cfg(akerflux_qt_wheel)]
pub(crate) fn install_qt_filter(ui: &AppWindow) {
    use i_slint_backend_qt::QtWidgetAccessor;
    use std::ffi::c_void;

    unsafe extern "C" {
        fn akerflux_install_qt_wheel_filter(
            widget: *mut c_void,
            context: *mut c_void,
            scroll: unsafe extern "C" fn(*mut c_void, f32, f32, f32) -> bool,
            release: unsafe extern "C" fn(*mut c_void),
        );
    }

    unsafe extern "C" fn handle(context: *mut c_void, x: f32, y: f32, steps: f32) -> bool {
        // Qt keeps the context alive and calls on the GUI thread.
        let weak = unsafe { &*context.cast::<slint::Weak<AppWindow>>() };
        weak.upgrade().is_some_and(|ui| scroll(&ui, x, y, steps))
    }

    unsafe extern "C" fn release(context: *mut c_void) {
        // The widget owns the filter and releases this allocation once.
        drop(unsafe { Box::from_raw(context.cast::<slint::Weak<AppWindow>>()) });
    }

    if let Some(widget) = ui.window().qt_widget_ptr() {
        let context = Box::into_raw(Box::new(ui.as_weak())).cast();
        unsafe {
            akerflux_install_qt_wheel_filter(widget.as_ptr().cast(), context, handle, release)
        };
    }
}
