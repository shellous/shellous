//! Parts of the tree that change shape: `show`, `either`, `keyed`, `each`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::Hash;
use std::rc::Rc;

use shellous_reactive::{Owner, ReadSignal, Signal, create_root, signal};

use super::{BuildCx, View};
use crate::bind::{Bind, IntoBind};
use crate::style::LayoutStyle;
use crate::tree::{Content, Handlers, NodeId};

/// A part of the tree that changes shape: [`show`], [`either`], [`each`].
///
/// It adds no box of its own: in layout its children count as children of
/// the enclosing container. Each branch or item it builds gets its own
/// reactive scope, disposed (with its nodes) when it goes away.
pub struct Dynamic {
    setup: Setup,
}

impl View for Dynamic {
    fn build(self, cx: &mut BuildCx) -> NodeId {
        let id = cx
            .with_tree(|t| t.create(LayoutStyle::default(), Content::Fragment, Handlers::default()))
            .expect("tree alive while building");
        (self.setup)(cx, id);
        id
    }
}

/// Builds a dynamic view's contents into its fragment node.
type Setup = Box<dyn FnOnce(&BuildCx, NodeId)>;
/// What a `show`/`either`/`keyed` shows: the value it was built for, and
/// what it built for it.
type SwitchState<T> = Rc<RefCell<Option<(T, Option<Mounted>)>>>;
/// The items of an `each`, in order, by key.
type Items<K, T> = Rc<RefCell<Vec<(K, Item<T>)>>>;

/// One item of an `each`: its value (updated in place) and what it built.
struct Item<T: 'static> {
    value: Signal<T>,
    mounted: Mounted,
}

/// A built branch or item: its scope and its node.
struct Mounted {
    owner: Owner,
    node: NodeId,
}

impl Mounted {
    /// Builds `view` under a new scope owned by `parent`.
    fn build<V: View>(cx: &BuildCx, parent: Owner, view: impl FnOnce() -> V) -> Self {
        let mut cx = cx.clone();
        let (node, owner) = parent.run_in(|| create_root(|| view().build(&mut cx)));
        Self { owner, node }
    }

    fn dispose(self, cx: &BuildCx) {
        self.owner.dispose();
        cx.with_tree(|t| t.remove(self.node));
    }
}

/// Shows `view` while `when` is true. The view is built when `when` turns
/// true and disposed, with everything it created, when it turns false.
pub fn show<M, V: View>(when: impl IntoBind<bool, M>, view: impl Fn() -> V + 'static) -> Dynamic {
    switch(when.into_bind(), |on| *on, move |_| view())
}

/// Shows `then` while `when` is true and `otherwise` while it is false.
/// Only the active branch exists; switching disposes the other.
pub fn either<M, A: View, B: View>(
    when: impl IntoBind<bool, M>,
    then: impl Fn() -> A + 'static,
    otherwise: impl Fn() -> B + 'static,
) -> Dynamic {
    enum Branch<A, B> {
        Then(A),
        Otherwise(B),
    }
    impl<A: View, B: View> View for Branch<A, B> {
        fn build(self, cx: &mut BuildCx) -> NodeId {
            match self {
                Self::Then(a) => a.build(cx),
                Self::Otherwise(b) => b.build(cx),
            }
        }
    }
    switch(
        when.into_bind(),
        |_| true,
        move |on| if on { Branch::Then(then()) } else { Branch::Otherwise(otherwise()) },
    )
}

/// Shows `view(value)` while `value` is `Some`, and builds it again (in a
/// new scope, disposing the old one) each time the value changes. Nothing
/// while `None`. With [`Element::enter`](crate::Element::enter), each new value arrives animated:
///
/// ```
/// # use shellous_reactive::signal;
/// # use shellous_ui::{keyed, look, motion, row, text};
/// let title = signal(Some(String::from("editor")));
/// let panel = row().child(keyed(title, |t| text(t).enter(look().opacity(0.0), motion::NORMAL)));
/// ```
pub fn keyed<T, M, V>(
    value: impl IntoBind<Option<T>, M>,
    view: impl Fn(T) -> V + 'static,
) -> Dynamic
where
    T: Clone + PartialEq + 'static,
    V: View,
{
    switch(value.into_bind(), Option::is_some, move |v: Option<T>| {
        view(v.expect("built only while Some"))
    })
}

