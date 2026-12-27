//! The headset's own battery, from the kernel's power supply class.

use std::path::Path;

/// How full the battery is, and whether it is charging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Battery {
    pub percent: u8,
    pub charging: bool,
}

/// The device's battery, if it has one: not a controller's, a mouse's or a
/// keyboard's, which the kernel marks as a device's.
pub fn read() -> Option<Battery> {
    read_in(Path::new("/sys/class/power_supply"))
}

fn read_in(dir: &Path) -> Option<Battery> {
    let mut supplies: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    supplies.sort();
    supplies.into_iter().find_map(|p| {
        let get = |name: &str| {
            std::fs::read_to_string(p.join(name))
                .ok()
                .map(|s| s.trim().to_owned())
        };
        if get("type")? != "Battery" || get("scope").as_deref() == Some("Device") {
            return None;
        }
        Some(Battery {
            percent: get("capacity")?.parse::<u8>().ok()?.min(100),
            charging: get("status").as_deref() == Some("Charging"),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("fp-battery-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn supply(dir: &Path, name: &str, files: &[(&str, &str)]) {
        let d = dir.join(name);
        std::fs::create_dir_all(&d).unwrap();
        for (f, v) in files {
            std::fs::write(d.join(f), format!("{v}\n")).unwrap();
        }
    }

    #[test]
    fn the_headsets_battery_is_read_and_a_controllers_left_out() {
        let dir = folder("read");
        supply(&dir, "charger", &[("type", "USB"), ("online", "1")]);
        supply(
            &dir,
            "controller",
            &[("type", "Battery"), ("scope", "Device"), ("capacity", "40")],
        );
        supply(
            &dir,
            "max1720x_bat",
            &[
                ("type", "Battery"),
                ("status", "Discharging"),
                ("capacity", "96"),
            ],
        );
        assert_eq!(
            read_in(&dir),
            Some(Battery {
                percent: 96,
                charging: false
            })
        );
        supply(&dir, "max1720x_bat", &[("status", "Charging")]);
        assert!(read_in(&dir).unwrap().charging);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_battery_is_none() {
        let dir = folder("none");
        supply(&dir, "charger", &[("type", "USB")]);
        assert_eq!(read_in(&dir), None);
        assert_eq!(read_in(&dir.join("missing")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
