//! Windows's sound outputs, through WASAPI in shared mode, where other
//! programs are heard too.

use super::RATE;
use super::output::{NullSink, Sink};
use crate::{Error, Result};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
    DEVICE_STATE_ACTIVE, IAudioClient, IAudioClock, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
    WAVEFORMATEXTENSIBLE_0, eMultimedia, eRender,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{
    CLSCTX_ALL, CoCreateInstance, CoIncrementMTAUsage, CoTaskMemFree, STGM_READ,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{HSTRING, PCWSTR, PWSTR};

/// How often to look whether the sound belongs on another output by now.
const FOLLOW: Duration = Duration::from_secs(1);
/// How long an output may take nothing before it counts as gone.
const STUCK_MS: u32 = 1000;

/// Where the speakers of each count of channels are, as Windows says it.
const STEREO: u32 = 0x3;
const SURROUND_5_1: u32 = 0x3f;
const SURROUND_7_1: u32 = 0x63f;

fn failed(what: &'static str) -> impl FnOnce(windows::core::Error) -> Error {
    move |e| Error::Audio(format!("{what}: {}", e.to_string().trim()))
}

fn devices() -> Result<IMMDeviceEnumerator> {
    // Lets every thread use COM without setting itself up for it.
    static COM: OnceLock<bool> = OnceLock::new();
    // SAFETY: plain calls; the count is never given back, so COM stays.
    unsafe {
        COM.get_or_init(|| CoIncrementMTAUsage().is_ok());
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }
    .map_err(failed("sound outputs"))
}

/// Takes over a string COM allocated.
fn taken(s: PWSTR) -> String {
    // SAFETY: a string from COM, freed once and not used after.
    unsafe {
        let text = s.to_string().unwrap_or_default();
        CoTaskMemFree(Some(s.0.cast_const().cast()));
        text
    }
}

fn id_of(device: &IMMDevice) -> Result<String> {
    // SAFETY: a live device; the string is ours.
    unsafe { device.GetId() }
        .map(taken)
        .map_err(failed("sound output's ID"))
}

/// The outputs connected: Windows's ID of each and what it is called.
pub(super) fn list() -> Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    // SAFETY: live COM objects; each property is freed when dropped.
    unsafe {
        let all = devices()?
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .map_err(failed("sound outputs"))?;
        for i in 0..all.GetCount().map_err(failed("sound outputs"))? {
            // One can go while they are listed.
            let Ok(device) = all.Item(i) else { continue };
            let Ok(id) = id_of(&device) else { continue };
            let name = device
                .OpenPropertyStore(STGM_READ)
                .and_then(|p| p.GetValue(&PKEY_Device_FriendlyName))
                .map(|v| v.to_string())
                .unwrap_or_default();
            found.push((id, name));
        }
    }
    Ok(found)
}

/// Plays through the output asked for, or Windows's default one, and moves
/// when another takes its place.
pub(super) struct Wasapi {
    /// The ID of the output asked for. The default one plays while it isn't
    /// connected.
    wanted: Option<HSTRING>,
    latency_ms: u32,
    devices: IMMDeviceEnumerator,
    stream: Option<Stream>,
    /// Keeps time while there is no output.
    silence: NullSink,
    looked: Instant,
}

// SAFETY: used by one thread at a time; COM objects of the multithreaded
// apartment, which `devices` puts every thread in, may be used from any.
unsafe impl Send for Wasapi {}

impl Wasapi {
    pub(super) fn open(wanted: Option<&str>, latency_ms: u32) -> Result<Wasapi> {
        let mut w = Wasapi {
            wanted: wanted.map(HSTRING::from),
            latency_ms,
            devices: devices()?,
            stream: None,
            silence: NullSink::new(2),
            looked: Instant::now(),
        };
        if let Err(e) = w.follow() {
            log::warn!("audio: {e}; no sound until there is an output");
        }
        Ok(w)
    }

    /// The output to play through now.
    fn target(&self) -> Result<IMMDevice> {
        // SAFETY: live COM objects and a NUL-terminated ID.
        unsafe {
            if let Some(id) = &self.wanted
                && let Ok(device) = self.devices.GetDevice(PCWSTR(id.as_ptr()))
                && device.GetState().is_ok_and(|s| s == DEVICE_STATE_ACTIVE)
            {
                return Ok(device);
            }
            self.devices
                .GetDefaultAudioEndpoint(eRender, eMultimedia)
                .map_err(failed("default sound output"))
        }
    }

