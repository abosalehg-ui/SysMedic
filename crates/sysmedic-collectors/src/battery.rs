use std::fs;
use std::path::Path;

use sysmedic_core::snapshot::BatteryInfo;
use sysmedic_core::{Collector, Snapshot};

use crate::util;

pub struct BatteryCollector;

impl Collector for BatteryCollector {
    fn name(&self) -> &'static str {
        "battery"
    }

    fn collect(&self, snapshot: &mut Snapshot) {
        let Ok(entries) = fs::read_dir("/sys/class/power_supply") else {
            return; // desktops/VMs: no battery is not an error
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !is_system_battery(&dir) {
                continue;
            }
            let capacity_percent =
                util::read_trimmed(dir.join("capacity")).and_then(|v| v.parse().ok());
            let health_percent = ["energy", "charge"].iter().find_map(|prefix| {
                let full: f64 = util::read_trimmed(dir.join(format!("{prefix}_full")))?
                    .parse()
                    .ok()?;
                let design: f64 = util::read_trimmed(dir.join(format!("{prefix}_full_design")))?
                    .parse()
                    .ok()?;
                (design > 0.0).then_some(full / design * 100.0)
            });
            snapshot.battery = Some(BatteryInfo {
                capacity_percent,
                health_percent,
            });
            return;
        }
    }
}

/// Whether a `/sys/class/power_supply` entry is the battery that powers this
/// machine.
///
/// Wireless mice, keyboards and headsets register there too, as
/// `type=Battery` with `scope=Device`. Taking the first `Battery` entry could
/// therefore report a mouse's charge as the laptop's.
fn is_system_battery(dir: &Path) -> bool {
    util::read_trimmed(dir.join("type")).as_deref() == Some("Battery")
        && util::read_trimmed(dir.join("scope")).as_deref() != Some("Device")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supply(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, value) in files {
            fs::write(dir.path().join(name), format!("{value}\n")).unwrap();
        }
        dir
    }

    #[test]
    fn a_peripheral_battery_is_not_the_systems() {
        let mouse = supply(&[("type", "Battery"), ("scope", "Device")]);
        assert!(!is_system_battery(mouse.path()));
        // Laptops either say `System` or publish no scope at all.
        let laptop = supply(&[("type", "Battery"), ("scope", "System")]);
        assert!(is_system_battery(laptop.path()));
        let no_scope = supply(&[("type", "Battery")]);
        assert!(is_system_battery(no_scope.path()));
        let charger = supply(&[("type", "Mains")]);
        assert!(!is_system_battery(charger.path()));
    }
}
