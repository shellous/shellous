//! Build Wayland shells (bars, panels, launchers, overlays) in Rust.
//!
//! Start with [`App`]: it owns the event loop, the compositor connection and
//! the GPU. Describe surfaces with views ([`row`], [`text`], ...); a view is
//! built once, and afterwards each change updates exactly the props bound
//! to it and redraws only the pixels that changed. An idle shell never
//! wakes up.
//!
//! ```no_run
//! use shellous::prelude::*;
//!
//! App::new()?
//!     .per_output(
//!         |_| {
//!             LayerConfig::builder("bar")
//!                 .layer(Layer::Top)
//!                 .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
//!                 .size(Size::new(0, 32))
//!                 .exclusive_zone(32)
//!         },
//!         |_output| {
//!             let hovered = signal(false);
//!             row()
//!                 .padding((8, 4))
//!                 .align(Align::Center)
//!                 .background(Rgba::hex(0x1e1e2eff))
//!                 .child(text("hello"))
//!                 .child(
//!                     rect()
//!                         .size(20, 20)
//!                         .radius((move || if hovered.get() { 10 } else { 4 }).spring())
//!                         .background(Rgba::hex(0x89b4faff))
//!                         .on_hover(move |h| hovered.set(h)),
//!                 )
//!         },
//!     )
//!     .run()?;
//! # Ok::<(), shellous::Error>(())
//! ```

mod action;
mod app;
mod error;
mod image_file;
#[cfg(feature = "logging")]
pub mod logging;
mod repaint;
pub mod task;
pub mod timer;

pub use app::{App, Frame, Shell};
pub use error::{BoxError, Error};
pub use image_file::{image_file, thumbnail_file};
pub use task::{Priority, Task, resource, resource_with, spawn_blocking, spawn_io};
pub use timer::{Timeout, interval, timeout};

pub use calloop;
#[cfg(feature = "battery")]
pub use shellous_battery as battery;
#[cfg(feature = "clipboard")]
pub use shellous_clipboard as clipboard;
pub use shellous_compositor as compositor;
pub use shellous_gfx as gfx;
pub use shellous_ipc as ipc;
pub use shellous_reactive as reactive;
pub use shellous_service as service;
pub use shellous_ui as ui;
pub use shellous_wayland as wayland;

// Services: the service and its handle here, the data they carry in the
// service's module (`battery::Status`, `clipboard::Entry`,
// `compositor::Workspace`).
#[cfg(feature = "battery")]
pub use shellous_battery::{Battery, BatteryService};
#[cfg(feature = "clipboard")]
pub use shellous_clipboard::{Clipboard, ClipboardService};
pub use shellous_compositor::{Compositor, CompositorService};
pub use shellous_image::{Fit, Image, ImageError};
pub use shellous_reactive::{
    Binding, Effect, Memo, Observer, Owner, ReadSignal, Signal, StoredValue, batch, create_root,
    detached, effect, memo, on_cleanup, signal, untrack,
};
pub use shellous_service::Service;
pub use shellous_ui::{
    Align, AlignSelf, Animate, Animated, ClickEvent, Corner, Corners, CursorShape, Damage,
    DragEvent, Dynamic, Easing, Element, Font, FontError, Insets, IntoBind, Justify, Length, Look,
    MouseButton, PointerEvent, PointerMove, PressEvent, Scroll, ScrollEvent, ScrollHandle, Spring,
    Transition, Ui, View, Visible, animated, column, each, either, fill, fillet, fit, image, keyed,
    look, motion, pct, rect, row, scroll_x, scroll_xy, scroll_y, set_default_font, show, spacer,
    text, zstack,
};
pub use shellous_wayland::{
    IntoSurfaceConfig, KeyEvent, KeyState, KeyboardInteractivity, Keysym, Layer, LayerAnchor,
    LayerConfig, LayerConfigBuilder, Margin, Modifiers, OutputId, OutputInfo, Rect, Rgba,
    ScrollSource, SeatId, Size, SurfaceConfig, SurfaceId, ToplevelConfig, ToplevelConfigBuilder,
    WaylandEvent,
};

/// What writing a shell usually needs, in one import:
///
/// ```
/// use shellous::prelude::*;
/// ```
///
/// The app, surfaces, views and their layout, paint and animation types,
/// signals and memos, input and background tasks. Lower-level items (the
/// [`Ui`] driver, raw Wayland events, reactive internals) stay at the
/// crate root and in its modules. Names that commonly clash with other
/// crates (`Error`, `Rect`) are left out.
pub mod prelude {
    pub use crate::{
        Align, AlignSelf, Animate, Animated, App, ClickEvent, Corner, Corners, CursorShape,
        DragEvent, Easing, Element, Fit, Font, Image, Insets, IntoBind, Justify, KeyEvent,
        KeyState, KeyboardInteractivity, Keysym, Layer, LayerAnchor, LayerConfig, Length, Look,
        Margin, Memo, Modifiers, MouseButton, OutputInfo, PointerEvent, PointerMove, PressEvent,
        Priority, ReadSignal, Rgba, Scroll, ScrollEvent, ScrollHandle, Signal, Size, Spring,
        StoredValue, Task, Timeout, ToplevelConfig, Transition, View, Visible, animated, batch,
        column, each, effect, either, fill, fillet, fit, image, image_file, interval, keyed, look,
        memo, motion, on_cleanup, pct, rect, resource, resource_with, row, scroll_x, scroll_xy,
        scroll_y, set_default_font, show, signal, spacer, spawn_blocking, spawn_io, text,
        thumbnail_file, timeout, untrack, zstack,
    };
}