    /// Opens the output to play through unless it is open.
    fn follow(&mut self) -> Result<()> {
        let device = self.target()?;
        let id = id_of(&device)?;
        if self.stream.as_ref().is_none_or(|s| s.id != id) {
            self.stream = None;
            let stream = Stream::open(&device, id, self.latency_ms)?;
            log::info!("audio: {} channels to the output", stream.channels);
            self.stream = Some(stream);
        }
        Ok(())
    }

    /// Goes on in silence after `e`, until the next look for an output.
    fn lost(&mut self, e: &Error) {
        log::info!("sound output stopped: {e}");
        self.stream = None;
        self.silence.flush();
    }
}

impl Sink for Wasapi {
    fn channels(&mut self) -> u32 {
        if self.looked.elapsed() >= FOLLOW {
            self.looked = Instant::now();
            if let Err(e) = self.follow() {
                log::debug!("audio: {e}");
            }
        }
        self.stream.as_ref().map_or(2, |s| s.channels)
    }

    fn write(&mut self, interleaved: &[f32]) -> Result<()> {
        let Some(s) = self.stream.as_mut() else {
            return self.silence.write(interleaved);
        };
        if let Err(e) = s.write(interleaved) {
            self.lost(&e);
        }
        Ok(())
    }

    fn delay(&mut self) -> f64 {
        match &self.stream {
            Some(s) => s.delay(),
            None => self.silence.delay(),
        }
    }

    fn flush(&mut self) {
        match self.stream.as_mut().map(Stream::flush) {
            Some(Err(e)) => self.lost(&e),
            Some(Ok(())) => {}
            None => self.silence.flush(),
        }
    }

    fn name(&self) -> String {
        match &self.stream {
            Some(s) => format!("wasapi ({} channels)", s.channels),
            None => "wasapi (no output)".into(),
        }
    }
}

struct Event(HANDLE);

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: ours, closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// Sound going to one output.
struct Stream {
    id: String,
    client: IAudioClient,
    render: IAudioRenderClient,
    clock: IAudioClock,
    /// What `clock` counts in a second.
    clock_rate: u64,
    /// Set each time the output has taken some.
    ready: Event,
    /// Frames it holds.
    room: u32,
    channels: u32,
    started: bool,
    /// Frames given to it since it started afresh.
    written: u64,
}

impl Stream {
    fn open(device: &IMMDevice, id: String, latency_ms: u32) -> Result<Stream> {
        // SAFETY: live COM objects, a format that outlives the calls it is
        // given to, and an event that outlives the client.
        unsafe {
            let client: IAudioClient = device
                .Activate(CLSCTX_ALL, None)
                .map_err(failed("open sound output"))?;
            let (channels, mask) = speakers(&client)?;
            let format = format(channels, mask);
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    i64::from(latency_ms) * 10_000,
                    0,
                    (&raw const format).cast(),
                    None,
                )
                .map_err(failed("start sound output"))?;
            let ready = CreateEventW(None, false, false, PCWSTR::null())
                .map(Event)
                .map_err(failed("CreateEvent"))?;
            let made = (|| {
                client.SetEventHandle(ready.0)?;
                let clock: IAudioClock = client.GetService()?;
                Ok((
                    client.GetService()?,
                    clock.GetFrequency()?,
                    clock,
                    client.GetBufferSize()?,
                ))
            })();
            let (render, clock_rate, clock, room) = made.map_err(failed("set up sound output"))?;
            Ok(Stream {
                id,
                client,
                render,
                clock,
                clock_rate: clock_rate.max(1),
                ready,
                room,
                channels,
                started: false,
                written: 0,
            })
        }
    }

    fn write(&mut self, interleaved: &[f32]) -> Result<()> {
        let each = self.channels as usize;
        let mut rest = interleaved;
        while rest.len() >= each {
            // SAFETY: the client is set up. The buffer it gives holds the
            // frames asked for, and is given back filled.
            unsafe {
                let queued = self.client.GetCurrentPadding().map_err(failed("queued"))?;
                let free = self.room.saturating_sub(queued);
                if free == 0 {
                    // Full: it plays without gaps from here.
                    if !self.started {
                        self.client.Start().map_err(failed("start"))?;
                        self.started = true;
                    }
                    if WaitForSingleObject(self.ready.0, STUCK_MS) != WAIT_OBJECT_0 {
                        return Err(Error::Audio("the output takes no more sound".into()));
                    }
                    continue;
                }
                let frames = (rest.len() / each).min(free as usize);
                let (now, later) = rest.split_at(frames * each);
                let to = self
                    .render
                    .GetBuffer(frames as u32)
                    .map_err(failed("buffer"))?;
                std::ptr::copy_nonoverlapping(now.as_ptr(), to.cast::<f32>(), now.len());
                self.render
                    .ReleaseBuffer(frames as u32, 0)
                    .map_err(failed("buffer"))?;
                self.written += frames as u64;
                rest = later;
            }
        }
        Ok(())
    }

    fn delay(&self) -> f64 {
        let mut played = 0;
        // SAFETY: a place for the position.
        let known = unsafe { self.clock.GetPosition(&mut played, None) }.is_ok();
        let played = if known {
            played as f64 / self.clock_rate as f64
        } else {
            0.0
        };
        (self.written as f64 / f64::from(RATE) - played).max(0.0)
    }

    fn flush(&mut self) -> Result<()> {
        // SAFETY: the client is set up; it is emptied while stopped.
        unsafe {
            self.client.Stop().map_err(failed("stop"))?;
            self.client.Reset().map_err(failed("empty"))?;
        }
        self.started = false;
        self.written = 0;
        Ok(())
    }
}

