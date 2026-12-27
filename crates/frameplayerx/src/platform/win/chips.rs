//! The PC's graphics chips, and SteamVR started on one of them.
//!
//! SteamVR picks its chip as a headset connects, and what it shows has to be
//! drawn on the same one. It has no setting for it and asks Windows for the
//! fastest, but Windows lets the viewer overrule what a program asks for:
//! Settings, System, Display, Graphics. That is set here for SteamVR while
//! the app runs, so that other games stay on the chip they are used to.

use super::registry::{self, HKEY_CURRENT_USER};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_GPU_PREFERENCE,
    DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, DXGI_GPU_PREFERENCE_MINIMUM_POWER, IDXGIAdapter1,
    IDXGIFactory6,
};

/// Where Windows keeps its choices: a value for each program, named by its
/// path.
const CHOICES: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
/// SteamVR's programs that pick one.
const PROGRAMS: [&str; 2] = ["vrserver.exe", "vrcompositor.exe"];

/// A graphics chip SteamVR can run on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chip {
    /// Its maker's PCI number and its own, as `1002:150e`.
    pub id: String,
    pub name: String,
    /// What Windows calls it: `1` saves power, `2` is fast.
    preference: u32,
}

/// The chips to pick from, the one SteamVR would take first; none where
/// there is nothing to pick. Windows offers two, however many there are.
pub fn to_pick_from() -> Vec<Chip> {
    if super::system::is_running("vrserver.exe") || fp_xr::steamvr_programs().is_none() {
        return Vec::new();
    }
    let ways = [
        (DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, 2),
        (DXGI_GPU_PREFERENCE_MINIMUM_POWER, 1),
    ];
    let mut chips = Vec::new();
    for (way, preference) in ways {
        match first(way, preference) {
            Ok(chip) => chips.extend(chip),
            Err(e) => log::warn!("graphics chips: {e}"),
        }
    }
    chips.dedup_by(|a, b| a.id == b.id);
    let names: Vec<_> = chips.iter().map(|c| c.name.as_str()).collect();
    log::info!("graphics chips: {}", names.join(", "));
    if chips.len() < 2 { Vec::new() } else { chips }
}

/// The chip Windows puts first for programs that ask for `way`.
fn first(way: DXGI_GPU_PREFERENCE, preference: u32) -> windows::core::Result<Option<Chip>> {
    // SAFETY: plain calls on what the ones before gave.
    let chip = unsafe {
        let factory: IDXGIFactory6 = CreateDXGIFactory1()?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByGpuPreference(0, way)?;
        adapter.GetDesc1()?
    };
    // The processor standing in for one.
    if chip.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
        return Ok(None);
    }
    let name = String::from_utf16_lossy(&chip.Description);
    Ok(Some(Chip {
        id: format!("{:04x}:{:04x}", chip.VendorId, chip.DeviceId),
        name: name.trim_matches(['\0', ' ']).into(),
        preference,
    }))
}

/// Starts SteamVR on `chip`. `false` when it can't be started.
pub fn start_steamvr(chip: &Chip) -> bool {
    if let Some(folder) = fp_xr::steamvr_programs() {
        let programs = PROGRAMS.map(|p| folder.join(p).display().to_string());
        if let Err(e) = choose(CHOICES, &kept(), &programs, chip.preference) {
            log::warn!("{}: {e}", chip.name);
        }
    }
    log::info!("SteamVR is to run on {}", chip.name);
    fp_xr::start_steamvr()
}

/// Puts Windows' choices back as they were before the app's when dropped,
/// and when made, for a run that ended without doing it.
pub struct PutBack(());

impl PutBack {
    pub fn new() -> PutBack {
        put_back();
        PutBack(())
    }
}

impl Drop for PutBack {
    fn drop(&mut self) {
        put_back();
    }
}

fn put_back() {
    if let Err(e) = restore(CHOICES, &kept()) {
        log::warn!("graphics choices: {e}");
    }
}

/// What the choices were before, for the programs they were changed for.
fn kept() -> PathBuf {
    fp_core::dirs::data_dir().join("graphics-choices.json")
}

