//! Fine-grained reactivity for shellous.
//!
//! [`Signal`]s hold state, [`Memo`]s derive and cache it, [`effect`]s react
//! to it, and [`Observer`]s let non-`'static` code (a renderer) subscribe.
//! A change reruns only the effects that read the changed value, and only if
//! a value they depend on really changed: no view rebuild, no diffing.
//!
//! ```
//! use shellous_reactive::{signal, memo, effect};
//!
//! let workspace = signal(1);
//! let label = memo(move || format!("ws {}", workspace.get()));
//! effect(move || println!("{}", label.get())); // prints "ws 1"
//! workspace.set(2);                              // prints "ws 2"
//! workspace.set(2);                              // label unchanged: prints nothing
//! ```
//!
//! Single-threaded: each thread has its own graph, and handles are `!Send`.

mod binding;
mod effect;
mod memo;
mod observer;
mod owner;
mod prop;
mod runtime;
mod signal;
mod stored;

pub use binding::{Binding, GraphStats, graph_stats};
pub use effect::{Effect, effect};
pub use memo::{Memo, memo};
pub use observer::Observer;
pub use owner::{Owner, batch, create_root, detached, on_cleanup, untrack};
pub use prop::{FnMarker, IntoProp, Prop, ReactiveMarker, StaticMarker};
pub use signal::{ReadSignal, Signal, signal};
pub use stored::StoredValue;

#[cfg(test)]
mod tests;
