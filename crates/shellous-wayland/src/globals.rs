//! The compositor's singleton globals, bound once at startup, and the
//! events of those that send any.

use wayland_client::globals::GlobalList;
use wayland_client::protocol::wl_compositor::WlCompositor;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::WpCursorShapeDeviceV1;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_manager_v1::WpCursorShapeManagerV1;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1;
use wayland_protocols::wp::viewporter::client::wp_viewporter::WpViewporter;
use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;
use wayland_protocols::xdg::shell::client::xdg_wm_base::{self, XdgWmBase};
use wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::ZwlrLayerShellV1;

use crate::error::WaylandError;
use crate::state::WaylandState;

pub(crate) struct Globals {
    // Core
    pub(crate) compositor: WlCompositor,

    // Shell surfaces
    pub(crate) layer_shell: Option<ZwlrLayerShellV1>,
    pub(crate) xdg_wm_base: Option<XdgWmBase>,

    // Optional features
    pub(crate) viewporter: Option<WpViewporter>,
    pub(crate) fractional_scale: Option<WpFractionalScaleManagerV1>,
    pub(crate) activation: Option<XdgActivationV1>,
    pub(crate) cursor_shape: Option<WpCursorShapeManagerV1>,
}

impl Globals {
    pub(crate) fn new(
        globals: &GlobalList,
        queue_handle: &QueueHandle<WaylandState>,
    ) -> Result<Self, WaylandError> {
        let bound = Self::bind_all(globals, queue_handle)?;
        bound.log_summary();
        Ok(bound)
    }

    /// Warns about missing protocols once at startup, so a degraded shell is explainable.
    fn log_summary(&self) {
        tracing::debug!(version = self.compositor.version(), "bound wl_compositor");

        let report = |name: &str, present: bool, missing: &str| {
            if present {
                tracing::debug!("bound {name}");
            } else {
                tracing::warn!("{name} unavailable: {missing}");
            }
        };
        report(
            "zwlr_layer_shell_v1",
            self.layer_shell.is_some(),
            "bars and panels cannot be created",
        );
        report("xdg_wm_base", self.xdg_wm_base.is_some(), "windows cannot be created");
        report("wp_viewporter", self.viewporter.is_some(), "fractional scaling is disabled");
        report(
            "wp_fractional_scale_manager_v1",
            self.fractional_scale.is_some(),
            "falling back to integer scale",
        );
        report(
            "wp_cursor_shape_manager_v1",
            self.cursor_shape.is_some(),
            "the cursor over shell surfaces is undefined",
        );
        report("xdg_activation_v1", self.activation.is_some(), "focus requests are disabled");
    }

    fn bind_all(
        globals: &GlobalList,
        queue_handle: &QueueHandle<WaylandState>,
    ) -> Result<Self, WaylandError> {
        Ok(Self {
            compositor: globals.bind::<WlCompositor, _, _>(queue_handle, 1..=7, ())?,

            layer_shell: globals.bind::<ZwlrLayerShellV1, _, _>(queue_handle, 1..=5, ()).ok(),
            xdg_wm_base: globals.bind::<XdgWmBase, _, _>(queue_handle, 1..=7, ()).ok(),

            viewporter: globals.bind::<WpViewporter, _, _>(queue_handle, 1..=1, ()).ok(),
            fractional_scale: globals
                .bind::<WpFractionalScaleManagerV1, _, _>(queue_handle, 1..=1, ())
                .ok(),
            activation: globals.bind::<XdgActivationV1, _, _>(queue_handle, 1..=1, ()).ok(),
            cursor_shape: globals
                .bind::<WpCursorShapeManagerV1, _, _>(queue_handle, 1..=1, ())
                .ok(),
        })
    }

    pub(crate) fn layer_shell(&self) -> Result<&ZwlrLayerShellV1, WaylandError> {
        self.layer_shell.as_ref().ok_or(WaylandError::UnsupportedProtocol("zwlr_layer_shell_v1"))
    }

    pub(crate) fn xdg_wm_base(&self) -> Result<&XdgWmBase, WaylandError> {
        self.xdg_wm_base.as_ref().ok_or(WaylandError::UnsupportedProtocol("xdg_wm_base"))
    }
}

impl Dispatch<XdgWmBase, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        wm_base: &XdgWmBase,
        event: xdg_wm_base::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

delegate_noop!(WaylandState: ZwlrLayerShellV1);
delegate_noop!(WaylandState: WpViewporter);
delegate_noop!(WaylandState: WpFractionalScaleManagerV1);
delegate_noop!(WaylandState: XdgActivationV1);
delegate_noop!(WaylandState: WpCursorShapeManagerV1);
delegate_noop!(WaylandState: WpCursorShapeDeviceV1);
