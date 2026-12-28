//! A minimal OpenXR loader: find the active runtime manifest, load the runtime
//! library it names, and negotiate with it directly.
//!
//! This is what the Khronos loader does for the single-runtime, no-API-layer
//! case. Doing it here means no C++ loader to cross-compile or ship, and lets
//! the probe report exactly which manifest and library were used.
//!
//! Search order follows the OpenXR loader specification on Linux:
//! `$XR_RUNTIME_JSON`, then `$XDG_CONFIG_HOME` (default `~/.config`), then each
//! entry of `$XDG_CONFIG_DIRS` (default `/etc/xdg`), then `/etc`; in each,
//! `openxr/1/active_runtime.<arch>.json` before `openxr/1/active_runtime.json`.
//! Without any of them, as before SteamVR has made itself the active one, it is
//! the SteamVR installed.
//! On Windows it is `$XR_RUNTIME_JSON`, then the registry's `ActiveRuntime`.

use openxr::sys;
use serde::Serialize;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct RuntimeManifest {
    pub manifest_path: String,
    pub canonical_manifest_path: String,
    pub name: Option<String>,
    pub library_path: String,
    pub resolved_library_path: String,
    pub is_steamvr: bool,
    pub file_format_version: Option<String>,
}

/// Environment the search depends on, injectable for tests.
pub struct SearchEnv {
    pub xr_runtime_json: Option<String>,
    pub xdg_config_home: Option<String>,
    pub home: Option<String>,
    pub xdg_config_dirs: Option<String>,
    /// The manifest the Windows registry names.
    pub registry: Option<String>,
    /// `openvrpaths.vrpath`, in which SteamVR on Linux says where it is.
    pub openvr_paths: Option<String>,
    pub arch: &'static str,
}

impl SearchEnv {
    pub fn from_process() -> Self {
        let get = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let (xdg_config_home, home) = (get("XDG_CONFIG_HOME"), get("HOME"));
        let config = config_home(xdg_config_home.as_ref(), home.as_ref());
        SearchEnv {
            xr_runtime_json: get("XR_RUNTIME_JSON"),
            xdg_config_home,
            home,
            xdg_config_dirs: get("XDG_CONFIG_DIRS"),
            registry: registry_runtime(),
            openvr_paths: config
                .and_then(|c| std::fs::read_to_string(c.join("openvr/openvrpaths.vrpath")).ok()),
            arch: std::env::consts::ARCH,
        }
    }
}

fn config_home(xdg_config_home: Option<&String>, home: Option<&String>) -> Option<PathBuf> {
    match (xdg_config_home, home) {
        (Some(c), _) => Some(c.into()),
        (None, Some(h)) => Some(Path::new(h).join(".config")),
        _ => None,
    }
}

/// The manifests of the SteamVR installed on Linux: where it says it is, then
/// where Steam puts it.
fn steamvr_manifests(env: &SearchEnv) -> Vec<PathBuf> {
    let json = env.openvr_paths.as_deref();
    let paths: serde_json::Value = json
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or_default();
    let said = paths["runtime"].as_array().into_iter().flatten();
    let mut folders: Vec<PathBuf> = said.filter_map(|p| p.as_str().map(PathBuf::from)).collect();
    if let Some(home) = &env.home {
        for steam in [".local/share/Steam", ".steam/steam"] {
            folders.push(Path::new(home).join(steam).join("steamapps/common/SteamVR"));
        }
    }
    folders
        .into_iter()
        .map(|f| f.join("steamxr_linux64.json"))
        .collect()
}

#[cfg(not(windows))]
fn registry_runtime() -> Option<String> {
    None
}

/// `HKLM\SOFTWARE\Khronos\OpenXR\1`, `ActiveRuntime`.
#[cfg(windows)]
fn registry_runtime() -> Option<String> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows_sys::w;

    let mut text = [0u16; 1024];
    let mut bytes = size_of_val(&text) as u32;
    // SAFETY: NUL-terminated names and a buffer with its length.
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Khronos\\OpenXR\\1"),
            w!("ActiveRuntime"),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            text.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    let len = text.iter().position(|&c| c == 0)?;
    (read == ERROR_SUCCESS && len > 0).then(|| String::from_utf16_lossy(&text[..len]))
}

