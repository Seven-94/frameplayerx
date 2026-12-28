//! Audio devices: ALSA for the default one (on SteamOS it routes to PipeWire
//! through pipewire-alsa), PulseAudio's interface to PipeWire for one of its
//! outputs, both loaded at run time, `wasapi` for all of them on
//! Windows, and a null sink that keeps real time.

use crate::Result;
#[cfg(not(windows))]
use linux::Pulse;
use std::time::{Duration, Instant};

/// Something that plays interleaved f32 sound at [`super::RATE`].
pub trait Sink: Send {
    /// The channels it plays from now on: stereo, or 5.1 or 7.1 in FFmpeg's
    /// order for speakers set up for that.
    fn channels(&mut self) -> u32 {
        2
    }
    /// Blocks until all frames are queued.
    fn write(&mut self, interleaved: &[f32]) -> Result<()>;
    /// Seconds of audio queued but not yet heard.
    fn delay(&mut self) -> f64;
    /// Stops output immediately, discarding queued audio.
    fn flush(&mut self);
    fn name(&self) -> String;
}

/// Which device to open.
#[derive(Clone, Debug, PartialEq)]
pub enum Backend {
    /// ALSA PCM name, e.g. "default" or "pipewire". On Windows its default
    /// output.
    Alsa { device: String, latency_ms: u32 },
    /// One of PipeWire's outputs, by its name there, or of Windows's, by its
    /// ID. The default one plays while it isn't connected, and it takes over
    /// again when it is.
    Output { name: String, latency_ms: u32 },
    /// No sound; timing only.
    Null,
}

impl Default for Backend {
    fn default() -> Self {
        Backend::Alsa {
            device: "default".into(),
            latency_ms: 40,
        }
    }
}

/// Opens `backend`, falling back to the null sink.
#[cfg(windows)]
pub fn open(backend: &Backend, channels: u32) -> Box<dyn Sink> {
    let (wanted, latency_ms) = match backend {
        Backend::Alsa { latency_ms, .. } => (None, *latency_ms),
        Backend::Output { name, latency_ms } => (Some(name.as_str()), *latency_ms),
        Backend::Null => return Box::new(NullSink::new(channels)),
    };
    match super::wasapi::Wasapi::open(wanted, latency_ms) {
        Ok(w) => Box::new(w),
        Err(e) => {
            log::warn!("audio: {e}; continuing without sound");
            Box::new(NullSink::new(channels))
        }
    }
}

/// The outputs connected: the name each is opened by, and what it is called.
#[cfg(windows)]
pub fn list() -> Result<Vec<(String, String)>> {
    super::wasapi::list()
}

/// Opens `backend`, falling back to the default output, then to the null
/// sink if ALSA is unavailable.
#[cfg(not(windows))]
pub fn open(backend: &Backend, channels: u32) -> Box<dyn Sink> {
    match backend {
        Backend::Alsa { device, latency_ms } => match Alsa::open(device, channels, *latency_ms) {
            Ok(a) => Box::new(a),
            Err(e) => {
                log::warn!("audio: {e}; continuing without sound");
                Box::new(NullSink::new(channels))
            }
        },
        Backend::Output { name, latency_ms } => match Pulse::open(name, channels, *latency_ms) {
            Ok(p) => Box::new(p),
            Err(e) => {
                log::warn!("audio: {e}; playing through the default output");
                open(&Backend::default(), channels)
            }
        },
        Backend::Null => Box::new(NullSink::new(channels)),
    }
}

/// Plays nothing but blocks like a real device, so timing logic is exercised.
pub struct NullSink {
    channels: u32,
    /// When the queued audio will have finished playing.
    busy_until: Instant,
}

impl NullSink {
    pub fn new(channels: u32) -> NullSink {
        NullSink {
            channels: channels.max(1),
            busy_until: Instant::now(),
        }
    }
}

impl Sink for NullSink {
    fn write(&mut self, interleaved: &[f32]) -> Result<()> {
        let now = Instant::now();
        if self.busy_until < now {
            self.busy_until = now;
        }
        let secs = interleaved.len() as f64 / self.channels as f64 / super::RATE as f64;
        self.busy_until += Duration::from_secs_f64(secs);
        // Keep at most ~50 ms queued, like a device buffer.
        let ahead = self.busy_until.saturating_duration_since(Instant::now());
        if ahead > Duration::from_millis(50) {
            std::thread::sleep(ahead - Duration::from_millis(50));
        }
        Ok(())
    }
    fn delay(&mut self) -> f64 {
        self.busy_until
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
    }
    fn flush(&mut self) {
        self.busy_until = Instant::now();
    }
    fn name(&self) -> String {
        "null".into()
    }
}