/// Has Windows give `programs` the chip that is `preference`.
fn choose(key: &str, kept: &PathBuf, programs: &[String], preference: u32) -> io::Result<()> {
    let now = programs.iter().map(|p| {
        let choice = registry::text(HKEY_CURRENT_USER, key, p);
        (p.clone(), choice)
    });
    let changed: BTreeMap<String, Option<String>> = now
        .filter(|(_, now)| {
            // SteamVR asks for the fast one itself.
            let now = now.as_deref().and_then(chosen).unwrap_or(2);
            now != preference
        })
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    // First, so that it is there however the app ends.
    std::fs::write(kept, serde_json::to_vec(&changed)?)?;
    for (program, before) in &changed {
        let choice = with_choice(before.as_deref().unwrap_or(""), preference);
        registry::set_text(HKEY_CURRENT_USER, key, program, Some(&choice))?;
    }
    Ok(())
}

fn restore(key: &str, kept: &PathBuf) -> io::Result<()> {
    let before = match std::fs::read(kept) {
        Ok(before) => before,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let before: BTreeMap<String, Option<String>> = serde_json::from_slice(&before)?;
    for (program, choice) in &before {
        registry::set_text(HKEY_CURRENT_USER, key, program, choice.as_deref())?;
    }
    std::fs::remove_file(kept)
}

const PREFERENCE: &str = "GpuPreference";

/// Which of the two is chosen in `choices`, as Windows writes them:
/// `GpuPreference=1;AutoHDREnable=1;`. Others are left to the program.
fn chosen(choices: &str) -> Option<u32> {
    let mut parts = choices.split(';').filter_map(|p| p.split_once('='));
    let (_, value) = parts.find(|(name, _)| *name == PREFERENCE)?;
    value.parse().ok().filter(|v| (1..=2).contains(v))
}

/// `choices` with `preference` in place of the chip chosen there.
fn with_choice(choices: &str, preference: u32) -> String {
    let others = choices.split(';').filter(|part| {
        let name = part.split('=').next().unwrap_or_default();
        !["", PREFERENCE, "SpecificAdapter"].contains(&name)
    });
    let others: String = others.map(|part| format!("{part};")).collect();
    format!("{others}{PREFERENCE}={preference};")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_chip_changes_in_a_programs_choices() {
        assert_eq!(with_choice("", 1), "GpuPreference=1;");
        assert_eq!(
            with_choice("AutoHDREnable=1;GpuPreference=2;", 1),
            "AutoHDREnable=1;GpuPreference=1;"
        );
        let card =
            "SpecificAdapter=4318&10464&0;GpuPreference=1073741824;SwapEffectUpgradeEnable=0;";
        assert_eq!(
            with_choice(card, 2),
            "SwapEffectUpgradeEnable=0;GpuPreference=2;"
        );
        assert_eq!(chosen(card), None);
        assert_eq!(chosen("GpuPreference=0;"), None, "left to Windows");
        assert_eq!(chosen("AutoHDREnable=1;GpuPreference=1;"), Some(1));
    }

    #[test]
    fn choices_are_put_back_as_they_were() {
        let id = std::process::id();
        let key = format!(r"Software\FramePlayerX test {id}");
        let kept = std::env::temp_dir().join(format!("fpx-choices-{id}.json"));
        let read = |p: &str| registry::text(HKEY_CURRENT_USER, &key, p);
        let write = |p, to| registry::set_text(HKEY_CURRENT_USER, &key, p, to).unwrap();
        let programs = [r"C:\a b\one.exe", r"C:\two.exe"].map(String::from);
        let [one, two] = &programs;
        write(two, Some("AutoHDREnable=1;GpuPreference=2;"));

        choose(&key, &kept, &programs, 2).unwrap();
        assert_eq!(read(one), None, "it is taken anyway");
        assert!(!kept.exists());

        choose(&key, &kept, &programs, 1).unwrap();
        assert_eq!(read(one).as_deref(), Some("GpuPreference=1;"));
        assert_eq!(
            read(two).as_deref(),
            Some("AutoHDREnable=1;GpuPreference=1;")
        );
        restore(&key, &kept).unwrap();
        assert_eq!(read(one), None);
        assert_eq!(
            read(two).as_deref(),
            Some("AutoHDREnable=1;GpuPreference=2;")
        );
        assert!(!kept.exists());
        restore(&key, &kept).unwrap();

        // The viewer chose the slow one for a program in Windows.
        write(one, Some("GpuPreference=1;"));
        choose(&key, &kept, &programs, 2).unwrap();
        assert_eq!(read(one).as_deref(), Some("GpuPreference=2;"));
        restore(&key, &kept).unwrap();
        assert_eq!(read(one).as_deref(), Some("GpuPreference=1;"));

        registry::delete_key(HKEY_CURRENT_USER, &key).unwrap();
    }
}
