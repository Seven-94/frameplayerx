//! The PC's graphics chips, and SteamVR started on one of them.
//!
//! SteamVR picks its chip as it starts, and what it shows has to be drawn on
//! the same one. It has no setting for it, but sees only the chips of the
//! Vulkan drivers it is started with.

use crate::platform::dbus::Bus;
use ash::vk;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use zbus::message::Message;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Has a copy of the app list the chips of the drivers it is started with.
pub const LIST: &str = "--list-chips";
/// Which driver files Vulkan reads: the old name, for old loaders, and the
/// new.
const DRIVER_FILES: [&str; 2] = ["VK_ICD_FILENAMES", "VK_DRIVER_FILES"];

/// A graphics chip SteamVR can run on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    /// Its maker's PCI number and its own, as `1002:150e`.
    pub id: String,
    pub name: String,
    /// On a card of its own, not part of the processor.
    discrete: bool,
    /// The file that names its driver.
    driver: PathBuf,
}

/// The chips to pick from, the one SteamVR would take first; none where
/// there is nothing to pick.
pub fn to_pick_from() -> Vec<Chip> {
    let set = |name: &&str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    // Asking every driver takes a moment, and wakes a chip that sleeps.
    if graphics_devices(Path::new("/sys/bus/pci/devices")) < 2
        || DRIVER_FILES.iter().any(set)
        || super::is_running("vrserver")
        || !fp_xr::steamvr_is_current()
    {
        return Vec::new();
    }
    let drivers = driver_files(&vulkan_folders(|name| std::env::var_os(name)));
    let chips = std::thread::scope(|s| {
        let asked: Vec<_> = drivers.iter().map(|d| s.spawn(|| ask(d))).collect();
        let answers = asked.into_iter().map(|a| a.join().unwrap_or_default());
        answers.flatten().collect()
    });
    let chips = in_order(chips);
    let names: Vec<_> = chips.iter().map(|c| c.name.as_str()).collect();
    log::info!("graphics chips: {}", names.join(", "));
    if chips.len() < 2 { Vec::new() } else { chips }
}

fn in_order(mut chips: Vec<Chip>) -> Vec<Chip> {
    let mut seen = BTreeSet::new();
    // Two drivers can have the same one.
    chips.retain(|c| seen.insert(c.id.clone()));
    chips.sort_by(|a, b| (b.discrete, &a.name).cmp(&(a.discrete, &b.name)));
    chips
}

/// How many graphics devices the PC has, from the kernel's list of what is
/// on its PCI bus.
fn graphics_devices(pci: &Path) -> usize {
    let devices = std::fs::read_dir(pci).into_iter().flatten().flatten();
    devices
        .filter_map(|d| std::fs::read_to_string(d.path().join("class")).ok())
        .filter(|class| class.starts_with("0x03"))
        .count()
}

/// Where Vulkan looks for what is installed.
fn vulkan_folders(var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let get = |name: &str| var(name).filter(|v| !v.is_empty());
    let home = |name: &str, under: &str| {
        let own = get(name).map(PathBuf::from);
        own.or_else(|| Some(PathBuf::from(get("HOME")?).join(under)))
    };
    let all = |name: &str, usual: &str| {
        let set = get(name).unwrap_or_else(|| usual.into());
        std::env::split_paths(&set).collect::<Vec<_>>()
    };
    home("XDG_CONFIG_HOME", ".config")
        .into_iter()
        .chain(all("XDG_CONFIG_DIRS", "/etc/xdg"))
        .chain(["/etc".into()])
        .chain(home("XDG_DATA_HOME", ".local/share"))
        .chain(all("XDG_DATA_DIRS", "/usr/local/share:/usr/share"))
        .map(|d| d.join("vulkan/icd.d"))
        .collect()
}

fn driver_files(folders: &[PathBuf]) -> Vec<PathBuf> {
    let files: BTreeSet<PathBuf> = folders
        .iter()
        .flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten())
        .map(|f| f.path())
        .filter(|f| f.extension().is_some_and(|e| e == "json"))
        .collect();
    files.into_iter().collect()
}

