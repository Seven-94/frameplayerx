//! OpenXR instance and system, and Vulkan creation through the runtime.

use crate::{Error, Result, XrContextExt};
use ash::vk::{self, Handle};
use fp_xr_loader::{self as loader, RuntimeManifest};
use openxr as xr;

/// Defines `/interaction_profiles/valve/frame_controller_valve`. Not in the
/// Khronos registry yet; SteamVR on the Steam Frame provides it.
pub const FRAME_CONTROLLER_EXTENSION: &[u8] = b"XR_VALVE_frame_controller_interaction\0";

pub struct XrContext {
    pub instance: xr::Instance,
    pub system: xr::SystemId,
    pub manifest: RuntimeManifest,
    pub runtime: String,
    pub system_name: String,
    /// Extensions we enabled.
    pub enabled: xr::ExtensionSet,
    pub blend_modes: Vec<xr::EnvironmentBlendMode>,
}

const CREATE_INSTANCE: &str = "xrCreateInstance";

/// Loads the runtime and creates an instance, and says which extensions it
/// has.
fn create_instance(
    app_name: &str,
    manifest: &RuntimeManifest,
) -> Result<(xr::Instance, xr::ExtensionSet)> {
    let loaded = loader::load_runtime(manifest).map_err(Error::Runtime)?;
    let entry = &loaded.entry;
    let avail = entry.enumerate_extensions().ctx("enumerate extensions")?;
    if !avail.khr_vulkan_enable2 {
        return Err(Error::Runtime(
            "the OpenXR runtime lacks XR_KHR_vulkan_enable2".into(),
        ));
    }
    let mut e = xr::ExtensionSet::default();
    e.khr_vulkan_enable2 = true;
    e.fb_display_refresh_rate = avail.fb_display_refresh_rate;
    e.ext_eye_gaze_interaction = avail.ext_eye_gaze_interaction;
    e.ext_hand_interaction = avail.ext_hand_interaction;
    e.ext_hand_tracking = avail.ext_hand_tracking;
    e.ext_hand_tracking_data_source =
        avail.ext_hand_tracking && avail.ext_hand_tracking_data_source;
    e.khr_composition_layer_cylinder = avail.khr_composition_layer_cylinder;
    e.khr_composition_layer_equirect2 = avail.khr_composition_layer_equirect2;
    e.khr_visibility_mask = avail.khr_visibility_mask;
    // The Steam Frame controller profile only exists with this enabled.
    if avail
        .other
        .iter()
        .any(|n| n.as_slice() == FRAME_CONTROLLER_EXTENSION)
    {
        e.other.push(FRAME_CONTROLLER_EXTENSION.to_vec());
    }
    let mut instance = None;
    let mut last = None;
    for api in [xr::Version::new(1, 1, 0), xr::Version::new(1, 0, 0)] {
        let app = xr::ApplicationInfo {
            application_name: app_name,
            application_version: 1,
            engine_name: "frameplayerx",
            engine_version: 1,
            api_version: api,
        };
        match entry.create_instance(&app, &e, &[], &()) {
            Ok(i) => {
                instance = Some(i);
                break;
            }
            Err(err) => last = Some(err),
        }
    }
    let Some(instance) = instance else {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: there is no instance, and `entry` isn't used again.
        unsafe {
            loaded.unload();
        }
        return Err(Error::Xr(
            CREATE_INSTANCE,
            last.unwrap_or(xr::sys::Result::ERROR_RUNTIME_FAILURE),
        ));
    };
    Ok((instance, e))
}

/// `name`, a program of SteamVR's, or `None` with another runtime.
fn steamvr_program(manifest: &RuntimeManifest, name: &str) -> Option<std::process::Command> {
    if !manifest.is_steamvr {
        return None;
    }
    let program = std::path::Path::new(&manifest.resolved_library_path)
        .parent()?
        .join(if cfg!(windows) {
            format!("win64/{name}.exe")
        } else {
            name.into()
        });
    Some(command(program))
}