/// Rebuilds the fragment's single child when `value` changes, if `exists`
/// says there is one for the new value. `build` runs inside the child's
/// own scope, so whatever it creates is disposed with it.
fn switch<T: Clone + PartialEq + 'static, V: View>(
    value: Bind<T>,
    exists: impl Fn(&T) -> bool + 'static,
    build: impl Fn(T) -> V + 'static,
) -> Dynamic {
    Dynamic {
        setup: Box::new(move |cx, fragment| {
            let (_, scope) = create_root(|| ());
            let current: SwitchState<T> = Rc::default();
            let cx_inner = cx.clone();
            cx.bind_raw(value.source, move |value: T| {
                let mut current = current.borrow_mut();
                if current.as_ref().is_some_and(|(was, _)| *was == value) {
                    return;
                }
                if let Some((_, Some(old))) = current.take() {
                    old.dispose(&cx_inner);
                }
                let mounted = exists(&value)
                    .then(|| Mounted::build(&cx_inner, scope, || build(value.clone())));
                let children: &[NodeId] = match &mounted {
                    Some(m) => std::slice::from_ref(&m.node),
                    None => &[],
                };
                cx_inner.with_tree(|t| t.set_children(fragment, children));
                *current = Some((value, mounted));
            });
        }),
    }
}

/// One view per item of `items`, matched across updates by `key`.
///
/// When `items` changes, items whose key is still present keep their nodes
/// and scope (they are only moved), new keys are built, and removed keys
/// are disposed. Each item view gets its item as a signal, updated in place
/// when an item with the same key changes.
///
/// ```
/// # use shellous_reactive::signal;
/// # use shellous_ui::{each, row, text};
/// let workspaces = signal(vec![(1, "web"), (2, "code")]);
/// let list = row().child(each(workspaces, |ws| ws.0, |ws| text(move || ws.get().1)));
/// ```
pub fn each<T, K, V, M>(
    items: impl IntoBind<Vec<T>, M>,
    key: impl Fn(&T) -> K + 'static,
    item: impl Fn(ReadSignal<T>) -> V + 'static,
) -> Dynamic
where
    T: Clone + PartialEq + 'static,
    K: Eq + Hash + 'static,
    V: View,
{
    let items = items.into_bind();
    Dynamic {
        setup: Box::new(move |cx, fragment| {
            let (_, scope) = create_root(|| ());
            let state: Items<K, T> = Rc::default();
            let cx_inner = cx.clone();
            cx.bind_raw(items.source, move |values: Vec<T>| {
                let mut state = state.borrow_mut();
                let mut old: HashMap<K, Item<T>> = HashMap::with_capacity(state.len());
                for (k, existing) in state.drain(..) {
                    // A duplicate key replaced the earlier item: dispose the loser.
                    if let Some(displaced) = old.insert(k, existing) {
                        displaced.mounted.dispose(&cx_inner);
                    }
                }

                let mut next = Vec::with_capacity(values.len());
                for value in values {
                    let k = key(&value);
                    let kept = match old.remove(&k) {
                        Some(existing) => {
                            existing.value.set_if_changed(value);
                            existing
                        }
                        None => {
                            // The item's signal lives in the item's own scope.
                            let mut value_signal = None;
                            let mounted = Mounted::build(&cx_inner, scope, || {
                                let s = signal(value);
                                value_signal = Some(s);
                                item(s.read_only())
                            });
                            Item { value: value_signal.expect("set while building"), mounted }
                        }
                    };
                    next.push((k, kept));
                }
                for (_, gone) in old {
                    gone.mounted.dispose(&cx_inner);
                }

                let ids: Vec<NodeId> = next.iter().map(|(_, i)| i.mounted.node).collect();
                cx_inner.with_tree(|t| t.set_children(fragment, &ids));
                *state = next;
            });
        }),
    }
}
