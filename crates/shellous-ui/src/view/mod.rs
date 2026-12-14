//! Views: temporary, typed descriptions that build into retained nodes.
//!
//! Builders run once, when a view is mounted. Each prop is bound by what
//! it was given: a plain value is written once, a signal or memo gets one
//! fixed subscription, a closure gets one effect. Animated values go
//! through the tree's animator.

mod dynamic; // `show`, `either`, `keyed`, `each`
mod element; // `Element`, its constructors, and building it
mod scroll; // scroll boxes and `ScrollHandle`
mod setters; // `Element`'s builder methods

use std::cell::RefCell;
use std::rc::Weak;

use shellous_reactive::{effect, untrack};

pub use dynamic::{Dynamic, each, either, keyed, show};
pub use element::{Element, column, fillet, image, rect, row, spacer, text, zstack};
pub use scroll::{Scroll, ScrollHandle, scroll_x, scroll_xy, scroll_y};

use crate::bind::{Bind, Source};
use crate::tree::{NodeId, Slot, Tree};

/// Something that can be built into nodes.
pub trait View: 'static {
    fn build(self, cx: &mut BuildCx) -> NodeId;
}

/// A function returning a view is a view. It runs at build time, inside the
/// view's reactive owner, so signals and memos it creates are disposed with
/// the view. Mount `bar` (a `fn() -> impl View`) rather than `bar()` when
/// `bar` creates state.
impl<F, V> View for F
where
    F: FnOnce() -> V + 'static,
    V: View,
{
    fn build(self, cx: &mut BuildCx) -> NodeId {
        self().build(cx)
    }
}

/// Object-safe [`View`], for heterogeneous children.
trait AnyView {
    fn build_boxed(self: Box<Self>, cx: &mut BuildCx) -> NodeId;
}

impl<V: View> AnyView for V {
    fn build_boxed(self: Box<Self>, cx: &mut BuildCx) -> NodeId {
        (*self).build(cx)
    }
}

/// Passed to [`View::build`]: creates nodes and binds props to them.
#[derive(Clone)]
pub struct BuildCx {
    tree: Weak<RefCell<Tree>>,
}

impl BuildCx {
    pub(crate) fn new(tree: Weak<RefCell<Tree>>) -> Self {
        Self { tree }
    }

    fn with_tree<R>(&self, f: impl FnOnce(&mut Tree) -> R) -> Option<R> {
        self.tree.upgrade().map(|tree| f(&mut tree.borrow_mut()))
    }

    /// Feeds `source` into `apply`, which runs with the tree borrowed: once
    /// now for a plain value, on every change for a signal or closure.
    fn bind<T: 'static>(&self, source: Source<T>, mut apply: impl FnMut(&mut Tree, T) + 'static) {
        match source {
            Source::Static(v) => {
                self.with_tree(|t| apply(t, v));
            }
            Source::Signal(subscribe) => {
                let tree = self.tree.clone();
                subscribe(Box::new(move |v| {
                    if let Some(tree) = tree.upgrade() {
                        apply(&mut tree.borrow_mut(), v);
                    }
                }));
            }
            Source::Computed(f) => {
                let tree = self.tree.clone();
                effect(move || {
                    let v = f();
                    if let Some(tree) = tree.upgrade() {
                        apply(&mut tree.borrow_mut(), v);
                    }
                });
            }
        }
    }

    /// Like [`BuildCx::bind`], but `apply` runs without the tree borrowed and
    /// untracked, so it can build views and dispose scopes.
    fn bind_raw<T: 'static>(&self, source: Source<T>, mut apply: impl FnMut(T) + 'static) {
        match source {
            Source::Static(v) => apply(v),
            Source::Signal(subscribe) => {
                subscribe(Box::new(apply));
            }
            Source::Computed(f) => {
                effect(move || {
                    let v = f();
                    untrack(|| apply(v));
                });
            }
        }
    }

    /// Binds an animatable prop.
    fn bind_slot<S: Slot>(&self, id: NodeId, bind: Bind<S::T>) {
        let transition = bind.transition;
        self.bind(bind.source, move |tree, v| {
            tree.animate_to::<S>(id, v, transition);
        });
    }

    /// Binds a prop that cannot animate.
    fn bind_plain<T: 'static>(
        &self,
        id: NodeId,
        bind: Bind<T>,
        set: fn(&mut Tree, NodeId, T) -> bool,
    ) {
        self.bind(bind.source, move |tree, v| {
            set(tree, id, v);
        });
    }
}