/// Runs `program`, one of Steam's, unseen.
fn command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Without a console window of its own.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    // With Steam's variables SteamVR would file it under this app, and the
    // library path is the launcher's, for our own libraries.
    command
        .env_remove("SteamAppId")
        .env_remove("SteamGameId")
        .env_remove("SteamOverlayGameId")
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("LD_PRELOAD")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

/// Starts SteamVR on a PC. It starts by itself only for a headset on a
/// cable: one on Steam Link it finds once it runs. `false` when another
/// runtime is the active one, or it can't be started.
#[cfg(windows)]
pub fn start_steamvr() -> bool {
    let manifest = loader::find_active_runtime(&loader::SearchEnv::from_process());
    let program = manifest.ok().and_then(|m| steamvr_program(&m, "vrstartup"));
    match program.map(|mut p| p.spawn()) {
        Some(Ok(_)) => {
            log::info!("starting SteamVR");
            true
        }
        Some(Err(e)) => {
            log::warn!("can't start SteamVR: {e}");
            false
        }
        None => false,
    }
}

/// Starts SteamVR on a PC, through Steam: on Linux it needs what Steam runs
/// its programs in, and the launch options it was given there. `false` when
/// another runtime is the active one, or there is no Steam.
#[cfg(all(target_arch = "x86_64", not(windows)))]
pub fn start_steamvr() -> bool {
    const STEAMVR: &str = "steam://rungameid/250820";
    // The desktop's way as well, for a Steam that isn't a command, as
    // Flatpak's.
    steamvr_is_current()
        && ["steam", "xdg-open"]
            .iter()
            .any(|program| start(command(program).arg(STEAMVR)))
}

/// Starts SteamVR on a PC itself, with `vars` in its environment, which Steam
/// has no way to pass on. `false` as with [`start_steamvr`].
#[cfg(all(target_arch = "x86_64", not(windows)))]
pub fn start_steamvr_with(vars: &[(&str, std::ffi::OsString)]) -> bool {
    let manifest = loader::find_active_runtime(&loader::SearchEnv::from_process());
    let library = manifest.ok().filter(|m| m.is_steamvr);
    let program = library.and_then(|m| {
        // Beside the folder with the rest of its programs.
        let programs = std::path::Path::new(&m.resolved_library_path).parent()?;
        Some(programs.parent()?.join("vrstartup.sh"))
    });
    program.is_some_and(|p| start(command(p).envs(vars.iter().map(|(k, v)| (k, v)))))
}

/// Starts Steam on a PC, without its window if it is signed in.
#[cfg(all(target_arch = "x86_64", not(windows)))]
pub fn start_steam() -> bool {
    start(command("steam").arg("-silent"))
}

/// Whether SteamVR is the runtime in use.
#[cfg(all(target_arch = "x86_64", not(windows)))]
pub fn steamvr_is_current() -> bool {
    loader::find_active_runtime(&loader::SearchEnv::from_process()).is_ok_and(|m| m.is_steamvr)
}

/// Where SteamVR's programs are, or `None` when another runtime is in use.
#[cfg(windows)]
pub fn steamvr_programs() -> Option<std::path::PathBuf> {
    let manifest = loader::find_active_runtime(&loader::SearchEnv::from_process()).ok()?;
    let vrstartup = steamvr_program(&manifest, "vrstartup")?;
    // As Windows itself writes it, without a `/`.
    let folder = std::path::Path::new(vrstartup.get_program()).parent()?;
    std::path::absolute(folder).ok()
}

/// Starts one of Steam's programs, which stays when this app is stopped.
#[cfg(all(target_arch = "x86_64", not(windows)))]
fn start(program: &mut std::process::Command) -> bool {
    use std::os::unix::process::CommandExt;
    let name = program.get_program().display().to_string();
    match program.process_group(0).spawn() {
        Ok(mut started) => {
            log::info!("started {name}");
            std::thread::spawn(move || started.wait());
            true
        }
        Err(e) => {
            log::warn!("can't start {name}: {e}");
            false
        }
    }
}

