//! Vulkan instance and device.

use crate::{Error, Result, VkContext};
use ash::vk;
use fp_core::sync::lock;
use gpu_allocator::vulkan::{Allocator, AllocatorCreateDesc};
use std::ffi::CString;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex};

/// FramePlayerX needs Vulkan 1.3 (dynamic rendering, synchronization2).
pub const API_VERSION: u32 = vk::API_VERSION_1_3;

/// Creates the instance and device. OpenXR runtimes need to do this
/// themselves (XR_KHR_vulkan_enable2), so creation is pluggable.
pub trait Creator {
    fn create_instance(
        &self,
        entry: &ash::Entry,
        info: &vk::InstanceCreateInfo,
    ) -> Result<vk::Instance>;
    fn physical_device(&self, instance: &ash::Instance) -> Result<vk::PhysicalDevice>;
    fn create_device(
        &self,
        instance: &ash::Instance,
        pdev: vk::PhysicalDevice,
        info: &vk::DeviceCreateInfo,
    ) -> Result<vk::Device>;
}

/// Plain Vulkan: first device that supports Vulkan 1.3 with a graphics queue.
pub struct DirectCreator;

impl Creator for DirectCreator {
    fn create_instance(
        &self,
        entry: &ash::Entry,
        info: &vk::InstanceCreateInfo,
    ) -> Result<vk::Instance> {
        // SAFETY: valid create info.
        unsafe { entry.create_instance(info, None) }
            .map(|i| i.handle())
            .ctx("vkCreateInstance")
    }
    fn physical_device(&self, instance: &ash::Instance) -> Result<vk::PhysicalDevice> {
        // SAFETY: valid instance.
        let devices = unsafe { instance.enumerate_physical_devices() }.ctx("enumerate devices")?;
        devices
            .into_iter()
            .find(|&d| {
                // SAFETY: valid physical device.
                let p = unsafe { instance.get_physical_device_properties(d) };
                p.api_version >= API_VERSION && graphics_queue(instance, d).is_some()
            })
            .ok_or_else(|| Error::Unsupported("no Vulkan 1.3 device with a graphics queue".into()))
    }
    fn create_device(
        &self,
        instance: &ash::Instance,
        pdev: vk::PhysicalDevice,
        info: &vk::DeviceCreateInfo,
    ) -> Result<vk::Device> {
        // SAFETY: valid create info for this physical device.
        unsafe { instance.create_device(pdev, info, None) }
            .map(|d| d.handle())
            .ctx("vkCreateDevice")
    }
}

pub(crate) fn graphics_queue(instance: &ash::Instance, pdev: vk::PhysicalDevice) -> Option<u32> {
    // SAFETY: valid physical device.
    unsafe { instance.get_physical_device_queue_family_properties(pdev) }
        .iter()
        .position(|f| f.queue_flags.contains(vk::QueueFlags::GRAPHICS))
        .map(|i| i as u32)
}

/// Destroys the device, then the instance, once nothing uses them.
struct Owner {
    device: ash::Device,
    instance: ash::Instance,
    /// Keeps Vulkan's library loaded until then.
    _entry: ash::Entry,
}

impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: all resources were destroyed by their owners, which this
        // outlives, and the device goes before the instance.
        unsafe {
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

pub struct Gpu {
    pub entry: ash::Entry,
    pub instance: ash::Instance,
    pub pdev: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub queue_family: u32,
    pub allocator: ManuallyDrop<Mutex<Allocator>>,
    pub device_name: String,
    pub driver: String,
    /// Turnip with what [`crate::q10c`] needs enabled: descriptor buffers,
    /// buffer device addresses, DRM format modifiers and 16-bit storage
    /// images.
    pub(crate) q10c_features: bool,
    /// Compute shaders can write 16-bit storage images (R16, RG16), as the
    /// Dolby Vision pass for software-decoded frames does.
    pub(crate) storage_formats: bool,
    /// Imports DMA-BUFs ([`crate::shared`]): the video decoder's buffers
    /// are read in place. With [`Gpu::q10c_features`] only.
    pub(crate) memory_fd: Option<ash::khr::external_memory_fd::Device>,
    /// Imports Direct3D 11 textures of the video decoder's pictures
    /// ([`crate::shared`]), to read them in place on Windows.
    #[cfg(windows)]
    pub(crate) memory_win32: Option<ash::khr::external_memory_win32::Device>,
    /// What Windows knows this GPU by.
    #[cfg(windows)]
    pub luid: Option<[u8; 8]>,
    /// The device as the video decoder uses it, to decode into images the
    /// renderer reads in place.
    #[cfg(target_arch = "x86_64")]
    pub decoder: Option<Arc<fp_media::RendererDevice>>,
    /// The queue family owning memory the video decoder writes: foreign
    /// when the driver has `VK_EXT_queue_family_foreign`, else external.
    pub(crate) decoder_family: u32,
    /// Fragment shading rate attachments, for foveated eye passes
    /// ([`crate::foveation`]).
    pub(crate) shading_rates: Option<ShadingRateCaps>,
    /// Last, as the rest is of this device.
    _owner: Arc<Owner>,
}

/// What [`crate::foveation`] needs to know of the GPU's shading rates.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShadingRateCaps {
    /// The pixels one texel of a shading rate attachment covers.
    pub texel: vk::Extent2D,
}

/// Whether `pdev` takes a fragment shading rate attachment, and how.
fn shading_rate_caps(
    instance: &ash::Instance,
    pdev: vk::PhysicalDevice,
) -> Option<ShadingRateCaps> {
    if !has_extension(instance, pdev, ash::khr::fragment_shading_rate::NAME) {
        return None;
    }
    let mut features = vk::PhysicalDeviceFragmentShadingRateFeaturesKHR::default();
    let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut features);
    let mut props = vk::PhysicalDeviceFragmentShadingRatePropertiesKHR::default();
    let mut p2 = vk::PhysicalDeviceProperties2::default().push_next(&mut props);
    // SAFETY: valid physical device; the chains hold initialised structs.
    unsafe {
        instance.get_physical_device_features2(pdev, &mut f2);
        instance.get_physical_device_properties2(pdev, &mut p2);
    }
    (features.attachment_fragment_shading_rate == vk::TRUE).then_some(ShadingRateCaps {
        texel: props.min_fragment_shading_rate_attachment_texel_size,
    })
}

/// Device extensions [`crate::q10c`] needs.
const Q10C_EXTENSIONS: [&std::ffi::CStr; 2] = [
    ash::ext::image_drm_format_modifier::NAME,
    ash::ext::descriptor_buffer::NAME,
];

/// Device extensions importing the decoder's DMA-BUFs needs, besides
/// [`Q10C_EXTENSIONS`].
const SHARED_EXTENSIONS: [&std::ffi::CStr; 2] = [
    ash::khr::external_memory_fd::NAME,
    ash::ext::external_memory_dma_buf::NAME,
];

/// Whether `pdev` has device extension `name`.
fn has_extension(
    instance: &ash::Instance,
    pdev: vk::PhysicalDevice,
    name: &std::ffi::CStr,
) -> bool {
    // SAFETY: valid physical device.
    unsafe { instance.enumerate_device_extension_properties(pdev) }
        .unwrap_or_default()
        .iter()
        .any(|e| e.extension_name_as_c_str() == Ok(name))
}

/// What the video decoder needs of a device to share it.
#[cfg(target_arch = "x86_64")]
struct Decoding {
    extensions: Vec<&'static std::ffi::CStr>,
    /// Queue families the renderer doesn't use: one that computes and one
    /// that decodes.
    compute: u32,
    decode: u32,
}

/// Says that images may stay in the general layout, video's too
/// (`VK_KHR_unified_image_layouts`, newer than the bindings).
#[cfg(target_arch = "x86_64")]
#[repr(C)]
struct UnifiedImageLayouts {
    s_type: vk::StructureType,
    p_next: *mut std::ffi::c_void,
    unified_image_layouts: vk::Bool32,
    unified_image_layouts_video: vk::Bool32,
}

