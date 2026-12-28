//! What the driver's admission check lets through, and what a stream it
//! refuses is told: how low a height has to be declared, whether a primer
//! covers it, and who holds the decoder.

/// Heights are lowered in steps the driver keeps without rounding up.
pub(crate) const HEIGHT_STEP: u32 = 32;
/// The smallest declared OUTPUT height worth trying: below this the
/// bitstream buffers get too small for large streams' packets.
pub(crate) const MIN_DECLARED_HEIGHT: u32 = 512;
/// What the admission check takes for one session, whatever else is open
/// (8192x4320, measured on the Frame).
pub(crate) const MAX_SESSION_MACROBLOCKS: u64 = 138_240;
/// What it takes for the new session's macroblocks times the sessions open.
pub(crate) const MAX_CORE_MACROBLOCKS: u64 = 261_120;

/// 16x16 macroblocks in a frame, as the driver's admission check counts them.
pub(crate) fn macroblocks(width: u32, height: u32) -> u64 {
    width.div_ceil(16) as u64 * height.div_ceil(16) as u64
}

/// The largest height, a multiple of [`HEIGHT_STEP`] below `height` and at
/// least `min_height`, for which `fits` holds. `fits` is assumed monotonic
/// (if a height fits, every smaller one does too); it is called O(log n)
/// times. `None` when not even `min_height` fits.
pub(crate) fn capped_height(
    height: u32,
    min_height: u32,
    mut fits: impl FnMut(u32) -> bool,
) -> Option<u32> {
    let lo_steps = min_height.div_ceil(HEIGHT_STEP).max(1);
    // Strictly below `height`: the full height already failed.
    let hi_steps = height.saturating_sub(1) / HEIGHT_STEP;
    if hi_steps < lo_steps || !fits(lo_steps * HEIGHT_STEP) {
        return None;
    }
    let (mut good, mut bad) = (lo_steps, hi_steps + 1);
    while bad - good > 1 {
        let mid = good + (bad - good) / 2;
        if fits(mid * HEIGHT_STEP) {
            good = mid;
        } else {
            bad = mid;
        }
    }
    Some(good * HEIGHT_STEP)
}

/// Whether a primer of size `primer` can stand in for a stream of size
/// `stream`: same width, the same height once aligned to 64-line coding tree
/// blocks (so CAPTURE and internal buffers are identical), and fewer
/// macroblocks (so it passes the admission check where the stream fails).
pub(crate) fn primer_matches(stream: (u32, u32), primer: (u32, u32)) -> bool {
    stream.0 == primer.0
        && stream.1.next_multiple_of(64) == primer.1.next_multiple_of(64)
        && macroblocks(primer.0, primer.1) < macroblocks(stream.0, stream.1)
}

/// Whether the admission check takes a stream beside `others` other sessions:
/// as it is or, when it has a `primer`, at the largest aligned height up to
/// the primer's.
pub(crate) fn fits_beside(stream: (u32, u32), primer: Option<(u32, u32)>, others: u64) -> bool {
    let admits = |w, h| {
        let mb = macroblocks(w, h);
        mb <= MAX_SESSION_MACROBLOCKS && (others + 1) * mb <= MAX_CORE_MACROBLOCKS
    };
    admits(stream.0, stream.1)
        || primer.is_some_and(|p| admits(p.0, p.1 / HEIGHT_STEP * HEIGHT_STEP))
}

/// A program with sessions open on the driver, and on which of its devices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Holder {
    pub name: String,
    pub decoder: u64,
    pub encoder: u64,
    /// Of `decoder`, those held by helper processes of Steam's browser
    /// ([`browser_helper`]), which Steam starts again when they end.
    pub browser: u64,
}

impl Holder {
    fn sessions(&self) -> u64 {
        self.decoder + self.encoder
    }
}

/// Whether a process called `name`, run as `cmdline` (`/proc/<pid>/cmdline`,
/// arguments ending in NULs), is a helper process of Steam's browser: a
/// Chromium child (`--type=gpu-process`, `--type=utility` …), whose GPU
/// process decodes the videos in Steam's menus. Steam starts one that ends
/// again. Never the browser's main process (no `--type=`), which is Steam's
/// whole window.
pub(crate) fn browser_helper(name: &str, cmdline: &[u8]) -> bool {
    name == "steamwebhelper"
        && cmdline
            .split(|&b| b == 0)
            .skip(1)
            .any(|arg| arg.starts_with(b"--type="))
}