/// The chips one driver has. A copy of the app asks it: a driver that is
/// broken, or another processor's, can't hurt this one.
fn ask(driver: &Path) -> Vec<Chip> {
    const PATIENCE: Duration = Duration::from_secs(10);
    let answer = || -> io::Result<String> {
        let mut command = Command::new(std::env::current_exe()?);
        for name in DRIVER_FILES {
            command.env(name, driver);
        }
        let mut child = command
            .arg(LIST)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let since = Instant::now();
        while child.try_wait()?.is_none() {
            if since.elapsed() > PATIENCE {
                child.kill()?;
                child.wait()?;
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(String::from_utf8_lossy(&child.wait_with_output()?.stdout).into_owned())
    };
    match answer() {
        Ok(lines) => lines.lines().filter_map(|l| read(l, driver)).collect(),
        Err(e) => {
            log::warn!("{}: {e}", driver.display());
            Vec::new()
        }
    }
}

/// Before each line of [`print()`]'s, as drivers and layers print too.
const MARK: &str = "chip";

fn read(line: &str, driver: &Path) -> Option<Chip> {
    let mut parts = line.splitn(4, '\t');
    if parts.next()? != MARK {
        return None;
    }
    let (kind, id, name) = (parts.next()?, parts.next()?, parts.next()?);
    Some(Chip {
        id: id.into(),
        name: plain(name).into(),
        discrete: kind == "discrete",
        driver: driver.into(),
    })
}

/// A chip's name without Mesa's own name for it, as in
/// `AMD Radeon 890M Graphics (RADV STRIX1)`.
fn plain(name: &str) -> &str {
    let name = name.trim();
    let end = name.strip_suffix(')').and_then(|n| n.rfind(" ("));
    end.map_or(name, |at| &name[..at])
}

/// Prints the chips of the drivers this copy was started with.
pub fn print() -> Result<()> {
    // SAFETY: the system's own Vulkan, loaded once. The instance is used
    // here alone and destroyed after; its create info outlives the call.
    unsafe {
        let entry = ash::Entry::load()?;
        let app = vk::ApplicationInfo::default().api_version(fp_render::gpu::API_VERSION);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let instance = entry.create_instance(&info, None)?;
        for chip in instance.enumerate_physical_devices().unwrap_or_default() {
            let p = instance.get_physical_device_properties(chip);
            let kind = match p.device_type {
                vk::PhysicalDeviceType::DISCRETE_GPU => "discrete",
                vk::PhysicalDeviceType::INTEGRATED_GPU => "integrated",
                // The processor standing in for one.
                _ => continue,
            };
            let name = p.device_name_as_c_str()?.to_string_lossy();
            if p.api_version >= fp_render::gpu::API_VERSION {
                println!(
                    "{MARK}\t{kind}\t{:04x}:{:04x}\t{name}",
                    p.vendor_id, p.device_id
                );
            }
        }
        instance.destroy_instance(None);
    }
    Ok(())
}

/// Starts SteamVR on `chip`, one of `chips`. `on` says whether to go on
/// waiting for Steam. `false` when it can't be started.
pub fn start_steamvr(chip: &Chip, chips: &[Chip], mut on: impl FnMut() -> bool) -> bool {
    // SteamVR takes it by itself, and Steam's own way of starting it has the
    // launch options it was given there.
    if chip.discrete && chips.iter().filter(|c| c.discrete).count() == 1 {
        return fp_xr::start_steamvr();
    }
    let Some(helper) = steams_helper(&mut on) else {
        return false;
    };
    let mut vars: Vec<(&str, OsString)> = DRIVER_FILES
        .map(|name| (name, chip.driver.clone().into()))
        .into();
    if chips.iter().filter(|c| c.driver == chip.driver).count() > 1 {
        // Has Mesa show only this one of its driver's.
        vars.push(("MESA_VK_DEVICE_SELECT", format!("{}!", chip.id).into()));
    }
    vars.push(("SRT_LAUNCHER_SERVICE_ALONGSIDE_STEAM", helper.into()));
    log::info!("SteamVR is to run on {}", chip.name);
    fp_xr::start_steamvr_with(&vars)
}

/// The name Steam takes requests under on the session bus. SteamVR has Steam
/// start its compositor that way, and knows the name only from Steam: it is
/// another each time Steam starts. Starts Steam if it isn't running.
fn steams_helper(on: &mut impl FnMut() -> bool) -> Option<String> {
    const PREFIX: &str = "com.steampowered.PressureVessel.LaunchAlongsideSteam";
    /// Steam may update itself first.
    const PATIENCE: Duration = Duration::from_secs(120);
    let started = Instant::now();
    let mut asked = false;
    loop {
        match session_names() {
            Ok(names) => {
                if let Some(name) = names.into_iter().find(|n| n.starts_with(PREFIX)) {
                    return Some(name);
                }
            }
            Err(e) => log::warn!("session bus: {e}"),
        }
        if !asked {
            asked = true;
            if !fp_xr::start_steam() {
                return None;
            }
        }
        if started.elapsed() > PATIENCE {
            log::warn!("Steam isn't running");
            return None;
        }
        let from = Instant::now();
        while from.elapsed() < Duration::from_millis(500) {
            if !on() {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The names programs go by on the desktop's bus.
fn session_names() -> Result<Vec<String>> {
    const PATIENCE: Duration = Duration::from_secs(5);
    let bus = Bus::connect(session_bus(|name| std::env::var(name).ok())?)?;
    let ask = Message::method_call("/org/freedesktop/DBus", "ListNames")
        .destination("org.freedesktop.DBus")
        .interface("org.freedesktop.DBus")
        .build(&())?;
    let serial = ask.primary_header().serial_num();
    bus.send(&ask)?;
    let deadline = Instant::now() + PATIENCE;
    loop {
        let message = bus.messages.recv_deadline(deadline)?;
        if message.header().reply_serial() == Some(serial) {
            return Ok(message.body().deserialize()?);
        }
    }
}

fn session_bus(var: impl Fn(&str) -> Option<String>) -> io::Result<UnixStream> {
    let addresses = var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
    for address in addresses.split(';') {
        let parts = address.strip_prefix("unix:").unwrap_or_default().split(',');
        for (key, value) in parts.filter_map(|p| p.split_once('=')) {
            match key {
                "path" => return UnixStream::connect(value),
                "abstract" => {
                    return UnixStream::connect_addr(&SocketAddr::from_abstract_name(value)?);
                }
                _ => {}
            }
        }
    }
    let runtime = var("XDG_RUNTIME_DIR").ok_or(io::ErrorKind::NotFound)?;
    UnixStream::connect(Path::new(&runtime).join("bus"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chip(id: &str, name: &str, discrete: bool) -> Chip {
        Chip {
            id: id.into(),
            name: name.into(),
            discrete,
            driver: "a.json".into(),
        }
    }

    #[test]
    fn a_drivers_answer_is_read_past_what_else_it_prints() {
        let driver = Path::new("/usr/share/vulkan/icd.d/radeon_icd.x86_64.json");
        let line = "chip\tintegrated\t1002:150e\tAMD Radeon 890M Graphics (RADV STRIX1)";
        let found = read(line, driver).unwrap();
        assert_eq!(
            (found.name.as_str(), found.id.as_str(), found.discrete),
            ("AMD Radeon 890M Graphics", "1002:150e", false)
        );
        assert_eq!(found.driver, driver);
        assert_eq!(read("WARNING: some layer", driver), None);
        assert_eq!(read("", driver), None);
    }

    #[test]
    fn only_mesas_name_at_the_end_is_left_out() {
        assert_eq!(
            plain("NVIDIA GeForce RTX 4060 Laptop GPU"),
            "NVIDIA GeForce RTX 4060 Laptop GPU"
        );
        assert_eq!(
            plain("Intel(R) Arc(tm) Graphics (MTL)"),
            "Intel(R) Arc(tm) Graphics"
        );
        assert_eq!(plain("Intel(R)"), "Intel(R)");
    }

    #[test]
    fn cards_come_first_and_each_chip_once() {
        let radeon = chip("1002:150e", "AMD Radeon 890M Graphics", false);
        let rtx = chip("10de:28e0", "NVIDIA GeForce RTX 4060 Laptop GPU", true);
        let chips = in_order(vec![radeon.clone(), rtx.clone(), radeon.clone()]);
        assert_eq!(chips, [rtx, radeon]);
    }

    #[test]
    fn drivers_are_looked_for_where_vulkan_does() {
        let home = |name: &str| (name == "HOME").then(|| "/home/me".into());
        assert_eq!(
            vulkan_folders(home),
            [
                "/home/me/.config/vulkan/icd.d",
                "/etc/xdg/vulkan/icd.d",
                "/etc/vulkan/icd.d",
                "/home/me/.local/share/vulkan/icd.d",
                "/usr/local/share/vulkan/icd.d",
                "/usr/share/vulkan/icd.d",
            ]
            .map(PathBuf::from)
        );
        let set = |name: &str| (name == "XDG_DATA_DIRS").then(|| "/a:/b".into());
        let folders = vulkan_folders(set);
        assert!(folders.ends_with(&["/a/vulkan/icd.d".into(), "/b/vulkan/icd.d".into()]));
    }

    #[test]
    fn graphics_devices_are_counted_by_their_class() {
        let pci = std::env::temp_dir().join(format!("fpx-pci-{}", std::process::id()));
        for (device, class) in [
            ("0000:01:00.0", "0x030000"),
            ("0000:01:00.1", "0x040300"),
            ("0000:65:00.0", "0x038000"),
        ] {
            std::fs::create_dir_all(pci.join(device)).unwrap();
            std::fs::write(pci.join(device).join("class"), format!("{class}\n")).unwrap();
        }
        let count = graphics_devices(&pci);
        std::fs::remove_dir_all(&pci).unwrap();
        assert_eq!(count, 2);
        assert_eq!(graphics_devices(&pci), 0);
    }
}
