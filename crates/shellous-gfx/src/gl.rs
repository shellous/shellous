//! Generated GLES 3.0 bindings (see `build.rs`). Function pointers live in the
//! [`Gles2`] struct, loaded per context, so there is no global GL state.

#![allow(
    clippy::all,
    unsafe_op_in_unsafe_fn,
    unreachable_pub,
    unnameable_types,
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    dead_code,
    missing_docs
)]

include!(concat!(env!("OUT_DIR"), "/gles_bindings.rs"));