impl XrContext {
    /// Loads the active runtime and creates an instance with the extensions
    /// FramePlayerX uses when they are available. While the runtime has no
    /// headset, or SteamVR refuses for want of one, `wait` is called and says
    /// whether to try again. SteamVR isn't tried before `may_ask` says so.
    pub fn new(
        app_name: &str,
        may_ask: impl Fn() -> bool,
        mut wait: impl FnMut() -> bool,
    ) -> Result<XrContext> {
        let manifest = loader::find_active_runtime(&loader::SearchEnv::from_process())
            .map_err(Error::Runtime)?;
        let (instance, e) = loop {
            if manifest.is_steamvr && !may_ask() {
                if wait() {
                    continue;
                }
                return Err(Error::Runtime("SteamVR has no headset".into()));
            }
            match create_instance(app_name, &manifest) {
                Err(Error::Xr(CREATE_INSTANCE, _)) if wait() => {}
                created => break created?,
            }
        };
        let props = instance.properties().ctx("xrGetInstanceProperties")?;
        let system = loop {
            match instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY) {
                Err(xr::sys::Result::ERROR_FORM_FACTOR_UNAVAILABLE) if wait() => {}
                found => break found.ctx("xrGetSystem (is the headset on?)")?,
            }
        };
        let sp = instance
            .system_properties(system)
            .ctx("xrGetSystemProperties")?;
        let blend_modes = instance
            .enumerate_environment_blend_modes(system, xr::ViewConfigurationType::PRIMARY_STEREO)
            .ctx("xrEnumerateEnvironmentBlendModes")?;
        log::info!(
            "OpenXR: {} {} on {}",
            props.runtime_name,
            props.runtime_version,
            sp.system_name
        );
        Ok(XrContext {
            instance,
            system,
            manifest,
            runtime: format!("{} {}", props.runtime_name, props.runtime_version),
            system_name: sp.system_name,
            enabled: e,
            blend_modes,
        })
    }

    /// Closes SteamVR's dashboard, without waiting for it. Does nothing on
    /// other runtimes.
    pub fn hide_steamvr_dashboard(&self) {
        if let Some(mut c) = self.vrcmd(&["--hidedashboard"]) {
            std::thread::spawn(move || c.wait());
        }
    }

    /// Opens SteamVR's dashboard and waits for that. Does nothing on other
    /// runtimes.
    pub fn show_steamvr_dashboard(&self) {
        if let Some(mut c) = self.vrcmd(&["--showdashboard"]) {
            let _ = c.wait();
        }
    }

    /// Sets SteamVR's refresh rate for this Steam app, without waiting for
    /// it. Does nothing outside SteamVR or Steam.
    pub fn set_steamvr_refresh_rate(&self, hz: u32) {
        let Ok(app) = std::env::var("SteamAppId") else {
            return;
        };
        let key = format!("steam.app.{app}.preferredRefreshRate");
        if let Some(mut c) = self.vrcmd(&["--set-settings-float", &key, &hz.to_string()]) {
            std::thread::spawn(move || c.wait());
        }
    }

    /// Starts SteamVR's `vrcmd` tool, beside the runtime library, with `args`.
    fn vrcmd(&self, args: &[&str]) -> Option<std::process::Child> {
        match steamvr_program(&self.manifest, "vrcmd")?.args(args).spawn() {
            Ok(c) => {
                log::info!("vrcmd {}", args.join(" "));
                Some(c)
            }
            Err(e) => {
                log::warn!("vrcmd: {e}");
                None
            }
        }
    }

    /// The runtime's recommended and largest eye picture sizes.
    pub fn eye_sizes(&self) -> Result<((u32, u32), (u32, u32))> {
        let views = self
            .instance
            .enumerate_view_configuration_views(
                self.system,
                xr::ViewConfigurationType::PRIMARY_STEREO,
            )
            .ctx("xrEnumerateViewConfigurationViews")?;
        let v = views
            .first()
            .ok_or_else(|| Error::Runtime("no views".into()))?;
        Ok((
            (
                v.recommended_image_rect_width,
                v.recommended_image_rect_height,
            ),
            (v.max_image_rect_width, v.max_image_rect_height),
        ))
    }

    /// A [`fp_render::Creator`] that lets the runtime create Vulkan objects.
    pub fn creator(&self) -> XrCreator<'_> {
        XrCreator { ctx: self }
    }
}

