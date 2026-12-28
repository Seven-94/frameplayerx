//! Hardware decoding with Direct3D 11, which every GPU maker's Windows driver
//! has.
//!
//! A decoder writes into textures of its own, which only Direct3D can read
//! and which it needs back. So each picture is copied on the GPU into two
//! textures shared with the renderer ([`SharedPicture`]), whose Vulkan reads
//! them there, or into ordinary memory where nothing can be shared.
//!
//! Two, one for each plane: drivers don't agree with their own Vulkan on
//! where the chroma of a shared NV12 texture is.

use crate::frame::Lent;
use crate::gpu::next_id;
use crate::{Error, PixelLayout, Result, SharedPicture, check};
use fp_core::sync::lock;
use fp_ffmpeg_sys as ff;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{
    CloseHandle, E_OUTOFMEMORY, GENERIC_ALL, HANDLE, HMODULE, LUID, WAIT_OBJECT_0,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_SRV_DIMENSION_TEXTURE2D,
    D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BOX,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
    D3D11_DECODER_PROFILE_H264_VLD_NOFGT, D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
    D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10, D3D11_DECODER_PROFILE_MPEG2_VLD,
    D3D11_DECODER_PROFILE_MPEG2and1_VLD, D3D11_DECODER_PROFILE_VC1_D2010,
    D3D11_DECODER_PROFILE_VC1_VLD, D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2,
    D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0, D3D11_RESOURCE_MISC_SHARED,
    D3D11_RESOURCE_MISC_SHARED_NTHANDLE, D3D11_SDK_VERSION, D3D11_SHADER_RESOURCE_VIEW_DESC,
    D3D11_SHADER_RESOURCE_VIEW_DESC_0, D3D11_TEX2D_SRV, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
    D3D11_VIDEO_DECODER_DESC, D3D11_VIEWPORT, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D,
    ID3D11VertexShader, ID3D11VideoDevice,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_NV12, DXGI_FORMAT_P010, DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM,
    DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter, IDXGIDevice2, IDXGIFactory4, IDXGIResource1,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{GUID, Interface, PCSTR, PCWSTR, s};

/// How long the GPU may take to copy a picture before it counts as hung.
const COPY_MS: u32 = 2000;

static GPU: Mutex<Option<[u8; 8]>> = Mutex::new(None);

/// Decodes on the GPU known by this LUID, the one that draws: a PC can have
/// two, and a picture is only shared within one. The first when `None`.
pub fn set_decoder_gpu(luid: Option<[u8; 8]>) {
    *lock(&GPU) = luid;
}

fn failed(what: &'static str) -> impl FnOnce(windows::core::Error) -> Error {
    move |e| {
        let said = format!("{what}: {}", e.to_string().trim());
        if e.code() == E_OUTOFMEMORY {
            Error::HardwareMemory(said)
        } else {
            Error::Unsupported(said)
        }
    }
}

/// Direct3D's names for what decodes `codec` in 8 or 10 bits, any of which
/// FFmpeg uses, and the format it decodes to.
fn profiles(codec: ff::AVCodecID, ten_bit: bool) -> (Vec<GUID>, DXGI_FORMAT) {
    let guid = match (codec, ten_bit) {
        (ff::AV_CODEC_ID_H264, false) => D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
        (ff::AV_CODEC_ID_HEVC, false) => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN,
        (ff::AV_CODEC_ID_HEVC, true) => D3D11_DECODER_PROFILE_HEVC_VLD_MAIN10,
        (ff::AV_CODEC_ID_VP9, false) => D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0,
        (ff::AV_CODEC_ID_VP9, true) => D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2,
        (ff::AV_CODEC_ID_AV1, _) => D3D11_DECODER_PROFILE_AV1_VLD_PROFILE0,
        (ff::AV_CODEC_ID_MPEG2VIDEO, false) => D3D11_DECODER_PROFILE_MPEG2_VLD,
        (ff::AV_CODEC_ID_VC1, false) => D3D11_DECODER_PROFILE_VC1_D2010,
        _ => return (Vec::new(), DXGI_FORMAT_NV12),
    };
    let older = match guid {
        D3D11_DECODER_PROFILE_MPEG2_VLD => Some(D3D11_DECODER_PROFILE_MPEG2and1_VLD),
        D3D11_DECODER_PROFILE_VC1_D2010 => Some(D3D11_DECODER_PROFILE_VC1_VLD),
        _ => None,
    };
    let format = if ten_bit {
        DXGI_FORMAT_P010
    } else {
        DXGI_FORMAT_NV12
    };
    ([guid].into_iter().chain(older).collect(), format)
}

/// Whether the GPU decodes 8-bit AV1, asked once.
pub(crate) fn has_av1() -> bool {
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| {
        device().is_ok_and(|(device, _)| {
            takes(&device, &profiles(ff::AV_CODEC_ID_AV1, false), (1920, 1080)).unwrap_or(false)
        })
    })
}