/// Every candidate manifest path, in loader search order.
pub fn candidate_paths(env: &SearchEnv) -> Vec<PathBuf> {
    if let Some(p) = &env.xr_runtime_json {
        return vec![PathBuf::from(p)];
    }
    if cfg!(windows) {
        return env.registry.iter().map(PathBuf::from).collect();
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    dirs.extend(config_home(env.xdg_config_home.as_ref(), env.home.as_ref()));
    let config_dirs = env
        .xdg_config_dirs
        .clone()
        .unwrap_or_else(|| "/etc/xdg".into());
    dirs.extend(
        config_dirs
            .split(':')
            .filter(|d| !d.is_empty())
            .map(PathBuf::from),
    );
    dirs.push("/etc".into());

    let arch_name = format!("active_runtime.{}.json", env.arch);
    let mut out = Vec::new();
    for d in dirs {
        out.push(d.join("openxr/1").join(&arch_name));
        out.push(d.join("openxr/1/active_runtime.json"));
    }
    out.extend(steamvr_manifests(env));
    out
}

/// Parses a runtime manifest. `manifest_path` anchors a relative library path
/// at the manifest's real (symlink-resolved) directory, as the loader does.
pub fn parse_manifest(manifest_path: &Path, json: &str) -> Result<RuntimeManifest, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
    let rt = v.get("runtime").ok_or("no \"runtime\" object")?;
    let library_path = rt
        .get("library_path")
        .and_then(|l| l.as_str())
        .filter(|l| !l.is_empty())
        .ok_or("no runtime.library_path")?
        .to_string();
    let canonical = real_path(manifest_path).unwrap_or_else(|_| manifest_path.to_path_buf());
    let lib = Path::new(&library_path);
    let resolved = if lib.is_absolute() {
        lib.to_path_buf()
    } else if library_path.contains('/') || cfg!(windows) && library_path.contains('\\') {
        canonical.parent().unwrap_or(Path::new("/")).join(lib)
    } else {
        // A bare file name goes through the dynamic linker search path.
        lib.to_path_buf()
    };
    // A bare name is for the system to find.
    let resolved = match resolved.parent() {
        Some(p) if !p.as_os_str().is_empty() => real_path(&resolved).unwrap_or(resolved),
        _ => resolved,
    };
    Ok(RuntimeManifest {
        manifest_path: manifest_path.display().to_string(),
        canonical_manifest_path: canonical.display().to_string(),
        name: rt.get("name").and_then(|n| n.as_str()).map(str::to_string),
        library_path,
        resolved_library_path: resolved.display().to_string(),
        is_steamvr: rt
            .get("VALVE_runtime_is_steamvr")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        file_format_version: v
            .get("file_format_version")
            .and_then(|f| f.as_str())
            .map(str::to_string),
    })
}

/// `path` with its links followed. Windows would write it as `\\?\C:\...`,
/// which not every runtime takes for its own folder, and has no links here.
fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    if cfg!(windows) {
        std::path::absolute(path)
    } else {
        std::fs::canonicalize(path)
    }
}

