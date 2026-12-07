//! The data-control protocols: `ext-data-control-v1` (the standard one) and
//! `wlr-data-control-unstable-v1` (what older compositors have). They have
//! the same shape, so one macro implements both, and small enums hide which
//! one is in use.

use std::collections::HashMap;
use std::os::fd::{BorrowedFd, OwnedFd};

use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalList, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

/// What the protocol objects report, collected while dispatching and
/// handled afterwards, outside the event queue's borrow.
#[derive(Default)]
pub(crate) struct State {
    /// MIME types of offers announced but not yet made the selection.
    mimes: HashMap<ObjectId, Vec<String>>,
    pub(crate) events: Vec<Event>,
}

pub(crate) enum Event {
    /// The clipboard holds something new, offered as `mimes`.
    Selection { offer: Offer, mimes: Vec<String> },
    /// The clipboard was emptied (its owner went away).
    Cleared,
    /// A client pastes from our source `source`: write the data to `fd`.
    Send { source: ObjectId, mime: String, fd: OwnedFd },
    /// Our source `source` no longer owns the clipboard.
    Cancelled(ObjectId),
    /// The seat is gone: no more clipboard events.
    Finished,
}

/// The implementation of one protocol, given its types under the names
/// `Manager`, `Device`, `Source`, `Offer` (and modules `device`, `offer`,
/// `source`), wrapped in the `$variant` of the enums below.
macro_rules! data_control {
    ($variant:ident) => {
        impl Dispatch<Manager, ()> for State {
            fn event(
                _: &mut Self,
                _: &Manager,
                _: <Manager as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }

        impl Dispatch<Device, ()> for State {
            fn event(
                state: &mut Self,
                _: &Device,
                event: device::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    device::Event::DataOffer { id } => {
                        state.mimes.insert(id.id(), Vec::new());
                    }
                    device::Event::Selection { id: Some(offer) } => {
                        let mimes = state.mimes.remove(&offer.id()).unwrap_or_default();
                        let offer = super::Offer::$variant(offer);
                        state.events.push(Event::Selection { offer, mimes });
                    }
                    device::Event::Selection { id: None } => state.events.push(Event::Cleared),
                    // Only the clipboard is recorded, not the primary
                    // selection (what is highlighted).
                    device::Event::PrimarySelection { id: Some(offer) } => {
                        state.mimes.remove(&offer.id());
                        offer.destroy();
                    }
                    device::Event::Finished => state.events.push(Event::Finished),
                    _ => {}
                }
            }

            wayland_client::event_created_child!(State, Device, [
                device::EVT_DATA_OFFER_OPCODE => (Offer, ()),
            ]);
        }

        impl Dispatch<Offer, ()> for State {
            fn event(
                state: &mut Self,
                offer: &Offer,
                event: offer::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let offer::Event::Offer { mime_type } = event
                    && let Some(mimes) = state.mimes.get_mut(&offer.id())
                {
                    mimes.push(mime_type);
                }
            }
        }

        impl Dispatch<Source, ()> for State {
            fn event(
                state: &mut Self,
                source: &Source,
                event: source::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    source::Event::Send { mime_type, fd } => {
                        state.events.push(Event::Send { source: source.id(), mime: mime_type, fd })
                    }
                    source::Event::Cancelled => state.events.push(Event::Cancelled(source.id())),
                    _ => {}
                }
            }
        }
    };
}

mod ext {
    use super::*;
    pub(super) use wayland_protocols::ext::data_control::v1::client::{
        ext_data_control_device_v1::{self as device, ExtDataControlDeviceV1 as Device},
        ext_data_control_manager_v1::ExtDataControlManagerV1 as Manager,
        ext_data_control_offer_v1::{self as offer, ExtDataControlOfferV1 as Offer},
        ext_data_control_source_v1::{self as source, ExtDataControlSourceV1 as Source},
    };

    data_control!(Ext);
}

mod wlr {
    use super::*;
    pub(super) use wayland_protocols_wlr::data_control::v1::client::{
        zwlr_data_control_device_v1::{self as device, ZwlrDataControlDeviceV1 as Device},
        zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 as Manager,
        zwlr_data_control_offer_v1::{self as offer, ZwlrDataControlOfferV1 as Offer},
        zwlr_data_control_source_v1::{self as source, ZwlrDataControlSourceV1 as Source},
    };

    data_control!(Wlr);
}

/// Calls `$method` on whichever protocol's object `$self` wraps.
macro_rules! either {
    ($self:expr, $object:ident => $body:expr) => {
        match $self {
            Self::Ext($object) => $body,
            Self::Wlr($object) => $body,
        }
    };
}

pub(crate) enum Manager {
    Ext(ext::Manager),
    Wlr(wlr::Manager),
}

impl Manager {
    /// The standard protocol if the compositor has it, else the wlr one.
    pub(crate) fn bind(globals: &GlobalList, qh: &QueueHandle<State>) -> Option<Self> {
        if let Ok(manager) = globals.bind(qh, 1..=1, ()) {
            return Some(Self::Ext(manager));
        }
        globals.bind(qh, 1..=2, ()).ok().map(Self::Wlr)
    }

    pub(crate) fn protocol(&self) -> &'static str {
        match self {
            Self::Ext(_) => "ext-data-control-v1",
            Self::Wlr(_) => "wlr-data-control-unstable-v1",
        }
    }

    pub(crate) fn device(&self, seat: &WlSeat, qh: &QueueHandle<State>) -> Device {
        match self {
            Self::Ext(m) => Device::Ext(m.get_data_device(seat, qh, ())),
            Self::Wlr(m) => Device::Wlr(m.get_data_device(seat, qh, ())),
        }
    }

    pub(crate) fn source(&self, qh: &QueueHandle<State>) -> Source {
        match self {
            Self::Ext(m) => Source::Ext(m.create_data_source(qh, ())),
            Self::Wlr(m) => Source::Wlr(m.create_data_source(qh, ())),
        }
    }
}

pub(crate) enum Device {
    Ext(ext::Device),
    Wlr(wlr::Device),
}

impl Device {
    /// Makes `source` own the clipboard.
    pub(crate) fn set_selection(&self, source: &Source) {
        match (self, source) {
            (Self::Ext(d), Source::Ext(s)) => d.set_selection(Some(s)),
            (Self::Wlr(d), Source::Wlr(s)) => d.set_selection(Some(s)),
            _ => unreachable!("sources come from the device's own manager"),
        }
    }
}

pub(crate) enum Source {
    Ext(ext::Source),
    Wlr(wlr::Source),
}

impl Source {
    pub(crate) fn id(&self) -> ObjectId {
        either!(self, s => s.id())
    }

    pub(crate) fn offer(&self, mime: &str) {
        either!(self, s => s.offer(mime.to_owned()))
    }

    pub(crate) fn destroy(&self) {
        either!(self, s => s.destroy())
    }
}

pub(crate) enum Offer {
    Ext(ext::Offer),
    Wlr(wlr::Offer),
}

impl Offer {
    /// Asks the clipboard's owner to write the data as `mime` into `fd`.
    pub(crate) fn receive(&self, mime: &str, fd: BorrowedFd<'_>) {
        either!(self, o => o.receive(mime.to_owned(), fd))
    }

    pub(crate) fn destroy(&self) {
        either!(self, o => o.destroy())
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