#[cfg(target_arch = "x86_64")]
impl UnifiedImageLayouts {
    const NAME: &std::ffi::CStr = c"VK_KHR_unified_image_layouts";

    fn new(on: bool) -> UnifiedImageLayouts {
        UnifiedImageLayouts {
            s_type: vk::StructureType::from_raw(1_000_527_000),
            p_next: std::ptr::null_mut(),
            unified_image_layouts: on as vk::Bool32,
            unified_image_layouts_video: on as vk::Bool32,
        }
    }
}

// SAFETY: laid out as `VkPhysicalDeviceUnifiedImageLayoutsFeaturesKHR`, which
// extends both.
#[cfg(target_arch = "x86_64")]
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for UnifiedImageLayouts {}
// SAFETY: as above.
#[cfg(target_arch = "x86_64")]
unsafe impl vk::ExtendsDeviceCreateInfo for UnifiedImageLayouts {}

/// The PCI vendors whose GPUs decode with Vulkan: only NVIDIA's have been
/// tried on Windows, where Direct3D decodes on the others.
#[cfg(target_arch = "x86_64")]
const DECODE_WITH_VULKAN: &[u32] = {
    const NVIDIA: u32 = 0x10de;
    const AMD: u32 = 0x1002;
    if cfg!(windows) {
        &[NVIDIA]
    } else {
        &[NVIDIA, AMD]
    }
};

/// How `pdev`, which draws with queue family `graphics`, can decode video into
/// images the renderer reads while the decoder does, if it can.
#[cfg(target_arch = "x86_64")]
fn decoding(instance: &ash::Instance, pdev: vk::PhysicalDevice, graphics: u32) -> Option<Decoding> {
    use ash::khr;
    let needed = [
        khr::video_queue::NAME,
        khr::video_decode_queue::NAME,
        UnifiedImageLayouts::NAME,
    ];
    let codecs = [
        khr::video_decode_h264::NAME,
        khr::video_decode_h265::NAME,
        khr::video_decode_av1::NAME,
    ];
    let has = |n: &&std::ffi::CStr| has_extension(instance, pdev, n);
    // SAFETY: valid physical device.
    let gpu = unsafe { instance.get_physical_device_properties(pdev) };
    if !DECODE_WITH_VULKAN.contains(&gpu.vendor_id) {
        return None;
    }
    let missing: Vec<_> = needed.iter().chain(&codecs).filter(|n| !has(n)).collect();
    if !missing.is_empty() {
        log::info!("for decoding video the driver lacks {missing:?}");
    }
    if !needed.iter().all(has) {
        return None;
    }
    let mut layouts = UnifiedImageLayouts::new(false);
    let mut f11 = vk::PhysicalDeviceVulkan11Features::default();
    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
    let mut f2 = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut layouts)
        .push_next(&mut f11)
        .push_next(&mut f12);
    // SAFETY: valid physical device; the chain holds initialised structs.
    unsafe { instance.get_physical_device_features2(pdev, &mut f2) };
    let features = [
        layouts.unified_image_layouts,
        layouts.unified_image_layouts_video,
        f11.sampler_ycbcr_conversion,
        f12.timeline_semaphore,
    ];
    if features.contains(&vk::FALSE) {
        return None;
    }
    // SAFETY: valid physical device.
    let families = unsafe { instance.get_physical_device_queue_family_properties(pdev) };
    let family = |flags| {
        let mut others = families.iter().zip(0..).filter(|&(_, i)| i != graphics);
        others.find_map(|(f, i)| f.queue_flags.contains(flags).then_some(i))
    };
    let mut full_chroma = vk::PhysicalDeviceYcbcr2Plane444FormatsFeaturesEXT::default();
    let mut f2 = vk::PhysicalDeviceFeatures2::default().push_next(&mut full_chroma);
    // SAFETY: as above.
    unsafe { instance.get_physical_device_features2(pdev, &mut f2) };
    let mut extensions = needed.to_vec();
    extensions.extend(codecs.iter().filter(|n| has(n)));
    if extensions.len() == needed.len() {
        return None;
    }
    let name = ash::ext::ycbcr_2plane_444_formats::NAME;
    if full_chroma.ycbcr2plane444_formats == vk::TRUE && has(&name) {
        extensions.push(name);
    }
    Some(Decoding {
        extensions,
        compute: family(vk::QueueFlags::COMPUTE | vk::QueueFlags::TRANSFER)?,
        decode: family(vk::QueueFlags::VIDEO_DECODE_KHR)?,
    })
}

