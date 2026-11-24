//! `raw-window-handle` impls, so renderers (EGL, Vulkan) can draw on our surfaces.

use std::ptr::NonNull;

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle, WindowHandle,
};
use wayland_client::Proxy;

use crate::{Surface, Wayland};

impl HasDisplayHandle for Wayland {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let ptr = NonNull::new(self.connection().backend().display_ptr().cast())
            .ok_or(HandleError::Unavailable)?;
        let raw = RawDisplayHandle::Wayland(WaylandDisplayHandle::new(ptr));
        // SAFETY: `self` owns the connection, so the wl_display stays valid
        // for as long as the returned handle borrows `self`.
        Ok(unsafe { DisplayHandle::borrow_raw(raw) })
    }
}

impl HasWindowHandle for Surface {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let ptr = NonNull::new(self.wl_surface().id().as_ptr().cast())
            .ok_or(HandleError::Unavailable)?;
        let raw = RawWindowHandle::Wayland(WaylandWindowHandle::new(ptr));
        // SAFETY: the wl_surface is destroyed only by `Surface::destroy`,
        // which consumes the surface, so it outlives this borrow.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}