fn device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let adapter = (*lock(&GPU)).and_then(|luid| {
        let [a, b, c, d, high @ ..] = luid;
        let luid = LUID {
            LowPart: u32::from_ne_bytes([a, b, c, d]),
            HighPart: i32::from_ne_bytes(high),
        };
        // SAFETY: plain calls without preconditions.
        unsafe {
            let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
            factory.EnumAdapterByLuid::<IDXGIAdapter>(luid).ok()
        }
    });
    let kind = if adapter.is_some() {
        D3D_DRIVER_TYPE_UNKNOWN
    } else {
        D3D_DRIVER_TYPE_HARDWARE
    };
    let (mut device, mut context) = (None, None);
    // SAFETY: places for the device and its context, set on success.
    unsafe {
        D3D11CreateDevice(
            adapter.as_ref(),
            kind,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .map_err(failed("Direct3D 11 with video"))?;
    device
        .zip(context)
        .ok_or_else(|| Error::Unsupported("Direct3D 11 gave no device".into()))
}

/// Whether `device` decodes one of `profiles` at `size`.
fn takes(
    device: &ID3D11Device,
    (profiles, format): &(Vec<GUID>, DXGI_FORMAT),
    size: (u32, u32),
) -> Result<bool> {
    let video: ID3D11VideoDevice = device.cast().map_err(failed("Direct3D 11 video"))?;
    Ok(profiles.iter().any(|&guid| {
        let desc = D3D11_VIDEO_DECODER_DESC {
            Guid: guid,
            SampleWidth: size.0,
            SampleHeight: size.1,
            OutputFormat: *format,
        };
        // SAFETY: a filled-in description. An error means it isn't known.
        unsafe { video.GetVideoDecoderConfigCount(&desc) }.is_ok_and(|n| n > 0)
    }))
}

/// `AVD3D11VADeviceContext`, from FFmpeg's `hwcontext_d3d11va.h`.
#[repr(C)]
struct FfmpegDevice {
    device: *mut c_void,
    device_context: *mut c_void,
    video_device: *mut c_void,
    video_context: *mut c_void,
    lock: Option<unsafe extern "C" fn(*mut c_void)>,
    unlock: Option<unsafe extern "C" fn(*mut c_void)>,
    lock_ctx: *mut c_void,
}

/// The GPU's side of one FFmpeg decoder.
pub(crate) struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// Signalled when the GPU has done what it was given.
    done: Event,
    /// FFmpeg's reference to the device.
    ffmpeg: *mut ff::AVBufferRef,
    split: Option<Split>,
}

// SAFETY: used by one thread at a time, and Direct3D 11's device and
// textures may be used and released from any.
unsafe impl Send for Gpu {}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: ours, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: our own reference.
        unsafe { ff::av_buffer_unref(&mut self.ffmpeg) };
    }
}

