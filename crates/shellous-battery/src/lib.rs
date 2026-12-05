//! Battery service for shells: charge level, charging state, charger and
//! time left, as signals.
//!
//! Read from `/sys/class/power_supply`, the kernel's own view, with no
//! daemon (UPower) and no D-Bus. The kernel's uevents wake the loop when a
//! charger is plugged or a battery reports a change. Firmware does not
//! always report every percent, so a slow timer (once a minute by default)
//! reads the level too. Each wakeup reads a few small files and writes only
//! the signals whose value changed.
//!
//! ```no_run
//! # use calloop::EventLoop;
//! use shellous_battery::BatteryService;
//! use shellous_service::Service;
//!
//! # let event_loop: EventLoop<()> = EventLoop::try_new().unwrap();
//! let battery = BatteryService::default().start(&event_loop.handle())?;
//! let label = move || format!("{}%", battery.percent().get());
//! # Ok::<(), shellous_battery::BatteryError>(())
//! ```

mod sysfs;
mod uevent;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, LoopHandle, Mode, PostAction};
use shellous_reactive::{ReadSignal, Signal, batch, create_root, signal};
use shellous_service::Service;
use thiserror::Error;

use crate::sysfs::Snapshot;

/// What the batteries are doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Status {
    Charging,
    Discharging,
    /// Full, on the charger.
    Full,
    /// On the charger but not charging (e.g. held below 100% to spare it).
    NotCharging,
    #[default]
    Unknown,
}

/// Errors from starting the battery service. A machine without a battery
/// is not one: [`Battery::present`] is false.
#[derive(Debug, Error)]
pub enum BatteryError {
    #[error("event loop: {0}")]
    Loop(calloop::Error),
}

/// The battery service: where to read and how often to recheck the level.
#[derive(Debug, Clone)]
pub struct BatteryService {
    root: PathBuf,
    refresh: Option<Duration>,
}

impl Default for BatteryService {
    fn default() -> Self {
        Self {
            root: PathBuf::from("/sys/class/power_supply"),
            refresh: Some(Duration::from_secs(60)),
        }
    }
}

impl BatteryService {
    /// How often to read the level besides on kernel events; `None` reads
    /// only on events (no timer wakeups, but the level may lag on firmware
    /// that does not report each percent). Default: a minute.
    pub fn refresh(mut self, every: Option<Duration>) -> Self {
        self.refresh = every;
        self
    }

    /// Reads supplies from `root` instead of `/sys/class/power_supply`.
    pub fn sysfs_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.root = root.into();
        self
    }
}

impl Service for BatteryService {
    type Handle = Battery;
    type Error = BatteryError;

    const NAME: &'static str = "battery";

    fn start<D: 'static>(self, handle: &LoopHandle<'static, D>) -> Result<Battery, BatteryError> {
        let now = sysfs::read(&self.root);
        let battery = Battery::new(now);
        tracing::info!(present = now.present, percent = now.percent, status = ?now.status, "battery service started");
        let watch = Rc::new(Watch { root: self.root, battery });

        match uevent::socket() {
            Ok(fd) => {
                let watch = Rc::clone(&watch);
                let mut buf = vec![0u8; 8192];
                let source = Generic::new(fd, Interest::READ, Mode::Level);
                handle
                    .insert_source(source, move |_, fd, _| {
                        if uevent::drain(fd, &mut buf)? {
                            watch.update();
                        }
                        Ok(PostAction::Continue)
                    })
                    .map_err(|e| BatteryError::Loop(e.error))?;
            }
            // Containers and sandboxes may refuse netlink; the timer still
            // reads the level, plugging in shows up late.
            Err(error) => {
                tracing::warn!(%error, "no kernel uevents, battery changes are only read on the timer")
            }
        }

        if let Some(every) = self.refresh {
            handle
                .insert_source(Timer::from_duration(every), move |_, (), _| {
                    watch.update();
                    TimeoutAction::ToDuration(every)
                })
                .map_err(|e| BatteryError::Loop(e.error))?;
        }
        Ok(battery)
    }
}

/// What the sources share: where to read and what to write.
struct Watch {
    root: PathBuf,
    battery: Battery,
}

impl Watch {
    fn update(&self) {
        let now = sysfs::read(&self.root);
        tracing::debug!(?now, "battery read");
        batch(|| self.battery.set(now));
    }
}

/// Live battery state. `Copy`, so closures can capture it freely. Every
/// signal changes only when its value does.
#[derive(Debug, Clone, Copy)]
pub struct Battery {
    present: Signal<bool>,
    percent: Signal<u8>,
    status: Signal<Status>,
    on_ac: Signal<bool>,
    time_left: Signal<Option<Duration>>,
}

impl Battery {
    fn new(s: Snapshot) -> Self {
        // Not owned by the current scope: the state lives as long as the
        // process, like the sources that update it.
        let (battery, _root) = create_root(|| Self {
            present: signal(s.present),
            percent: signal(s.percent),
            status: signal(s.status),
            on_ac: signal(s.on_ac),
            time_left: signal(s.time_left),
        });
        battery
    }

    fn set(&self, s: Snapshot) {
        self.present.set_if_changed(s.present);
        self.percent.set_if_changed(s.percent);
        self.status.set_if_changed(s.status);
        self.on_ac.set_if_changed(s.on_ac);
        self.time_left.set_if_changed(s.time_left);
    }

    /// The machine has a battery (laptops: true; desktops: false).
    pub fn present(&self) -> ReadSignal<bool> {
        self.present.read_only()
    }

    /// Charge, 0–100, all batteries together.
    pub fn percent(&self) -> ReadSignal<u8> {
        self.percent.read_only()
    }

    pub fn status(&self) -> ReadSignal<Status> {
        self.status.read_only()
    }

    /// A charger (mains, USB-C) is connected.
    pub fn on_ac(&self) -> ReadSignal<bool> {
        self.on_ac.read_only()
    }

    /// Until empty while discharging, until full while charging, to the
    /// minute; `None` when idle or unknown.
    pub fn time_left(&self) -> ReadSignal<Option<Duration>> {
        self.time_left.read_only()
    }
}
