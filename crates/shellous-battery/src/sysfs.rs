//! Reading `/sys/class/power_supply`: every supply's `uevent` file lists all
//! its properties, so one read per supply gives the whole state.

use std::path::Path;
use std::time::Duration;

use crate::Status;

/// The batteries and chargers combined, as the shell shows them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Snapshot {
    pub(crate) present: bool,
    pub(crate) percent: u8,
    pub(crate) status: Status,
    pub(crate) on_ac: bool,
    pub(crate) time_left: Option<Duration>,
}

/// One battery's numbers, energies in µWh and power in µW.
#[derive(Debug, Default)]
struct Cell {
    status: Status,
    capacity: Option<f64>,
    energy_now: Option<f64>,
    energy_full: Option<f64>,
    power: Option<f64>,
}

/// Reads every supply under `root`. A missing or unreadable directory reads
/// as no battery and no charger.
pub(crate) fn read(root: &Path) -> Snapshot {
    let mut cells = Vec::new();
    let mut on_ac = false;
    let Ok(entries) = std::fs::read_dir(root) else { return Snapshot::default() };
    for entry in entries.flatten() {
        let Ok(uevent) = std::fs::read_to_string(entry.path().join("uevent")) else { continue };
        let prop = |key: &str| property(&uevent, key);
        // Batteries of mice, keyboards and phones say so; they do not power
        // this machine.
        if prop("SCOPE") == Some("Device") {
            continue;
        }
        match prop("TYPE") {
            Some("Battery") if prop("PRESENT") != Some("0") => cells.push(cell(&uevent)),
            Some("Battery") => {}
            Some(_) => on_ac |= prop("ONLINE") == Some("1"),
            None => {}
        }
    }
    combine(&cells, on_ac)
}

/// The value of `POWER_SUPPLY_<key>` in a uevent file.
fn property<'a>(uevent: &'a str, key: &str) -> Option<&'a str> {
    uevent
        .lines()
        .find_map(|line| line.strip_prefix("POWER_SUPPLY_")?.strip_prefix(key)?.strip_prefix('='))
}

fn cell(uevent: &str) -> Cell {
    let num = |key: &str| property(uevent, key).and_then(|v| v.trim().parse::<f64>().ok());
    // Some batteries report charge (µAh) and current (µA) instead of energy
    // and power; convert with the voltage.
    let volts = num("VOLTAGE_NOW").or_else(|| num("VOLTAGE_MIN_DESIGN")).map(|uv| uv / 1e6);
    let energy = |e: &str, c: &str| num(e).or_else(|| Some(num(c)? * volts?));
    Cell {
        status: match property(uevent, "STATUS") {
            Some("Charging") => Status::Charging,
            Some("Discharging") => Status::Discharging,
            Some("Full") => Status::Full,
            Some("Not charging") => Status::NotCharging,
            _ => Status::Unknown,
        },
        capacity: num("CAPACITY"),
        energy_now: energy("ENERGY_NOW", "CHARGE_NOW"),
        energy_full: energy("ENERGY_FULL", "CHARGE_FULL"),
        power: num("POWER_NOW").or_else(|| Some(num("CURRENT_NOW")?.abs() * volts?)).map(f64::abs),
    }
}