/// How many channels the output's speakers are set up for in Windows, of the
/// ways this sends sound: 7.1, 5.1 or stereo, and where they are. Windows
/// spreads stereo itself over any other.
fn speakers(client: &IAudioClient) -> Result<(u32, u32)> {
    // SAFETY: the format is COM's, read whole as its size says and freed.
    unsafe {
        let format = client.GetMixFormat().map_err(failed("output's format"))?;
        let plain = format.read_unaligned();
        let mask = if u32::from(plain.wFormatTag) == WAVE_FORMAT_EXTENSIBLE {
            format
                .cast::<WAVEFORMATEXTENSIBLE>()
                .read_unaligned()
                .dwChannelMask
        } else {
            0
        };
        CoTaskMemFree(Some(format.cast_const().cast()));
        Ok(sent(plain.nChannels, mask))
    }
}

fn sent(channels: u16, mask: u32) -> (u32, u32) {
    match (channels, mask) {
        (8.., _) => (8, SURROUND_7_1),
        // With the surrounds at the sides or at the back.
        (6 | 7, 0x60f) => (6, 0x60f),
        (6 | 7, _) => (6, SURROUND_5_1),
        _ => (2, STEREO),
    }
}

fn format(channels: u32, mask: u32) -> WAVEFORMATEXTENSIBLE {
    let frame = channels as u16 * 4;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * u32::from(frame),
            nBlockAlign: frame,
            wBitsPerSample: 32,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: 32,
        },
        dwChannelMask: mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surround_goes_to_speakers_set_up_for_it() {
        assert_eq!(sent(2, 0x3), (2, STEREO));
        assert_eq!(sent(4, 0x33), (2, STEREO), "Windows spreads it");
        assert_eq!(sent(6, 0x3f), (6, SURROUND_5_1));
        assert_eq!(sent(6, 0x60f), (6, 0x60f), "surrounds at the sides");
        assert_eq!(sent(8, 0x63f), (8, SURROUND_7_1));
    }

    #[test]
    fn silence_plays_in_real_time_on_any_output() {
        let mut w = Wasapi::open(None, 40).unwrap();
        let channels = w.channels() as usize;
        let started = Instant::now();
        // Half a second.
        for _ in 0..50 {
            w.write(&vec![0.0; 480 * channels]).unwrap();
        }
        let (took, delay) = (started.elapsed().as_secs_f64(), w.delay());
        println!("{}: {took:.3} s, {delay:.3} s to go", w.name());
        assert!((0.3..0.8).contains(&took), "{took}");
        assert!((0.0..0.2).contains(&delay), "{delay}");
        w.flush();
        assert!(w.delay() < 0.001);
    }

    #[test]
    fn an_output_that_is_not_connected_leaves_the_default_one() {
        let w = Wasapi::open(Some("no such output"), 40).unwrap();
        let default = Wasapi::open(None, 40).unwrap();
        let id = |w: &Wasapi| w.stream.as_ref().map(|s| s.id.clone());
        assert_eq!(id(&w), id(&default));
    }

    #[test]
    fn outputs_have_ids_and_names() {
        for (id, name) in list().unwrap() {
            assert!(!id.is_empty() && !name.trim().is_empty());
        }
    }
}