impl Gpu {
    /// Gets the GPU ready for the stream `par`, or says why it can't decode
    /// it.
    pub(crate) fn open(par: &ff::AVCodecParameters) -> Result<Gpu> {
        let ten_bit = match par.format {
            ff::AV_PIX_FMT_NONE | ff::AV_PIX_FMT_YUV420P | ff::AV_PIX_FMT_YUVJ420P => false,
            ff::AV_PIX_FMT_YUV420P10LE => true,
            _ => return Err(Error::Unsupported("no GPU decodes this format".into())),
        };
        let profiles = profiles(par.codec_id, ten_bit);
        let (device, context) = device()?;
        let size = (par.width.max(0) as u32, par.height.max(0) as u32);
        if size.0 > 0 && size.1 > 0 && !takes(&device, &profiles, size)? {
            return Err(if takes(&device, &profiles, (1920, 1080))? {
                Error::HardwareTooBig(format!("{}x{}", size.0, size.1))
            } else {
                Error::Unsupported("this GPU doesn't decode this codec".into())
            });
        }
        // SAFETY: an event of our own, with no name.
        let done = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }
            .map(Event)
            .map_err(failed("CreateEvent"))?;
        // SAFETY: a null reference is allowed for; the device given to
        // FFmpeg is a reference of its own, which it releases.
        let ffmpeg = unsafe {
            let mut buf = ff::av_hwdevice_ctx_alloc(ff::AV_HWDEVICE_TYPE_D3D11VA);
            if buf.is_null() {
                return Err(Error::Unsupported("FFmpeg has no Direct3D 11".into()));
            }
            let ctx = (*buf).data.cast::<ff::AVHWDeviceContext>();
            (*(*ctx).hwctx.cast::<FfmpegDevice>()).device = device.clone().into_raw();
            if let Err(e) = check(ff::av_hwdevice_ctx_init(buf), "Direct3D 11 in FFmpeg") {
                ff::av_buffer_unref(&mut buf);
                return Err(e);
            }
            buf
        };
        Ok(Gpu {
            device,
            context,
            done,
            ffmpeg,
            split: None,
        })
    }

    /// FFmpeg's reference to the device, which stays this one's.
    pub(crate) fn ffmpeg(&self) -> *mut ff::AVBufferRef {
        self.ffmpeg
    }

    /// Copies the picture into shared textures.
    ///
    /// # Safety
    /// `from` is a frame of the decoder's.
    pub(crate) unsafe fn lend(&mut self, from: &ff::AVFrame) -> Result<Lent> {
        let texture = from.data[0].cast::<c_void>();
        // SAFETY: a Direct3D 11 frame's texture and the picture's index in
        // it; the frame keeps the texture meanwhile.
        let texture = unsafe { ID3D11Texture2D::from_raw_borrowed(&texture) }
            .ok_or_else(|| Error::Unsupported("the decoder gave no texture".into()))?;
        let index = from.data[1] as usize as u32;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: a place for the description.
        unsafe { texture.GetDesc(&mut desc) };
        // Chroma covers two rows and columns.
        let size = (
            (from.width as u32).next_multiple_of(2),
            (from.height as u32).next_multiple_of(2),
        );
        if self
            .split
            .as_ref()
            .is_none_or(|s| !s.fits(desc.Format, size))
        {
            self.split = Some(Split::new(&self.device, desc.Format, size)?);
        }
        let Some(split) = &self.split else {
            return Err(Error::Unsupported("no shared textures".into()));
        };
        let buffer = split.take(&self.device)?;
        let dxgi: IDXGIDevice2 = self.device.cast().map_err(failed("IDXGIDevice2"))?;
        split.copy(&self.context, texture, index, &buffer);
        // The renderer reads the copy without asking Direct3D, so the GPU
        // has to be done with it first.
        // SAFETY: the event lives as long as this.
        let copied = unsafe {
            dxgi.EnqueueSetEvent(self.done.0)
                .map_err(failed("EnqueueSetEvent"))?;
            WaitForSingleObject(self.done.0, COPY_MS)
        };
        if copied != WAIT_OBJECT_0 {
            return Err(Error::Unsupported("the GPU didn't copy a picture".into()));
        }
        Ok(split.lend(buffer))
    }
}

