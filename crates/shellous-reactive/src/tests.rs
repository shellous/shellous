//! Each test runs on its own thread, so each gets a fresh runtime.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::runtime::{edge_counts, node_count};
use crate::*;

/// Shared run counter for closures.
fn counter() -> Rc<Cell<u32>> {
    Rc::new(Cell::new(0))
}

mod basics;
mod graph;
mod observers;
mod ownership;