/// The error for a stream of size `stream` the admission check refuses,
/// `admitted` being the largest height it takes at that width beside the
/// `holders`' sessions, if any.
pub(crate) fn refused(
    stream: (u32, u32),
    ten_bit: bool,
    admitted: Option<u32>,
    primer: Option<(u32, u32)>,
    holders: &[Holder],
) -> crate::Error {
    let (w, h) = stream;
    let depth = if ten_bit { " 10-bit" } else { "" };
    if macroblocks(w, h) > MAX_SESSION_MACROBLOCKS {
        return crate::Error::HardwareTooBig(format!(
            "{w}x{h}{depth}, even with nothing else open"
        ));
    }
    let names = holders
        .iter()
        .map(|p| match p.sessions() {
            1 => p.name.clone(),
            n => format!("{} x{n}", p.name),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let message = match (names.is_empty(), admitted) {
        (true, Some(c)) => {
            format!("other video sessions leave room for {w}x{c}, not {w}x{h}{depth}")
        }
        (true, None) => "no room for another video session".into(),
        (false, Some(c)) => {
            format!("held by {names}, leaving room for {w}x{c}, not {w}x{h}{depth}")
        }
        (false, None) => format!("held by {names}, leaving no room for another video session"),
    };
    let sessions: u64 = holders.iter().map(Holder::sessions).sum();
    let steam_encoder: u64 = holders
        .iter()
        .filter(|p| p.name == "steam")
        .map(|p| p.encoder)
        .sum();
    let browser: u64 = holders.iter().map(|p| p.browser).sum();
    crate::Error::HardwareBusy(
        message,
        crate::SessionHolders {
            programs: holders.iter().map(|p| p.name.clone()).collect(),
            recording_blocks: steam_encoder > 0
                && fits_beside(stream, primer, sessions - steam_encoder),
            nobody_else: false,
            browser_blocks: browser > 0 && fits_beside(stream, primer, sessions - browser),
        },
    )
}

/// The error for a driver without the memory to start: as busy, with who
/// holds it. The admission check can let a session in beside Steam's browser
/// that there are no buffers left for. With nobody on it, it refused for
/// another reason, such as firmware that crashed.
pub(crate) fn out_of_memory(
    e: crate::Error,
    holders: impl FnOnce() -> crate::SessionHolders,
) -> crate::Error {
    match e {
        crate::Error::HardwareMemory(said) => {
            let holders = holders();
            crate::Error::HardwareBusy(
                said,
                crate::SessionHolders {
                    nobody_else: holders.programs.is_empty(),
                    ..holders
                },
            )
        }
        e => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v4l2::bitstream::Codec;

    /// The iris driver's check: every open instance counts with the new
    /// session's macroblocks, and one session has a limit of its own.
    fn iris_admits(instances: u64, width: u32) -> impl Fn(u32) -> bool {
        move |h| {
            let mb = macroblocks(width, h);
            mb <= MAX_SESSION_MACROBLOCKS && instances * mb <= MAX_CORE_MACROBLOCKS
        }
    }

    fn holder(name: &str, decoder: u64, encoder: u64) -> Holder {
        Holder {
            name: name.into(),
            decoder,
            encoder,
            browser: 0,
        }
    }

    fn browser_holder(decoder: u64, helper_sessions: u64) -> Holder {
        Holder {
            name: "steamwebhelper".into(),
            decoder,
            encoder: 0,
            browser: helper_sessions,
        }
    }

    /// `refused`'s text and who it found, panicking if it says too big.
    fn busy(e: crate::Error) -> (String, crate::SessionHolders) {
        let text = e.to_string();
        match e {
            crate::Error::HardwareBusy(_, holders) => (text, holders),
            e => panic!("not busy: {e}"),
        }
    }

    #[test]
    fn a_driver_without_memory_to_start_says_who_holds_it() {
        let browser = || crate::SessionHolders {
            programs: vec!["steamwebhelper".into()],
            browser_blocks: true,
            ..Default::default()
        };
        let memory = || crate::Error::HardwareMemory("STREAMON output".into());
        let (text, holders) = busy(out_of_memory(memory(), browser));
        assert!(text.contains("STREAMON output") && holders.browser_blocks);
        assert!(!holders.nobody_else);
        // Nobody does: it isn't busy, and may start when tried again.
        let (_, holders) = busy(out_of_memory(memory(), Default::default));
        assert!(holders.nobody_else);
        // Another reason stays as it is.
        let refused = crate::Error::Unsupported("no such format".into());
        assert!(matches!(
            out_of_memory(refused, browser),
            crate::Error::Unsupported(_)
        ));
    }

    #[test]
    fn the_model_matches_what_the_frame_admits() {
        // Tallest admitted by other sessions open (0 to 3), measured with
        // S_FMT and REQBUFS on OUTPUT.
        let measured: [(u32, [u32; 4]); 5] = [
            (8192, [4320, 4064, 2720, 2016]),
            (7680, [4608, 4352, 2880, 2176]),
            (7200, [4896, 4640, 3072, 2304]),
            (6144, [5760, 5440, 3616, 2720]),
            (5760, [6144, 5792, 3840, 2880]),
        ];
        for (width, tallest) in measured {
            for (others, want) in tallest.into_iter().enumerate() {
                let fits = iris_admits(others as u64 + 1, width);
                assert_eq!(
                    capped_height(8192, 512, fits),
                    Some(want),
                    "{width} wide beside {others}"
                );
            }
        }
    }

    #[test]
    fn caps_height_like_the_frame_needs() {
        // 8192x4096 with Steam's vrlink open: 2 x 131072 > 261120.
        assert!(!iris_admits(2, 8192)(4096));
        let mut calls = 0;
        let fits = iris_admits(2, 8192);
        let h = capped_height(4096, 512, |c| {
            calls += 1;
            fits(c)
        });
        // 4080 would fit the macroblock budget but is not 32-aligned (the
        // driver rounds it up to 4096); 4064 is the answer measured on the
        // headset.
        assert_eq!(h, Some(4064));
        assert!(calls <= 8, "{calls} probes");
        // Three instances.
        assert_eq!(capped_height(4096, 512, iris_admits(3, 8192)), Some(2720));
        // Nothing small enough.
        assert_eq!(capped_height(4096, 512, |_| false), None);
        // Everything fits: the largest aligned height strictly below.
        assert_eq!(capped_height(4096, 512, |_| true), Some(4064));
        assert_eq!(capped_height(4100, 512, |_| true), Some(4096));
        // Floor above the stream: nothing to try.
        assert_eq!(capped_height(300, 512, |_| true), None);
        assert_eq!(capped_height(1080, 1080, |_| true), None);
    }

    #[test]
    fn a_refused_stream_says_how_much_room_was_left() {
        // 10-bit 8K gets no primer: beside one other session it is refused.
        let admitted = capped_height(4096, 512, iris_admits(2, 8192));
        assert_eq!(
            refused((8192, 4096), true, admitted, None, &[]).to_string(),
            "hardware decoder busy: other video sessions leave room for 8192x4064, \
             not 8192x4096 10-bit"
        );
        assert!(iris_admits(2, 7680)(4320) && iris_admits(2, 5760)(5760));
        assert_eq!(
            refused((8192, 4096), false, None, None, &[]).to_string(),
            "hardware decoder busy: no room for another video session"
        );
    }

    #[test]
    fn a_refused_stream_names_who_holds_the_driver() {
        let holders = [holder("steam", 0, 1), holder("steamwebhelper", 2, 0)];
        let admitted = capped_height(4096, 512, iris_admits(4, 8192));
        let (text, found) = busy(refused((8192, 4096), true, admitted, None, &holders));
        assert_eq!(
            text,
            "hardware decoder busy: held by steam, steamwebhelper x2, leaving room for \
             8192x2016, not 8192x4096 10-bit"
        );
        assert_eq!(found.programs, ["steam", "steamwebhelper"]);
        let (text, _) = busy(refused((8192, 4096), true, None, None, &holders));
        assert_eq!(
            text,
            "hardware decoder busy: held by steam, steamwebhelper x2, leaving no room for \
             another video session"
        );
    }

    #[test]
    fn too_big_is_not_busy_whoever_is_open() {
        // Measured on the Frame with nothing else open: 8192x4320 is the
        // largest 8192-wide stream it takes, and 6K top-bottom is refused.
        assert!(iris_admits(1, 8192)(4320) && !iris_admits(1, 8192)(4352));
        assert!(!iris_admits(1, 6144)(6144) && iris_admits(1, 5760)(5760));
        assert!(!primer_matches((6144, 6144), (8192, 4080)));
        let holders = [holder("steam", 0, 1)];
        for (stream, text) in [
            (
                (6144, 6144),
                "too big for the hardware decoder: 6144x6144, even with nothing else open",
            ),
            (
                (8192, 8192),
                "too big for the hardware decoder: 8192x8192, even with nothing else open",
            ),
            (
                (8192, 4352),
                "too big for the hardware decoder: 8192x4352, even with nothing else open",
            ),
        ] {
            let e = refused(stream, false, Some(2016), None, &holders);
            assert!(matches!(e, crate::Error::HardwareTooBig(_)), "{e}");
            assert_eq!(e.to_string(), text);
        }
        assert!(matches!(
            refused((8192, 4320), false, Some(4064), None, &holders),
            crate::Error::HardwareBusy(..)
        ));
    }

    #[test]
    fn recording_only_blocks_what_would_fit_without_it() {
        let blocks = |stream, ten_bit, primer, holders: &[Holder]| {
            busy(refused(stream, ten_bit, None, primer, holders))
                .1
                .recording_blocks
        };
        let recording = holder("steam", 0, 1);
        // Measured on the Frame: these went to hardware when it was turned off.
        assert!(blocks(
            (8192, 4096),
            true,
            None,
            std::slice::from_ref(&recording)
        ));
        assert!(blocks(
            (8192, 4320),
            false,
            None,
            std::slice::from_ref(&recording)
        ));
        // Still refused beside two more sessions once it stops.
        let browser = holder("steamwebhelper", 2, 0);
        assert!(!blocks(
            (8192, 4096),
            true,
            None,
            &[recording.clone(), browser.clone()]
        ));
        // The primer fits beside one more; beside two it doesn't.
        let primer = Some((8192, 4080));
        let one = holder("steamwebhelper", 1, 0);
        assert!(blocks(
            (8192, 4096),
            false,
            primer,
            &[recording.clone(), one.clone()]
        ));
        assert!(!blocks(
            (8192, 4096),
            false,
            primer,
            &[recording.clone(), browser.clone()]
        ));
        // Not Steam's recording: others on the encoder, Steam on the decoder.
        assert!(!blocks((8192, 4096), true, None, &[holder("obs", 0, 1)]));
        assert!(!blocks((8192, 4096), true, None, &[holder("steam", 1, 0)]));
    }

    #[test]
    fn fits_beside_follows_the_driver_and_the_primer() {
        let primer = Some((8192, 4080));
        assert!(fits_beside((8192, 4096), None, 0));
        assert!(!fits_beside((8192, 4096), None, 1));
        assert!(fits_beside((8192, 4096), primer, 1));
        assert!(!fits_beside((8192, 4096), primer, 2));
        assert!(fits_beside((7680, 4320), None, 1));
        assert!(!fits_beside((7680, 4320), None, 2));
        assert!(fits_beside((8192, 4320), None, 0));
        assert!(!fits_beside((8192, 4352), None, 0));
    }

    #[test]
    fn steam_browser_only_counts_helper_processes_and_what_fits_without_them() {
        assert!(browser_helper(
            "steamwebhelper",
            b"/home/gamer/.local/share/Steam/ubuntu12_64/steamwebhelper\0--type=gpu-process\0"
        ));
        assert!(browser_helper(
            "steamwebhelper",
            b"steamwebhelper\0--no-sandbox\0--type=utility\0"
        ));
        // Never the browser's main process, nor another program with `--type=`.
        assert!(!browser_helper(
            "steamwebhelper",
            b"/home/gamer/.local/share/Steam/ubuntu12_64/steamwebhelper\0--lang=en_US\0"
        ));
        assert!(!browser_helper("steam", b"steam\0--type=gpu-process\0"));
        assert!(!browser_helper(
            "chromium",
            b"chromium\0--type=gpu-process\0"
        ));

        let blocks = |stream, ten_bit, primer, holders: &[Holder]| {
            busy(refused(stream, ten_bit, None, primer, holders))
                .1
                .browser_blocks
        };
        let recording = holder("steam", 0, 1);
        // Helper alone blocks 8K 10-bit; freeing it leaves nothing open.
        assert!(blocks((8192, 4096), true, None, &[browser_holder(2, 2)]));
        // Main browser process (not a `--type=` helper): never ended.
        assert!(!blocks((8192, 4096), true, None, &[browser_holder(1, 0)]));
        // Recording + helper: 8192x4096 10-bit still fails beside recording,
        // while 8192x4096 8-bit (primer) and 7680x4320 fit once the helper ends.
        let both = [recording, browser_holder(1, 1)];
        assert!(!blocks((8192, 4096), true, None, &both));
        assert!(blocks((8192, 4096), false, Some((8192, 4080)), &both));
        assert!(blocks((7680, 4320), true, None, &both));
    }

    #[test]
    fn capped_height_results_are_aligned_and_admitted() {
        for inst in 2..6 {
            for &(w, h) in &[(8192u32, 4096u32), (7680, 3840), (5760, 2880), (8192, 8192)] {
                let fits = iris_admits(inst, w);
                if let Some(c) = capped_height(h, 512, &fits) {
                    assert_eq!(c % HEIGHT_STEP, 0);
                    assert!(c < h && fits(c));
                    assert!(c + HEIGHT_STEP >= h || !fits(c + HEIGHT_STEP));
                }
            }
        }
    }

    #[test]
    fn primer_only_for_streams_with_its_buffers() {
        let primer = Codec::Hevc.primer().unwrap().1;
        assert_eq!(primer, (8192, 4080));
        assert!(primer_matches((8192, 4096), primer));
        assert!(primer_matches((8192, 4088), primer));
        // Smaller than the primer: the primer would not help.
        assert!(!primer_matches((8192, 4080), primer));
        assert!(!primer_matches((8192, 4064), primer));
        // Other sizes need other buffers.
        assert!(!primer_matches((8192, 4320), primer));
        assert!(!primer_matches((7680, 4096), primer));
        assert!(!primer_matches((8192, 8192), primer));
        assert!(Codec::H264.primer().is_none());
    }
}