#[cfg(not(windows))]
pub use linux::Alsa;

#[cfg(not(windows))]
mod linux {
    use super::super::RATE;
    use super::Sink;
    use crate::{Error, Result};
    use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uint, c_void};

    type Pcm = *mut c_void;
    const SND_PCM_STREAM_PLAYBACK: c_int = 0;
    const SND_PCM_FORMAT_FLOAT_LE: c_int = 14;
    const SND_PCM_ACCESS_RW_INTERLEAVED: c_int = 3;

    struct AlsaFns {
        _lib: libloading::Library,
        open: unsafe extern "C" fn(*mut Pcm, *const c_char, c_int, c_int) -> c_int,
        set_params: unsafe extern "C" fn(Pcm, c_int, c_int, c_uint, c_uint, c_int, c_uint) -> c_int,
        writei: unsafe extern "C" fn(Pcm, *const c_void, std::ffi::c_ulong) -> c_long,
        recover: unsafe extern "C" fn(Pcm, c_int, c_int) -> c_int,
        delay: unsafe extern "C" fn(Pcm, *mut c_long) -> c_int,
        drop_: unsafe extern "C" fn(Pcm) -> c_int,
        prepare: unsafe extern "C" fn(Pcm) -> c_int,
        close: unsafe extern "C" fn(Pcm) -> c_int,
        strerror: unsafe extern "C" fn(c_int) -> *const c_char,
    }

    impl AlsaFns {
        fn load() -> Result<AlsaFns> {
            // SAFETY: loading libasound and resolving documented symbols with
            // their C signatures.
            unsafe {
                let lib = libloading::Library::new("libasound.so.2")
                    .map_err(|e| Error::Audio(format!("libasound: {e}")))?;
                macro_rules! sym {
                    ($n:literal) => {
                        *lib.get($n)
                            .map_err(|e| Error::Audio(format!("libasound symbol: {e}")))?
                    };
                }
                Ok(AlsaFns {
                    open: sym!(b"snd_pcm_open\0"),
                    set_params: sym!(b"snd_pcm_set_params\0"),
                    writei: sym!(b"snd_pcm_writei\0"),
                    recover: sym!(b"snd_pcm_recover\0"),
                    delay: sym!(b"snd_pcm_delay\0"),
                    drop_: sym!(b"snd_pcm_drop\0"),
                    prepare: sym!(b"snd_pcm_prepare\0"),
                    close: sym!(b"snd_pcm_close\0"),
                    strerror: sym!(b"snd_strerror\0"),
                    _lib: lib,
                })
            }
        }

        fn err(&self, code: c_int) -> String {
            // SAFETY: snd_strerror returns a static string.
            unsafe {
                CStr::from_ptr((self.strerror)(code))
                    .to_string_lossy()
                    .into_owned()
            }
        }
    }

    pub struct Alsa {
        fns: AlsaFns,
        pcm: Pcm,
        channels: u32,
        device: String,
    }

    // SAFETY: the PCM handle is only used from the audio thread that owns it.
    unsafe impl Send for Alsa {}

    impl Alsa {
        pub fn open(device: &str, channels: u32, latency_ms: u32) -> Result<Alsa> {
            let fns = AlsaFns::load()?;
            let name = CString::new(device).map_err(|_| Error::Audio("bad device name".into()))?;
            let mut pcm: Pcm = std::ptr::null_mut();
            // SAFETY: valid out-pointer and NUL-terminated name.
            let r = unsafe { (fns.open)(&mut pcm, name.as_ptr(), SND_PCM_STREAM_PLAYBACK, 0) };
            if r < 0 {
                return Err(Error::Audio(format!("open {device}: {}", fns.err(r))));
            }
            // SAFETY: pcm is open.
            let r = unsafe {
                (fns.set_params)(
                    pcm,
                    SND_PCM_FORMAT_FLOAT_LE,
                    SND_PCM_ACCESS_RW_INTERLEAVED,
                    channels,
                    RATE,
                    1,
                    latency_ms * 1000,
                )
            };
            if r < 0 {
                // SAFETY: pcm is open and not used after this.
                unsafe { (fns.close)(pcm) };
                return Err(Error::Audio(format!("configure {device}: {}", fns.err(r))));
            }
            Ok(Alsa {
                fns,
                pcm,
                channels,
                device: device.to_string(),
            })
        }
    }

    impl Sink for Alsa {
        fn write(&mut self, interleaved: &[f32]) -> Result<()> {
            let ch = self.channels as usize;
            let mut off = 0;
            while off < interleaved.len() {
                let frames = (interleaved.len() - off) / ch;
                // SAFETY: buffer holds `frames * ch` floats from `off`.
                let n = unsafe {
                    (self.fns.writei)(
                        self.pcm,
                        interleaved[off..].as_ptr() as *const c_void,
                        frames as _,
                    )
                };
                if n < 0 {
                    log::info!("sound output stopped short: {}", self.fns.err(n as c_int));
                    // SAFETY: recover handles underrun/suspend.
                    let r = unsafe { (self.fns.recover)(self.pcm, n as c_int, 1) };
                    if r < 0 {
                        return Err(Error::Audio(self.fns.err(r)));
                    }
                    continue;
                }
                off += n as usize * ch;
            }
            Ok(())
        }
        fn delay(&mut self) -> f64 {
            let mut d: c_long = 0;
            // SAFETY: pcm open, valid out-pointer.
            if unsafe { (self.fns.delay)(self.pcm, &mut d) } < 0 {
                return 0.0;
            }
            d.max(0) as f64 / RATE as f64
        }
        fn flush(&mut self) {
            // SAFETY: pcm open.
            unsafe {
                (self.fns.drop_)(self.pcm);
                (self.fns.prepare)(self.pcm);
            }
        }
        fn name(&self) -> String {
            format!("alsa:{}", self.device)
        }
    }

    impl Drop for Alsa {
        fn drop(&mut self) {
            // SAFETY: closes our handle once.
            unsafe { (self.fns.close)(self.pcm) };
        }
    }

    const PA_STREAM_PLAYBACK: c_int = 1;
    const PA_SAMPLE_FLOAT32LE: c_int = 5;
    const PA_CHANNEL_POSITION_AUX0: c_int = 12;

    /// `pa_sample_spec`.
    #[repr(C)]
    struct SampleSpec {
        format: c_int,
        rate: u32,
        channels: u8,
    }

    /// `pa_channel_map`.
    #[repr(C)]
    struct ChannelMap {
        channels: u8,
        map: [c_int; 32],
    }

    /// `pa_buffer_attr`, in bytes; `u32::MAX` leaves one to the server.
    #[repr(C)]
    struct BufferAttr {
        maxlength: u32,
        tlength: u32,
        prebuf: u32,
        minreq: u32,
        fragsize: u32,
    }

    struct PulseFns {
        _lib: libloading::Library,
        #[allow(clippy::type_complexity)]
        new: unsafe extern "C" fn(
            *const c_char,
            *const c_char,
            c_int,
            *const c_char,
            *const c_char,
            *const SampleSpec,
            *const ChannelMap,
            *const BufferAttr,
            *mut c_int,
        ) -> *mut c_void,
        write: unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int,
        latency: unsafe extern "C" fn(*mut c_void, *mut c_int) -> u64,
        flush: unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int,
        free: unsafe extern "C" fn(*mut c_void),
        strerror: unsafe extern "C" fn(c_int) -> *const c_char,
    }

    impl PulseFns {
        fn load() -> Result<PulseFns> {
            // SAFETY: loading libpulse-simple and resolving documented symbols
            // with their C signatures.
            unsafe {
                let lib = libloading::Library::new("libpulse-simple.so.0")
                    .map_err(|e| Error::Audio(format!("libpulse-simple: {e}")))?;
                macro_rules! sym {
                    ($n:literal) => {
                        *lib.get($n)
                            .map_err(|e| Error::Audio(format!("libpulse-simple symbol: {e}")))?
                    };
                }
                Ok(PulseFns {
                    new: sym!(b"pa_simple_new\0"),
                    write: sym!(b"pa_simple_write\0"),
                    latency: sym!(b"pa_simple_get_latency\0"),
                    flush: sym!(b"pa_simple_flush\0"),
                    free: sym!(b"pa_simple_free\0"),
                    // From libpulse, which it is linked to.
                    strerror: sym!(b"pa_strerror\0"),
                    _lib: lib,
                })
            }
        }

        fn err(&self, code: c_int) -> String {
            // SAFETY: pa_strerror returns a static string, or null for a code it
            // doesn't know.
            unsafe {
                let text = (self.strerror)(code);
                if text.is_null() {
                    return format!("error {code}");
                }
                CStr::from_ptr(text).to_string_lossy().into_owned()
            }
        }
    }

    /// One of PipeWire's outputs. Its name stays out of errors and
    /// [`Sink::name`], as a Bluetooth one is the device's address.
    pub(super) struct Pulse {
        fns: PulseFns,
        stream: *mut c_void,
    }

    // SAFETY: the stream is only used from the audio thread that owns it.
    unsafe impl Send for Pulse {}

    impl Pulse {
        pub(super) fn open(name: &str, channels: u32, latency_ms: u32) -> Result<Pulse> {
            let fns = PulseFns::load()?;
            let name = CString::new(name).map_err(|_| Error::Audio("bad output name".into()))?;
            let spec = SampleSpec {
                format: PA_SAMPLE_FLOAT32LE,
                rate: RATE,
                channels: channels as u8,
            };
            // Numbered channels, which play in order as left and right do: while
            // the headset's speakers are the default output, SteamOS sends every
            // stream with places for its channels to them, whatever it asks for
            // (spatial-node-config.lua, 0.5.12).
            let mut map = ChannelMap {
                channels: spec.channels,
                map: [0; 32],
            };
            for (at, place) in (PA_CHANNEL_POSITION_AUX0..).zip(&mut map.map) {
                *place = at;
            }
            let buffer = BufferAttr {
                maxlength: u32::MAX,
                tlength: RATE * latency_ms / 1000 * channels * size_of::<f32>() as u32,
                prebuf: u32::MAX,
                minreq: u32::MAX,
                fragsize: u32::MAX,
            };
            let mut error = 0;
            // SAFETY: NUL-terminated strings and pointers to structs that outlive
            // the call.
            let stream = unsafe {
                (fns.new)(
                    std::ptr::null(),
                    c"FramePlayerX".as_ptr(),
                    PA_STREAM_PLAYBACK,
                    name.as_ptr(),
                    c"Video".as_ptr(),
                    &spec,
                    &map,
                    &buffer,
                    &mut error,
                )
            };
            if stream.is_null() {
                return Err(Error::Audio(format!("open output: {}", fns.err(error))));
            }
            Ok(Pulse { fns, stream })
        }
    }

    impl Sink for Pulse {
        fn write(&mut self, interleaved: &[f32]) -> Result<()> {
            if interleaved.is_empty() {
                return Ok(());
            }
            let mut error = 0;
            // SAFETY: the stream is open and the buffer holds the bytes given.
            let r = unsafe {
                (self.fns.write)(
                    self.stream,
                    interleaved.as_ptr().cast(),
                    size_of_val(interleaved),
                    &mut error,
                )
            };
            if r < 0 {
                return Err(Error::Audio(self.fns.err(error)));
            }
            Ok(())
        }
        fn delay(&mut self) -> f64 {
            let mut error = 0;
            // SAFETY: the stream is open.
            match unsafe { (self.fns.latency)(self.stream, &mut error) } {
                u64::MAX => 0.0,
                micros => micros as f64 / 1e6,
            }
        }
        fn flush(&mut self) {
            let mut error = 0;
            // SAFETY: the stream is open.
            unsafe { (self.fns.flush)(self.stream, &mut error) };
        }
        fn name(&self) -> String {
            "pulse".into()
        }
    }

    impl Drop for Pulse {
        fn drop(&mut self) {
            // SAFETY: closes our stream once.
            unsafe { (self.fns.free)(self.stream) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_sink_paces_real_time() {
        let mut s = NullSink::new(2);
        let t = Instant::now();
        let chunk = vec![0.0f32; 2 * 4800]; // 100 ms
        for _ in 0..3 {
            s.write(&chunk).unwrap();
        }
        let el = t.elapsed().as_secs_f64();
        assert!(el > 0.2 && el < 0.6, "{el}");
        assert!(s.delay() <= 0.06);
        s.flush();
        assert_eq!(s.delay(), 0.0);
    }

    #[cfg(not(windows))]
    #[test]
    fn missing_alsa_device_falls_back() {
        let s = open(
            &Backend::Alsa {
                device: "no-such-device-xyz".into(),
                latency_ms: 50,
            },
            2,
        );
        assert_eq!(s.name(), "null");
    }

    #[test]
    fn an_output_that_cant_be_opened_falls_back() {
        // No output's name holds a NUL.
        let s = open(
            &Backend::Output {
                name: "\0".into(),
                latency_ms: 50,
            },
            2,
        );
        assert_ne!(s.name(), "pulse");
    }
}