/// Finds and parses the active runtime manifest.
pub fn find_active_runtime(env: &SearchEnv) -> Result<RuntimeManifest, String> {
    let candidates = candidate_paths(env);
    for path in &candidates {
        if let Ok(text) = std::fs::read_to_string(path) {
            return parse_manifest(path, &text).map_err(|e| format!("{}: {e}", path.display()));
        }
    }
    Err(format!(
        "no active OpenXR runtime manifest; searched: {}",
        candidates
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

type NegotiateFn = unsafe extern "system" fn(
    *const sys::NegotiateLoaderInfo,
    *mut sys::NegotiateRuntimeRequest,
) -> sys::Result;

pub struct LoadedRuntime {
    pub entry: openxr::Entry,
    pub runtime_interface_version: u32,
    pub runtime_api_version: String,
    library: ManuallyDrop<libloading::Library>,
}

impl LoadedRuntime {
    /// Unloads a runtime that made no instance, as the OpenXR loader does:
    /// SteamVR looks for a headset once each time it is loaded.
    ///
    /// # Safety
    /// Nothing made from `entry` may be left.
    pub unsafe fn unload(self) {
        let LoadedRuntime { entry, library, .. } = self;
        drop(entry);
        drop(ManuallyDrop::into_inner(library));
    }
}

#[cfg(not(windows))]
fn open_library(path: &str) -> Result<libloading::Library, libloading::Error> {
    // SAFETY: the active runtime's own library; its initialisers are meant
    // to run in any OpenXR app.
    unsafe { libloading::Library::new(path) }
}

/// Finds the libraries the runtime needs beside it, as the OpenXR loader
/// does.
#[cfg(windows)]
fn open_library(path: &str) -> Result<libloading::Library, libloading::Error> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
    };
    let flags = LOAD_LIBRARY_SEARCH_DEFAULT_DIRS | LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR;
    // SAFETY: as above.
    unsafe { Library::load_with_flags(path, flags) }.map(Into::into)
}

/// Loads the runtime library and performs loader/runtime negotiation.
///
/// The library stays loaded for the life of the process, unless
/// [`LoadedRuntime::unload`]ed: runtimes start threads and register atexit
/// handlers that must not outlive their code.
pub fn load_runtime(manifest: &RuntimeManifest) -> Result<LoadedRuntime, String> {
    let lib = open_library(&manifest.resolved_library_path)
        .map(ManuallyDrop::new)
        .map_err(|e| format!("loading {}: {e}", manifest.resolved_library_path))?;
    // SAFETY: the OpenXR loader interface fixes this symbol's signature.
    let negotiate: NegotiateFn = unsafe {
        *lib.get::<NegotiateFn>(b"xrNegotiateLoaderRuntimeInterface\0")
            .map_err(|e| format!("runtime has no xrNegotiateLoaderRuntimeInterface: {e}"))?
    };
    let info = sys::NegotiateLoaderInfo {
        struct_type: sys::LoaderInterfaceStructs::LOADER_INFO,
        struct_version: sys::LOADER_INFO_STRUCT_VERSION as u32,
        struct_size: size_of::<sys::NegotiateLoaderInfo>(),
        min_interface_version: 1,
        max_interface_version: sys::CURRENT_LOADER_RUNTIME_VERSION as u32,
        min_api_version: sys::Version::new(1, 0, 0),
        max_api_version: sys::Version::new(1, 0x3ff, 0xfff),
    };
    let mut req = sys::NegotiateRuntimeRequest {
        struct_type: sys::LoaderInterfaceStructs::RUNTIME_REQUEST,
        struct_version: sys::RUNTIME_INFO_STRUCT_VERSION as u32,
        struct_size: size_of::<sys::NegotiateRuntimeRequest>(),
        runtime_interface_version: 0,
        runtime_api_version: sys::Version::new(0, 0, 0),
        get_instance_proc_addr: None,
    };
    // SAFETY: both structs are initialised with their type, version and size.
    let r = unsafe { negotiate(&info, &mut req) };
    if r != sys::Result::SUCCESS {
        return Err(format!("xrNegotiateLoaderRuntimeInterface failed: {r:?}"));
    }
    let gipa = req
        .get_instance_proc_addr
        .ok_or("runtime returned no xrGetInstanceProcAddr")?;
    // SAFETY: gipa comes from the runtime, which stays loaded for as long as
    // the entry.
    let entry = unsafe { openxr::Entry::from_get_instance_proc_addr(gipa, &()) }
        .map_err(|e| format!("resolving core entry points: {e}"))?;
    let v = req.runtime_api_version;
    Ok(LoadedRuntime {
        entry,
        runtime_interface_version: req.runtime_interface_version,
        runtime_api_version: format!("{}.{}.{}", v.major(), v.minor(), v.patch()),
        library: lib,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> SearchEnv {
        SearchEnv {
            xr_runtime_json: None,
            xdg_config_home: None,
            home: Some("/home/deck".into()),
            xdg_config_dirs: None,
            registry: None,
            openvr_paths: None,
            arch: "aarch64",
        }
    }

    #[test]
    fn explicit_env_var_wins() {
        let e = SearchEnv {
            xr_runtime_json: Some("/x/rt.json".into()),
            ..env()
        };
        assert_eq!(candidate_paths(&e), vec![PathBuf::from("/x/rt.json")]);
    }

    #[cfg(windows)]
    #[test]
    fn windows_runtimes_come_from_the_registry() {
        let e = SearchEnv {
            registry: Some(r"C:\SteamVR\steamxr_win64.json".into()),
            ..env()
        };
        let path = PathBuf::from(r"C:\SteamVR\steamxr_win64.json");
        assert_eq!(candidate_paths(&e), std::slice::from_ref(&path));
        // As SteamVR writes it.
        let json = r#"{"file_format_version" : "1.0.0", "runtime" : {
            "library_path" : "bin\\vrclient_x64.dll", "name": "SteamVR",
            "VALVE_runtime_is_steamvr" : true}}"#;
        let m = parse_manifest(&path, json).unwrap();
        assert!(m.is_steamvr);
        assert_eq!(m.resolved_library_path, r"C:\SteamVR\bin\vrclient_x64.dll");
    }

    #[cfg(not(windows))]
    #[test]
    fn default_search_order() {
        let got: Vec<String> = candidate_paths(&env())
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        assert_eq!(
            got,
            [
                "/home/deck/.config/openxr/1/active_runtime.aarch64.json",
                "/home/deck/.config/openxr/1/active_runtime.json",
                "/etc/xdg/openxr/1/active_runtime.aarch64.json",
                "/etc/xdg/openxr/1/active_runtime.json",
                "/etc/openxr/1/active_runtime.aarch64.json",
                "/etc/openxr/1/active_runtime.json",
                "/home/deck/.local/share/Steam/steamapps/common/SteamVR/steamxr_linux64.json",
                "/home/deck/.steam/steam/steamapps/common/SteamVR/steamxr_linux64.json",
            ]
        );
    }

    #[test]
    fn steamvr_says_where_it_is() {
        let e = SearchEnv {
            // As SteamVR writes it, cut short.
            openvr_paths: Some(
                r#"{"config":["/home/me/.local/share/Steam/config"],"external_drivers":null,
                "runtime":["/games/steamapps/common/SteamVR"],"version":1}"#
                    .into(),
            ),
            home: None,
            ..env()
        };
        let expected = PathBuf::from("/games/steamapps/common/SteamVR/steamxr_linux64.json");
        assert_eq!(steamvr_manifests(&e), [expected]);
        let broken = SearchEnv {
            openvr_paths: Some("nope".into()),
            home: None,
            ..env()
        };
        assert!(steamvr_manifests(&broken).is_empty());
    }

    #[cfg(not(windows))]
    #[test]
    fn xdg_dirs_respected() {
        let e = SearchEnv {
            xdg_config_home: Some("/cfg".into()),
            xdg_config_dirs: Some("/a::/b".into()),
            ..env()
        };
        let got: Vec<String> = candidate_paths(&e)
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        assert_eq!(got[0], "/cfg/openxr/1/active_runtime.aarch64.json");
        assert_eq!(got[2], "/a/openxr/1/active_runtime.aarch64.json");
        assert_eq!(got[4], "/b/openxr/1/active_runtime.aarch64.json");
        assert_eq!(got.len(), 10, "and Steam's two folders");
    }

    #[cfg(unix)]
    #[test]
    fn parses_steamvr_manifest_with_relative_library() {
        let dir = std::env::temp_dir().join(format!("fp-xr-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("bin/linuxarm64")).unwrap();
        std::fs::write(dir.join("bin/linuxarm64/vrclient.so"), b"").unwrap();
        let manifest = dir.join("steamxr_linux64.json");
        let json = r#"{"file_format_version":"1.0.0","runtime":{"VALVE_runtime_is_steamvr":true,
            "library_path":"bin/linuxarm64/vrclient.so","name":"SteamVR/OpenXR"}}"#;
        std::fs::write(&manifest, json).unwrap();
        let link = dir.join("active_runtime.json");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&manifest, &link).unwrap();

        let m = parse_manifest(&link, json).unwrap();
        assert!(m.is_steamvr);
        assert_eq!(m.name.as_deref(), Some("SteamVR/OpenXR"));
        let real = std::fs::canonicalize(dir.join("bin/linuxarm64/vrclient.so")).unwrap();
        assert_eq!(m.resolved_library_path, real.display().to_string());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_bad_manifests() {
        let p = Path::new("/nonexistent/m.json");
        assert!(parse_manifest(p, "nope").is_err());
        assert!(parse_manifest(p, r#"{"runtime":{}}"#).is_err());
        assert!(parse_manifest(p, r#"{"runtime":{"library_path":""}}"#).is_err());
        let bare =
            parse_manifest(p, r#"{"runtime":{"library_path":"libopenxr_monado.so"}}"#).unwrap();
        assert_eq!(bare.resolved_library_path, "libopenxr_monado.so");
        assert!(!bare.is_steamvr);
    }
}
