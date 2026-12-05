//! Build Wayland shells (bars, panels, launchers, overlays) in Rust.
//!
//! Start with [`App`]: it owns the event loop, the compositor connection and
//! the GPU. Describe surfaces with views ([`row`], [`text`], ...); a view is
//! built once, and afterwards each change updates exactly the props bound
//! to it and redraws only the pixels that changed. An idle shell never
//! wakes up.
//!
//! ```no_run
//! use shellous::{Align, Animate, App, Layer, LayerAnchor, LayerConfig, Rgba, Size, rect, row, signal, text};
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
#[cfg(feature = "logging")]
pub mod logging;
mod repaint;
pub mod task;

pub use app::{App, Frame, Shell};
pub use error::{BoxError, Error};
pub use task::{Task, resource, spawn_blocking};

pub use calloop;
#[cfg(feature = "battery")]
pub use shellous_battery as battery;
pub use shellous_compositor as compositor;
pub use shellous_gfx as gfx;
pub use shellous_ipc as ipc;
pub use shellous_reactive as reactive;
pub use shellous_service as service;
pub use shellous_ui as ui;
pub use shellous_wayland as wayland;

#[cfg(feature = "battery")]
pub use shellous_battery::{Battery, BatteryService, Status as BatteryStatus};
pub use shellous_compositor::{
    Compositor, CompositorService, Monitor, Window, Workspace, WorkspaceId,
};
pub use shellous_image::{Fit, Image, ImageError};
pub use shellous_reactive::{
    Binding, Effect, Memo, Observer, Owner, ReadSignal, Signal, batch, create_root, effect, memo,
    on_cleanup, signal, untrack,
};
pub use shellous_service::Service;
pub use shellous_ui::{
    Align, AlignSelf, Animate, Animated, Corner, Corners, Damage, Dynamic, Easing, Element, Font,
    FontError, Insets, IntoBind, Justify, Length, Look, ScrollEvent, Spring, Transition, Ui, View,
    Visible, animated, column, each, either, fill, fillet, fit, image, keyed, look, motion, pct,
    rect, row, set_default_font, show, spacer, text, zstack,
};
pub use shellous_wayland::{
    IntoSurfaceConfig, KeyEvent, KeyState, KeyboardInteractivity, Keysym, Layer, LayerAnchor,
    LayerConfig, LayerConfigBuilder, Margin, Modifiers, OutputId, OutputInfo, Rect, Rgba,
    ScrollSource, SeatId, Size, SurfaceConfig, SurfaceId, ToplevelConfig, ToplevelConfigBuilder,
    WaylandEvent,
};