/// Several batteries count as one, weighted by their energy (as UPower
/// does).
fn combine(cells: &[Cell], on_ac: bool) -> Snapshot {
    if cells.is_empty() {
        return Snapshot { on_ac, ..Snapshot::default() };
    }
    let sum = |f: fn(&Cell) -> Option<f64>| cells.iter().map(f).sum::<Option<f64>>();
    let (now, full) = (sum(|c| c.energy_now), sum(|c| c.energy_full).filter(|&f| f > 0.0));
    let percent = match (now, full) {
        (Some(now), Some(full)) => now / full * 100.0,
        _ => cells.iter().filter_map(|c| c.capacity).sum::<f64>() / cells.len() as f64,
    };

    let any = |s: Status| cells.iter().any(|c| c.status == s);
    let status = if any(Status::Charging) {
        Status::Charging
    } else if any(Status::Discharging) {
        Status::Discharging
    } else if cells.iter().all(|c| c.status == Status::Full) {
        Status::Full
    } else if any(Status::NotCharging) {
        Status::NotCharging
    } else {
        Status::Unknown
    };

    // Hours at the current rate, to the minute; nothing while idle or when
    // the estimate is absurd (rates jump right after plugging in), and
    // nothing once it rounds to zero (topping off at 100%).
    let power = sum(|c| c.power).filter(|&p| p > 0.0);
    let hours = match (status, now, full, power) {
        (Status::Discharging, Some(now), _, Some(p)) => Some(now / p),
        (Status::Charging, Some(now), Some(full), Some(p)) => Some((full - now).max(0.0) / p),
        _ => None,
    };
    let minutes = hours.map(|h| (h * 60.0).round()).filter(|m| (1.0..48.0 * 60.0).contains(m));
    let time_left = minutes.map(|m| Duration::from_secs(m as u64 * 60));

    Snapshot {
        present: true,
        percent: percent.round().clamp(0.0, 100.0) as u8,
        status,
        on_ac,
        time_left,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A fake `/sys/class/power_supply` with the given supplies.
    fn fake(supplies: &[(&str, &str)]) -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("shellous-battery-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (name, uevent) in supplies {
            std::fs::create_dir_all(root.join(name)).unwrap();
            std::fs::write(root.join(name).join("uevent"), uevent).unwrap();
        }
        root
    }

    const BAT: &str = "POWER_SUPPLY_NAME=BAT0\nPOWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_STATUS=Discharging\n\
        POWER_SUPPLY_PRESENT=1\nPOWER_SUPPLY_POWER_NOW=10000000\nPOWER_SUPPLY_ENERGY_FULL=80000000\n\
        POWER_SUPPLY_ENERGY_NOW=40000000\nPOWER_SUPPLY_CAPACITY=50\n";
    const AC_OFF: &str = "POWER_SUPPLY_NAME=ADP0\nPOWER_SUPPLY_TYPE=Mains\nPOWER_SUPPLY_ONLINE=0\n";
    const AC_ON: &str = "POWER_SUPPLY_NAME=ADP0\nPOWER_SUPPLY_TYPE=Mains\nPOWER_SUPPLY_ONLINE=1\n";

    #[test]
    fn discharging_battery_with_time_left() {
        let s = read(&fake(&[("BAT0", BAT), ("ADP0", AC_OFF)]));
        assert_eq!(
            s,
            Snapshot {
                present: true,
                percent: 50,
                status: Status::Discharging,
                on_ac: false,
                time_left: Some(Duration::from_secs(4 * 3600)),
            }
        );
    }

    #[test]
    fn charging_counts_time_to_full() {
        let bat = BAT.replace("Discharging", "Charging");
        let s = read(&fake(&[("BAT0", &bat), ("ADP0", AC_ON)]));
        assert_eq!(
            (s.status, s.on_ac, s.time_left),
            (Status::Charging, true, Some(Duration::from_secs(4 * 3600)))
        );
    }

    #[test]
    fn topping_off_has_no_time_left() {
        let bat = BAT.replace("Discharging", "Charging").replace("40000000", "79990000");
        assert_eq!(
            read(&fake(&[("BAT0", &bat)])).time_left,
            None,
            "seconds from full round to nothing"
        );
    }

    #[test]
    fn charge_and_current_are_converted_with_voltage() {
        let bat = "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_STATUS=Discharging\nPOWER_SUPPLY_VOLTAGE_NOW=10000000\n\
            POWER_SUPPLY_CHARGE_FULL=5000000\nPOWER_SUPPLY_CHARGE_NOW=1000000\nPOWER_SUPPLY_CURRENT_NOW=-2000000\n";
        let s = read(&fake(&[("BAT1", bat)]));
        assert_eq!((s.percent, s.time_left), (20, Some(Duration::from_secs(30 * 60))));
    }

    #[test]
    fn two_batteries_weigh_by_energy() {
        let small = BAT.replace("80000000", "20000000").replace("40000000", "20000000");
        let s = read(&fake(&[("BAT0", BAT), ("BAT1", &small)]));
        assert_eq!(s.percent, 60, "(40 + 20) / (80 + 20)");
    }

    #[test]
    fn device_batteries_and_absent_ones_are_ignored() {
        let mouse = BAT.replace(
            "POWER_SUPPLY_TYPE=Battery",
            "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_SCOPE=Device",
        );
        let empty_bay = BAT.replace("PRESENT=1", "PRESENT=0");
        let s = read(&fake(&[("hidpp_battery_0", &mouse), ("BAT1", &empty_bay), ("ADP0", AC_ON)]));
        assert_eq!(s, Snapshot { on_ac: true, ..Snapshot::default() });
    }

    #[test]
    fn missing_sysfs_reads_as_nothing() {
        assert_eq!(read(Path::new("/nonexistent/power_supply")), Snapshot::default());
    }
}