/// A plane's texture that the renderer's Vulkan can open.
struct Plane {
    /// What draws into it, and keeps it.
    target: ID3D11RenderTargetView,
    handle: HANDLE,
}

// SAFETY: Direct3D 11 textures and handles may be released from any thread.
unsafe impl Send for Plane {}

impl Drop for Plane {
    fn drop(&mut self) {
        // SAFETY: ours, closed once. Whoever opened it keeps the texture.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

impl Plane {
    fn new(device: &ID3D11Device, format: DXGI_FORMAT, size: (u32, u32)) -> Result<Plane> {
        let texture = texture(
            device,
            format,
            size,
            (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32,
            (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
        )?;
        let mut target = None;
        // SAFETY: made to be drawn into, and a place for the view.
        unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut target)) }
            .map_err(failed("shared texture's view"))?;
        let target = target.ok_or_else(|| no("view"))?;
        let resource: IDXGIResource1 = texture.cast().map_err(failed("IDXGIResource1"))?;
        // SAFETY: made to be shared; the handle has no name.
        let handle = unsafe { resource.CreateSharedHandle(None, GENERIC_ALL.0, PCWSTR::null()) }
            .map_err(failed("CreateSharedHandle"))?;
        Ok(Plane { target, handle })
    }
}

fn no(what: &str) -> Error {
    Error::Unsupported(format!("Direct3D 11 gave no {what}"))
}

fn texture(
    device: &ID3D11Device,
    format: DXGI_FORMAT,
    (width, height): (u32, u32),
    bind: u32,
    misc: u32,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: misc,
    };
    let mut texture = None;
    // SAFETY: a filled-in description and a place for the texture.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(failed("texture for pictures"))?;
    texture.ok_or_else(|| no("texture"))
}

/// The textures one picture is shared in.
struct Buffer {
    /// Luma, then chroma.
    planes: [Plane; 2],
    id: u64,
}

/// Draws a triangle over the whole target, each pixel as it is in the
/// texture.
const SHADERS: &str = "Texture2D from;
float4 vs(uint i : SV_VertexID) : SV_Position {
    return float4(i == 1 ? 3 : -1, i == 2 ? -3 : 1, 0, 1);
}
float4 ps(float4 at : SV_Position) : SV_Target {
    return from.Load(int3(at.xy, 0));
}";

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let mut code = None;
    // SAFETY: the source with its length, and a place for the code.
    unsafe {
        D3DCompile(
            SHADERS.as_ptr().cast(),
            SHADERS.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            None,
        )
    }
    .map_err(failed("shader"))?;
    code.ok_or_else(|| no("shader"))
}

/// Turns pictures of one size into textures of their planes, which are used
/// again once the renderer is done with them.
struct Split {
    format: DXGI_FORMAT,
    size: (u32, u32),
    layout: PixelLayout,
    /// The planes' formats.
    formats: [DXGI_FORMAT; 2],
    /// A copy of the picture: shaders may not read a decoder's own texture
    /// on every GPU.
    copy: ID3D11Texture2D,
    views: [ID3D11ShaderResourceView; 2],
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    set: u64,
    free: Arc<Mutex<Vec<Buffer>>>,
}

