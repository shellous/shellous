//! Build Wayland shells (bars, panels, launchers, overlays) in Rust.
//!
//! Start with [`App`]: it owns the event loop, the compositor connection and
//! the GPU, keeps a GPU buffer per surface sized to the compositor's
//! configure and scale, and redraws a surface only when something it drew
//! from changed. An idle shell never wakes up.
//!
//! ```no_run
//! use shellous::{App, Layer, LayerAnchor, LayerConfig, Rgba, Size, WaylandEvent};
//!
//! App::new(())?
//!     .on_event(|shell, _, event| {
//!         if let WaylandEvent::OutputAdded { id, .. } = event {
//!             shell.create_surface(
//!                 LayerConfig::builder("bar")
//!                     .layer(Layer::Top)
//!                     .anchor(LayerAnchor::HORIZONTAL | LayerAnchor::TOP)
//!                     .size(Size::new(0, 32))
//!                     .exclusive_zone(32)
//!                     .output(Some(id))
//!                     .build()?,
//!             )?;
//!         }
//!         Ok(())
//!     })
//!     .on_draw(|frame, _| Ok(frame.clear(Rgba::hex(0x1e1e2eff))?))
//!     .run()?;
//! # Ok::<(), shellous::Error>(())
//! ```

mod app;
mod error;
#[cfg(feature = "logging")]
pub mod logging;

pub use app::{App, Frame, Shell};
pub use error::{BoxError, Error};

pub use calloop;
pub use shellous_gfx as gfx;
pub use shellous_reactive as reactive;
pub use shellous_ui as ui;
pub use shellous_wayland as wayland;

pub use shellous_reactive::{
    Effect, IntoProp, Memo, Observer, Owner, Prop, ReadSignal, Signal, batch, create_root, effect, memo,
    on_cleanup, signal, untrack,
};
pub use shellous_ui::{
    Align, Damage, Element, Font, FontError, Justify, Length, Ui, View, column, fill, pct, rect, row, set_default_font,
    spacer, stack, text,
};
pub use shellous_wayland::{
    KeyboardInteractivity, Layer, LayerAnchor, LayerConfig, Margin, OutputId, OutputInfo, Rect, Rgba, ScrollAxis,
    SeatId, Size, SurfaceId, ToplevelConfig, WaylandEvent,
};
