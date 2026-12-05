//! Asks the compositor which GPU it renders on (`zwp_linux_dmabuf_v1` v4+
//! default feedback). Renderers use it to load only that GPU's driver.

use wayland_client::globals::GlobalList;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_dmabuf_feedback_v1::{self, ZwpLinuxDmabufFeedbackV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};

use crate::error::WaylandError;
use crate::state::WaylandState;

/// Queries the compositor's main device with one roundtrip. `None` when the
/// compositor lacks dmabuf feedback (v4); not an error.
pub(crate) fn query_main_device(
    globals: &GlobalList,
    queue: &mut EventQueue<WaylandState>,
    state: &mut WaylandState,
) -> Result<Option<u64>, WaylandError> {
    // v6 deprecates `main_device`, so stay at v5.
    let Ok(dmabuf) = globals.bind::<ZwpLinuxDmabufV1, _, _>(&queue.handle(), 4..=5, ()) else {
        tracing::debug!("no dmabuf feedback, compositor GPU unknown");
        return Ok(None);
    };
    let feedback = dmabuf.get_default_feedback(&queue.handle(), ());
    queue.roundtrip(state)?;
    feedback.destroy();
    dmabuf.destroy();

    let device = state.take_main_device();
    tracing::debug!(device = ?device.map(|d| format!("{}:{}", dev_major(d), dev_minor(d))), "compositor main device");
    Ok(device)
}

/// `major(3)` for a Linux `dev_t`.
pub(crate) fn dev_major(dev: u64) -> u32 {
    (((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0x0000_0fff)) as u32
}

/// `minor(3)` for a Linux `dev_t`.
pub(crate) fn dev_minor(dev: u64) -> u32 {
    (((dev >> 12) & 0xffff_ff00) | (dev & 0x0000_00ff)) as u32
}

delegate_noop!(WaylandState: ignore ZwpLinuxDmabufV1);

impl Dispatch<ZwpLinuxDmabufFeedbackV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ZwpLinuxDmabufFeedbackV1,
        event: zwp_linux_dmabuf_feedback_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // The format table fd (and everything else) is dropped: only the
        // device matters here.
        if let zwp_linux_dmabuf_feedback_v1::Event::MainDevice { device } = event
            && let Ok(bytes) = <[u8; 8]>::try_from(device.as_slice())
        {
            state.set_main_device(u64::from_ne_bytes(bytes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{dev_major, dev_minor};

    #[test]
    fn dev_t_split_matches_glibc() {
        // makedev(226, 128): /dev/dri/renderD128
        let dev = (226u64 << 8) | 128;
        assert_eq!((dev_major(dev), dev_minor(dev)), (226, 128));
        // Large numbers use the high bits.
        let dev = ((0x1234u64 & 0xfffff000) << 32)
            | ((0x1234 & 0xfff) << 8)
            | ((0x56789 & 0xffffff00) << 12)
            | (0x56789 & 0xff);
        assert_eq!((dev_major(dev), dev_minor(dev)), (0x1234, 0x56789));
    }
}