/// Whether `pdev` is Turnip with everything [`crate::q10c`] needs.
fn q10c_supported(
    instance: &ash::Instance,
    pdev: vk::PhysicalDevice,
    driver: vk::DriverId,
) -> bool {
    if driver != vk::DriverId::MESA_TURNIP {
        return false;
    }
    // SAFETY: valid physical device.
    let exts = unsafe { instance.enumerate_device_extension_properties(pdev) }.unwrap_or_default();
    let has = |n: &std::ffi::CStr| exts.iter().any(|e| e.extension_name_as_c_str() == Ok(n));
    if !Q10C_EXTENSIONS.iter().all(|n| has(n)) {
        return false;
    }
    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
    let mut fdb = vk::PhysicalDeviceDescriptorBufferFeaturesEXT::default();
    let mut f2 = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut f12)
        .push_next(&mut fdb);
    // SAFETY: valid physical device; the chain holds initialised structs.
    unsafe { instance.get_physical_device_features2(pdev, &mut f2) };
    let storage_formats = f2.features.shader_storage_image_extended_formats;
    f12.buffer_device_address == vk::TRUE
        && fdb.descriptor_buffer == vk::TRUE
        && storage_formats == vk::TRUE
}

impl Gpu {
    pub fn new(creator: &dyn Creator, app_name: &str) -> Result<Gpu> {
        // SAFETY: loads the system Vulkan loader.
        let entry = unsafe { ash::Entry::load() }.map_err(|e| Error::Load(e.to_string()))?;
        let name = CString::new(app_name).unwrap_or_default();
        let app = vk::ApplicationInfo::default()
            .application_name(&name)
            .engine_name(&name)
            .api_version(API_VERSION);
        let ici = vk::InstanceCreateInfo::default().application_info(&app);
        let raw = creator.create_instance(&entry, &ici)?;
        // SAFETY: raw is a live instance created with this entry.
        let instance = unsafe { ash::Instance::load(entry.static_fn(), raw) };
        let pdev = creator.physical_device(&instance)?;
        let mut driver_props = vk::PhysicalDeviceDriverProperties::default();
        let mut props2 = vk::PhysicalDeviceProperties2::default().push_next(&mut driver_props);
        // SAFETY: valid physical device.
        unsafe { instance.get_physical_device_properties2(pdev, &mut props2) };
        let props = props2.properties;
        if props.api_version < API_VERSION {
            return Err(Error::Unsupported("GPU does not support Vulkan 1.3".into()));
        }
        let device_name = props
            .device_name_as_c_str()
            .map(|c| c.to_string_lossy().into_owned())
            .unwrap_or_default();
        let driver = format!(
            "{} {}",
            driver_props
                .driver_name_as_c_str()
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_default(),
            driver_props
                .driver_info_as_c_str()
                .map(|c| c.to_string_lossy().into_owned())
                .unwrap_or_default()
        );
        #[cfg(windows)]
        let luid = {
            let mut ids = vk::PhysicalDeviceIDProperties::default();
            let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut ids);
            // SAFETY: valid physical device.
            unsafe { instance.get_physical_device_properties2(pdev, &mut props) };
            (ids.device_luid_valid == vk::TRUE).then_some(ids.device_luid)
        };
        let queue_family = graphics_queue(&instance, pdev)
            .ok_or_else(|| Error::Unsupported("no graphics queue".into()))?;
        #[cfg(target_arch = "x86_64")]
        let decoding = decoding(&instance, pdev, queue_family);
        #[allow(unused_mut)]
        let mut families = vec![queue_family];
        #[cfg(target_arch = "x86_64")]
        if let Some(d) = &decoding {
            families.extend([d.compute, d.decode]);
            families.dedup();
        }
        let prio = [1.0f32];
        let qci: Vec<_> = families
            .into_iter()
            .map(|family| {
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(family)
                    .queue_priorities(&prio)
            })
            .collect();
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        let q10c_features = q10c_supported(&instance, pdev, driver_props.driver_id);
        let shared = q10c_features
            && SHARED_EXTENSIONS
                .iter()
                .all(|n| has_extension(&instance, pdev, n));
        let foreign =
            shared && has_extension(&instance, pdev, ash::ext::queue_family_foreign::NAME);
        #[cfg(windows)]
        let textures = has_extension(&instance, pdev, ash::khr::external_memory_win32::NAME)
            && crate::shared::textures_importable(&instance, pdev);
        let shading_rates = shading_rate_caps(&instance, pdev);
        let mut exts: Vec<*const std::ffi::c_char> = Vec::new();
        if q10c_features {
            exts.extend(Q10C_EXTENSIONS.map(std::ffi::CStr::as_ptr));
        }
        if shared {
            exts.extend(SHARED_EXTENSIONS.map(std::ffi::CStr::as_ptr));
        }
        if foreign {
            exts.push(ash::ext::queue_family_foreign::NAME.as_ptr());
        }
        #[cfg(windows)]
        if textures {
            exts.push(ash::khr::external_memory_win32::NAME.as_ptr());
        }
        if shading_rates.is_some() {
            exts.push(ash::khr::fragment_shading_rate::NAME.as_ptr());
        }
        #[cfg(target_arch = "x86_64")]
        if let Some(d) = &decoding {
            exts.extend(d.extensions.iter().map(|e| e.as_ptr()));
        }
        #[cfg(target_arch = "x86_64")]
        let mut full_chroma = vk::PhysicalDeviceYcbcr2Plane444FormatsFeaturesEXT::default()
            .ycbcr2plane444_formats(true);
        #[cfg(target_arch = "x86_64")]
        let (mut layouts, mut f11, mut timeline) = (
            UnifiedImageLayouts::new(true),
            vk::PhysicalDeviceVulkan11Features::default().sampler_ycbcr_conversion(true),
            vk::PhysicalDeviceVulkan12Features::default().timeline_semaphore(true),
        );
        let mut f12 = vk::PhysicalDeviceVulkan12Features::default().buffer_device_address(true);
        let mut fdb =
            vk::PhysicalDeviceDescriptorBufferFeaturesEXT::default().descriptor_buffer(true);
        let mut fsr = vk::PhysicalDeviceFragmentShadingRateFeaturesKHR::default()
            .attachment_fragment_shading_rate(true);
        // SAFETY: valid physical device.
        let storage_formats = unsafe { instance.get_physical_device_features(pdev) }
            .shader_storage_image_extended_formats
            == vk::TRUE;
        let features = vk::PhysicalDeviceFeatures::default()
            .shader_storage_image_extended_formats(storage_formats);
        let mut dci = vk::DeviceCreateInfo::default()
            .queue_create_infos(&qci)
            .enabled_extension_names(&exts)
            .enabled_features(&features)
            .push_next(&mut f13);
        if q10c_features {
            dci = dci.push_next(&mut f12).push_next(&mut fdb);
        }
        // Of a device that isn't the Frame's, so `f12` is free.
        #[cfg(target_arch = "x86_64")]
        if let Some(d) = &decoding {
            if d.extensions
                .contains(&ash::ext::ycbcr_2plane_444_formats::NAME)
            {
                dci = dci.push_next(&mut full_chroma);
            }
            dci = dci
                .push_next(&mut layouts)
                .push_next(&mut f11)
                .push_next(&mut timeline);
        }
        if shading_rates.is_some() {
            dci = dci.push_next(&mut fsr);
        }
        let raw_dev = creator.create_device(&instance, pdev, &dci)?;
        // SAFETY: raw_dev was created from this instance.
        let device = unsafe { ash::Device::load(instance.fp_v1_0(), raw_dev) };
        let owner = Arc::new(Owner {
            device: device.clone(),
            instance: instance.clone(),
            _entry: entry.clone(),
        });
        // SAFETY: queue 0 of the family was requested.
        let queue = unsafe { device.get_device_queue(queue_family, 0) };
        let allocator = Allocator::new(&AllocatorCreateDesc {
            instance: instance.clone(),
            device: device.clone(),
            physical_device: pdev,
            debug_settings: Default::default(),
            buffer_device_address: false,
            allocation_sizes: Default::default(),
        })
        .map_err(|e| Error::Alloc(e.to_string()))?;
        log::info!("GPU: {device_name} ({driver})");
        let memory_fd =
            shared.then(|| ash::khr::external_memory_fd::Device::new(&instance, &device));
        #[cfg(windows)]
        let memory_win32 =
            textures.then(|| ash::khr::external_memory_win32::Device::new(&instance, &device));
        #[cfg(windows)]
        let shared = memory_win32.is_some();
        if shared {
            log::info!("GPU: imports the video decoder's buffers (zero copy)");
        }
        #[cfg(target_arch = "x86_64")]
        let decoder = decoding.map(|d| {
            let names: Vec<_> = d.extensions.iter().map(|e| e.to_string_lossy()).collect();
            log::info!(
                "GPU: decodes video on the renderer's device ({})",
                names.join(", ")
            );
            Arc::new(fp_media::RendererDevice {
                entry: entry.clone(),
                instance: instance.clone(),
                physical: pdev,
                device: device.clone(),
                extensions: d.extensions,
                graphics: queue_family,
                compute: d.compute,
                decode: d.decode,
                keep: owner.clone(),
            })
        });
        Ok(Gpu {
            entry,
            instance,
            pdev,
            device,
            queue,
            queue_family,
            allocator: ManuallyDrop::new(Mutex::new(allocator)),
            device_name,
            driver,
            q10c_features,
            storage_formats,
            memory_fd,
            #[cfg(windows)]
            memory_win32,
            #[cfg(windows)]
            luid,
            #[cfg(target_arch = "x86_64")]
            decoder,
            decoder_family: if foreign {
                vk::QUEUE_FAMILY_FOREIGN_EXT
            } else {
                vk::QUEUE_FAMILY_EXTERNAL
            },
            shading_rates,
            _owner: owner,
        })
    }

    /// Headless device for tests and tools.
    pub fn headless() -> Result<Gpu> {
        Gpu::new(&DirectCreator, "frameplayerx")
    }

    pub(crate) fn alloc(&self) -> std::sync::MutexGuard<'_, Allocator> {
        lock(&self.allocator)
    }

    /// Waits for all the renderer has given the GPU. A video decoder may be
    /// giving it more on queues of its own.
    pub fn wait_idle(&self) {
        // SAFETY: valid queue, which this thread alone uses.
        let _ = unsafe { self.device.queue_wait_idle(self.queue) };
    }

    pub(crate) fn shader(&self, spv: &[u8]) -> Result<vk::ShaderModule> {
        let words: Vec<u32> = spv
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        // SAFETY: valid SPIR-V produced by naga at build time.
        unsafe {
            self.device
                .create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&words), None)
        }
        .ctx("create shader")
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        self.wait_idle();
        // SAFETY: all resources were destroyed by their owners; the
        // allocator must go before the device.
        unsafe { ManuallyDrop::drop(&mut self.allocator) };
    }
}