pub struct XrCreator<'a> {
    ctx: &'a XrContext,
}

impl fp_render::Creator for XrCreator<'_> {
    fn create_instance(
        &self,
        entry: &ash::Entry,
        info: &vk::InstanceCreateInfo,
    ) -> fp_render::Result<vk::Instance> {
        let x = self.ctx;
        x.instance
            .graphics_requirements::<xr::Vulkan>(x.system)
            .map_err(|e| {
                fp_render::Error::Unsupported(format!("XR graphics requirements: {e:?}"))
            })?;
        // SAFETY: the function pointer comes from the loaded Vulkan library;
        // the create info is valid for the duration of the call.
        let raw = unsafe {
            x.instance.create_vulkan_instance(
                x.system,
                std::mem::transmute::<
                    vk::PFN_vkGetInstanceProcAddr,
                    xr::sys::platform::VkGetInstanceProcAddr,
                >(entry.static_fn().get_instance_proc_addr),
                info as *const _ as *const _,
            )
        }
        .map_err(|e| fp_render::Error::Unsupported(format!("xrCreateVulkanInstanceKHR: {e:?}")))?
        .map_err(|r| fp_render::Error::Vk {
            context: "vkCreateInstance (via OpenXR)",
            result: vk::Result::from_raw(r),
        })?;
        Ok(vk::Instance::from_raw(raw as u64))
    }

    fn physical_device(&self, instance: &ash::Instance) -> fp_render::Result<vk::PhysicalDevice> {
        let x = self.ctx;
        // SAFETY: the instance was created through this runtime.
        let raw = unsafe {
            x.instance
                .vulkan_graphics_device(x.system, instance.handle().as_raw() as _)
        }
        .map_err(|e| {
            fp_render::Error::Unsupported(format!("xrGetVulkanGraphicsDevice2KHR: {e:?}"))
        })?;
        Ok(vk::PhysicalDevice::from_raw(raw as u64))
    }

    fn create_device(
        &self,
        instance: &ash::Instance,
        pdev: vk::PhysicalDevice,
        info: &vk::DeviceCreateInfo,
    ) -> fp_render::Result<vk::Device> {
        let x = self.ctx;
        // SAFETY: the static loader entry point and valid create info; see
        // create_instance.
        let entry =
            unsafe { ash::Entry::load() }.map_err(|e| fp_render::Error::Load(e.to_string()))?;
        let _ = instance;
        // SAFETY: as for create_vulkan_instance; pdev came from this
        // runtime's instance.
        let raw = unsafe {
            x.instance.create_vulkan_device(
                x.system,
                std::mem::transmute::<
                    vk::PFN_vkGetInstanceProcAddr,
                    xr::sys::platform::VkGetInstanceProcAddr,
                >(entry.static_fn().get_instance_proc_addr),
                pdev.as_raw() as _,
                info as *const _ as *const _,
            )
        }
        .map_err(|e| fp_render::Error::Unsupported(format!("xrCreateVulkanDeviceKHR: {e:?}")))?
        .map_err(|r| fp_render::Error::Vk {
            context: "vkCreateDevice (via OpenXR)",
            result: vk::Result::from_raw(r),
        })?;
        Ok(vk::Device::from_raw(raw as u64))
    }
}