impl Split {
    fn new(device: &ID3D11Device, format: DXGI_FORMAT, size: (u32, u32)) -> Result<Split> {
        let (layout, formats) = match format {
            DXGI_FORMAT_NV12 => (
                PixelLayout::Nv12,
                [DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM],
            ),
            DXGI_FORMAT_P010 => (
                PixelLayout::P010,
                [DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM],
            ),
            other => {
                return Err(Error::Unsupported(format!(
                    "pictures of DXGI format {}",
                    other.0
                )));
            }
        };
        let copy = texture(device, format, size, D3D11_BIND_SHADER_RESOURCE.0 as u32, 0)?;
        // A view's format picks the plane.
        let view = |format| {
            let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: format,
                ViewDimension: D3D_SRV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 {
                    Texture2D: D3D11_TEX2D_SRV {
                        MostDetailedMip: 0,
                        MipLevels: 1,
                    },
                },
            };
            let mut view = None;
            // SAFETY: a filled-in description and a place for the view.
            unsafe { device.CreateShaderResourceView(&copy, Some(&desc), Some(&mut view)) }
                .map_err(failed("picture's view"))?;
            view.ok_or_else(|| no("view"))
        };
        let views = [view(formats[0])?, view(formats[1])?];
        let (vertex_code, pixel_code) = (
            compile(s!("vs"), s!("vs_4_0"))?,
            compile(s!("ps"), s!("ps_4_0"))?,
        );
        let (mut vertex, mut pixel) = (None, None);
        // SAFETY: the compiled code and its length, and places for the
        // shaders.
        unsafe {
            let code = |b: &ID3DBlob| {
                std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())
            };
            device
                .CreateVertexShader(code(&vertex_code), None, Some(&mut vertex))
                .and_then(|()| device.CreatePixelShader(code(&pixel_code), None, Some(&mut pixel)))
        }
        .map_err(failed("shaders"))?;
        Ok(Split {
            format,
            size,
            layout,
            formats,
            views,
            copy,
            vertex: vertex.ok_or_else(|| no("shader"))?,
            pixel: pixel.ok_or_else(|| no("shader"))?,
            set: next_id(),
            free: Arc::default(),
        })
    }

    fn fits(&self, format: DXGI_FORMAT, size: (u32, u32)) -> bool {
        (self.format, self.size) == (format, size)
    }

    /// The sizes of the planes.
    fn sizes(&self) -> [(u32, u32); 2] {
        [self.size, (self.size.0 / 2, self.size.1 / 2)]
    }

    /// Free textures, or others.
    fn take(&self, device: &ID3D11Device) -> Result<Buffer> {
        if let Some(b) = lock(&self.free).pop() {
            return Ok(b);
        }
        let ([luma, chroma], [y, uv]) = (self.formats, self.sizes());
        Ok(Buffer {
            planes: [
                Plane::new(device, luma, y)?,
                Plane::new(device, chroma, uv)?,
            ],
            id: next_id(),
        })
    }

    /// Has the GPU copy picture `index` of the decoder's `texture` into `to`.
    fn copy(
        &self,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
        index: u32,
        to: &Buffer,
    ) {
        let area = D3D11_BOX {
            left: 0,
            top: 0,
            front: 0,
            right: self.size.0,
            bottom: self.size.1,
            back: 1,
        };
        // SAFETY: everything is this context's device's and stays alive while
        // it is bound, which it isn't afterwards; `area` is in both textures.
        unsafe {
            context.CopySubresourceRegion(&self.copy, 0, 0, 0, 0, texture, index, Some(&area));
            context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&self.vertex, None);
            context.PSSetShader(&self.pixel, None);
            for ((plane, view), size) in to.planes.iter().zip(&self.views).zip(self.sizes()) {
                context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: size.0 as f32,
                    Height: size.1 as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                context.PSSetShaderResources(0, Some(&[Some(view.clone())]));
                context.OMSetRenderTargets(Some(&[Some(plane.target.clone())]), None);
                context.Draw(3, 0);
            }
            context.OMSetRenderTargets(Some(&[None]), None);
            context.PSSetShaderResources(0, Some(&[None]));
        }
    }

    fn lend(&self, buffer: Buffer) -> Lent {
        let (stride, rows) = (self.size.0 * self.layout.bytes_per_sample(), self.size.1);
        let uv_offset = stride as usize * rows as usize;
        // Windows's handles have no more than 32 bits in use.
        let [fd, uv_fd] = [0, 1].map(|i: usize| buffer.planes[i].handle.0 as isize as i32);
        let picture = SharedPicture {
            fd,
            uv_fd,
            image: 0,
            len: uv_offset + uv_offset / 2,
            stride,
            rows,
            uv_offset,
            buffer: buffer.id,
            set: self.set,
        };
        let free = self.free.clone();
        Lent {
            picture,
            layout: self.layout,
            release: Some(Box::new(move || lock(&free).push(buffer))),
        }
    }
}
