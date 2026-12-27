//! The outputs the headset can play sound through, as PipeWire names them,
//! or a PC, as Windows does.

use fp_core::sync::lock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How often the outputs are looked up while they are listed.
const EVERY: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioOutput {
    /// PipeWire's name for it, or Windows's ID, the same each time it
    /// connects.
    pub name: String,
    /// What it is called. Two of the same model are numbered.
    pub description: String,
}

/// The outputs connected, as last looked up.
#[derive(Default)]
pub struct AudioOutputs {
    /// None until a lookup has answered.
    found: Arc<Mutex<Option<Vec<AudioOutput>>>>,
    looking: Option<JoinHandle<()>>,
    looked: Option<Instant>,
}

impl AudioOutputs {
    /// Always `outputs`, for the preview.
    pub fn fixed(outputs: Vec<AudioOutput>) -> AudioOutputs {
        AudioOutputs {
            found: Arc::new(Mutex::new(Some(numbered(outputs)))),
            looking: None,
            // Not looked up again for a day.
            looked: Some(Instant::now() + Duration::from_secs(86_400)),
        }
    }

    /// Looks them up again when the last time is a while ago. Call it on
    /// each repaint while they are listed.
    pub fn refresh(&mut self) {
        let busy = self.looking.as_ref().is_some_and(|l| !l.is_finished());
        if busy || self.looked.is_some_and(|at| at.elapsed() < EVERY) {
            return;
        }
        self.looked = Some(Instant::now());
        let found = self.found.clone();
        self.looking = std::thread::Builder::new()
            .name("audio-outputs".into())
            .spawn(move || match look_up() {
                Ok(outputs) => *lock(&found) = Some(outputs),
                Err(e) => log::debug!("audio outputs: {e}"),
            })
            .ok();
    }

    pub fn list(&self) -> Option<Vec<AudioOutput>> {
        lock(&self.found).clone()
    }
}

/// Asks Windows.
#[cfg(windows)]
fn look_up() -> Result<Vec<AudioOutput>, String> {
    let outputs = fp_media::audio::output::list().map_err(|e| e.to_string())?;
    let output = |(name, description)| AudioOutput { name, description };
    Ok(numbered(outputs.into_iter().map(output).collect()))
}

/// Asks SteamOS's `pactl`.
#[cfg(not(windows))]
fn look_up() -> Result<Vec<AudioOutput>, String> {
    // The library path is the launcher's, for our own libraries.
    let out = std::process::Command::new("pactl")
        .args(["--format=json", "list", "sinks"])
        .env_remove("LD_LIBRARY_PATH")
        .env_remove("LD_PRELOAD")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("pactl: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    parse(&out.stdout)
}

#[cfg_attr(windows, allow(dead_code))]
fn parse(json: &[u8]) -> Result<Vec<AudioOutput>, String> {
    let mut outputs: Vec<AudioOutput> = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    // SteamOS's spatial filter, an output of its own for each stream that
    // plays through it.
    outputs.retain(|o| !o.name.contains(".spatialize_filter_chain"));
    for o in &mut outputs {
        if o.description.trim().is_empty() {
            o.description.clone_from(&o.name);
        }
    }
    Ok(numbered(outputs))
}

/// Tells outputs with the same description apart: "Headset", "Headset (2)".
fn numbered(mut outputs: Vec<AudioOutput>) -> Vec<AudioOutput> {
    let mut seen = HashMap::new();
    for o in &mut outputs {
        let n = seen.entry(o.description.clone()).or_insert(0);
        *n += 1;
        if *n > 1 {
            o.description = format!("{} ({n})", o.description);
        }
    }
    outputs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pactls_answer_gives_each_outputs_name_and_description() {
        // From a Steam Frame (SteamOS 0.5.12), shortened, and headphones.
        let json = br#"[{"index":128,"state":"SUSPENDED",
            "name":"alsa_loopback_device.stereo.alsa_output.platform-sound.HiFi__Speaker__sink",
            "description":"Built-in Audio Playback","driver":"PipeWire","mute":false,
            "balance":0.00,"properties":{"media.class":"Audio/Sink"},"ports":[]},
            {"index":140,"name":"bluez_output.00:11:22:33:44:55","description":"Headphones"},
            {"index":141,"name":"usb","description":"USB Headset"},
            {"index":142,"name":"usb.2","description":"USB Headset"},
            {"index":143,"name":"unnamed","description":" "},
            {"index":4713,
            "name":"alsa_playback.frameplayerx.4704.spatialize_filter_chain.capture",
            "description":"alsa_playback.frameplayerx.4704.spatialize_filter_chain"}]"#;
        let found = parse(json).unwrap();
        let shown: Vec<_> = found
            .iter()
            .map(|o| (o.name.as_str(), o.description.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (
                    "alsa_loopback_device.stereo.alsa_output.platform-sound.HiFi__Speaker__sink",
                    "Built-in Audio Playback"
                ),
                ("bluez_output.00:11:22:33:44:55", "Headphones"),
                ("usb", "USB Headset"),
                ("usb.2", "USB Headset (2)"),
                ("unnamed", "unnamed"),
            ]
        );
        assert!(parse(b"Connection refused").is_err());
        assert!(parse(b"[]").unwrap().is_empty());
    }
}
