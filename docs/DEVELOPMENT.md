# Developing FramePlayerX

How to build, test and release FramePlayerX, and how the code fits together.
Before you open a pull request, read [Contributing](../CONTRIBUTING.md). For
using the app, see the [user guide](USER-GUIDE.md).

- **Start**: [Build and test](#build-and-test),
  [Repository layout](#repository-layout), [Code style](#code-style),
  [Translations](#translations)
- **Run it**: [Running without a headset](#running-without-a-headset),
  [On the headset](#on-the-headset),
  [Measuring performance](#measuring-performance)
- **How it works**: [The app](#the-app), [Video](#video),
  [Sound and subtitles](#sound-and-subtitles),
  [Sources and library](#sources-and-library),
  [Steam Frame notes](#steam-frame-notes)
- **Extend it**: [Making an add-on](#making-an-add-on), which needs none of the
  above
- **Ship it**: [Releasing](#releasing),
  [Website and crash reports](#website-and-crash-reports),
  [Artwork](#artwork)

## Build and test

### Requirements

- **Linux** (Ubuntu or Debian), or **Windows with Ubuntu under WSL2**. The
  [PC version](#the-pc-version) is developed on Windows itself.
- **Rust** through rustup, which installs the version in `rust-toolchain.toml`
  with clippy, rustfmt and the ARM64 target.
- **The tools in `tools/requirements.txt`**, from a virtualenv (the file says
  how): zig and cargo-zigbuild for builds for the Frame and of the Mac's
  installer, cargo-xwin for the PC version's packages for Windows, meson for
  dav1d and libass, and git-cliff for releases.
- **For FFmpeg and libass**: ninja, nasm, pkg-config and a C++ compiler.
- **For the depth model of Show in 3D**, which only the packages need: ninja and
  cmake.

On Ubuntu, `tools/local-xr.sh setup` installs what FFmpeg needs with apt,
builds FFmpeg, and installs Monado to
[run the app without a headset](#running-without-a-headset).

### Build and check

```bash
tools/build-ffmpeg.sh x86_64 aarch64      # FFmpeg 7.1, dav1d and libass, into third_party/
export LD_LIBRARY_PATH=$PWD/third_party/ffmpeg/x86_64/lib
cargo test --workspace                    # GPU tests use any Vulkan device (lavapipe is fine)
cargo clippy --workspace --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
(cd tools/frame-desktop-install && python3 -m unittest)   # the Desktop Mode installer
shellcheck packaging/*.sh tools/*.sh tools/frame-desktop-install/*.sh
```

CI runs the same checks, and lint and tests on Windows as well for
[the PC version](#the-pc-version). Under WSL, keep the build off the Windows
drive with `export CARGO_TARGET_DIR=~/.cache/frameplayerx-target`, as
`tools/local-xr.sh` does.

Two tests are ignored unless asked for, as they touch things outside the
checkout:

```bash
cargo test -p frameplayerx ime:: -- --include-ignored         # types with the real input methods; Anthy remembers words in ~/.anthy
cargo test -p frameplayerx clipboard:: -- --include-ignored   # replaces what was copied; under WSL, on the Windows clipboard
```

### The PC version

**For Linux**, any build for `x86_64` is the PC version, unless
`FRAMEPLAYERX_HEADSET=1` is set. Then it stands in for the Frame's
(`fp_core::on_a_pc()`), as in `tools/local-xr.sh`, `tools/ui-preview.sh` and CI's
tests. `tools/package-linux.sh` makes its zip, into `dist/`, with zig as for the
Frame.

**For Windows** it needs Visual Studio's C++ build tools, Python 3 and Git Bash,
and for the setup program [Inno Setup](https://jrsoftware.org/isinfo.php) 6.7.
FFmpeg's DLLs, and the depth model for the packages, are cross-compiled on Linux
or in WSL, with MinGW-w64 (`apt install mingw-w64`) and the tools above:

```bash
tools/build-ffmpeg.sh x86_64-windows      # on Linux: into third_party/ffmpeg/x86_64-windows
tools/build-depth.sh x86_64-windows       # likewise, into third_party/depth/x86_64-windows
```

Then, in Git Bash:

```bash
export PATH="$PWD/third_party/ffmpeg/x86_64-windows/lib:$PATH"
cargo test --workspace --exclude frame-probe --exclude frameplayerx-install
cargo clippy --workspace --exclude frame-probe --all-targets
cargo run --release -p frameplayerx       # with SteamVR as the OpenXR runtime
tools/package-windows.sh                  # the zip and the setup program, into dist/
```

Releases are compiled on Linux, where the compiler takes half the time.
`tools/package-windows.sh` makes the zip there too, with `apt install clang llvm`
and cargo-xwin. That downloads Visual C++'s and Windows' libraries from Microsoft
the first time, and using it accepts
[Microsoft's licence](https://go.microsoft.com/fwlink/?LinkId=2086102) for them.
On few cores that takes minutes with the published cargo-xwin, and far less with
one from `tools/build-cargo-xwin.sh`. The setup program needs Windows:
`tools/windows-setup.sh <zip>` makes it from the zip.

`frame-probe` only runs on a Frame. What only the PC version does is in
`crates/frameplayerx/src/platform/pc/`, with each system's part beside it in
`win/` and `linux/`, `fp-media`'s `gpu.rs`, `vulkan.rs` and, for Windows,
`d3d11.rs` (hardware decoding) and `audio/wasapi.rs` (sound).

- **Decoding with Vulkan**: H.264, HEVC and AV1 on NVIDIA GPUs, and on Linux on
  AMD's as well. FFmpeg decodes on the renderer's own device, and the scene
  shader samples the images it decoded into, with nothing copied. The driver
  needs `VK_KHR_unified_image_layouts`, so that a picture can be drawn while
  others are decoded from it. Mesa has it for RX 7000 and newer, from 25.3. The
  two eyes of 3D films and Dolby Vision without a base are copied once on the
  GPU, into planes of the renderer's own.
- **Decoding with Direct3D 11**, on Windows: VP9, MPEG-2, VC-1, other makers'
  GPUs, and what NVIDIA's drivers get wrong with Vulkan: AV1 in eight tiles or
  more
  ([Mozilla bug 2084563](https://bugzilla.mozilla.org/show_bug.cgi?id=2084563))
  and H.264 on the RTX 50 series
  ([2105037](https://bugzilla.mozilla.org/show_bug.cgi?id=2105037)). A picture
  is copied on the GPU into two shared textures, one for its brightness and one
  for its colours, and Vulkan draws those. One texture for both doesn't work:
  NVIDIA's Vulkan driver looks for the colours in another place than Direct3D
  puts them.
- **FFmpeg's Vulkan decoders** are patched (`tools/ffmpeg-vulkan.patch`, which
  says what for). After changing the patch or FFmpeg, run `cargo test -p
  fp-render --test decoding`, which compares every picture with software's.
- **In software**: on Linux, whatever Vulkan doesn't take. On Windows, WMV 9
  (WMV3), which Direct3D garbles in some files. On both, interlaced video, which
  is deinterlaced in memory.
- **The graphics chip**: SteamVR picks one itself and has no setting for it.
  - On Linux `linux/chips.rs` starts it with only the picked chip's Vulkan
    driver (`VK_DRIVER_FILES`). Steam can't pass that on, so SteamVR's
    `vrstartup.sh` is run directly. It then has Steam start its compositor, over
    the session bus, and must be told the name Steam goes by there
    (`SRT_LAUNCHER_SERVICE_ALONGSIDE_STEAM`), which is another each time.
  - On Windows `vrserver.exe` asks for the fastest one when a headset connects.
    `win/chips.rs` has Windows overrule that with its own choice for a program,
    the one under **Settings › System › Display › Graphics**. It is put back when
    the player ends, or at its next start after a crash
    (`graphics-choices.json` in the library's folder has what was there).
    Windows knows only a fast chip and one that saves power, and ignores its
    newer way of naming a certain one (`SpecificAdapter`) for such requests.
- **Text**: a message `id-pc` in the `.ftl` files takes the place of `id`, for
  those that speak of the headset, SteamOS or microSD cards.

### OpenSubtitles key

**Find subtitles** needs an OpenSubtitles consumer key. For local builds, save
it as plain text in `opensubtitles.key` at the root of your checkout (Git
ignores `*.key`). `tools/build-frame.sh` and `tools/package.sh` pick it up.
`FP_OPENSUBTITLES_API_KEY`, if set, wins. For a desktop run:

```bash
export FP_OPENSUBTITLES_API_KEY="$(<opensubtitles.key)"
cargo run -p frameplayerx
```

## Repository layout

| Crate | Purpose |
|---|---|
| `frameplayerx` | The app: the XR loop, the interface, and wiring everything together |
| `fp-core` | Shared types: formats and their detection, view settings, the source contract, data folders |
| `fp-media` | Demuxing, decoding in hardware and software, the A/V clock, audio output, subtitles, thumbnails |
| `fp-ffmpeg-sys` | Bindings to the bundled FFmpeg 7.1, per architecture (`tools/gen-ffmpeg-bindings.sh`) |
| `fp-render` | The Vulkan renderer: the projection shader for every format, HDR, the cinemas, egui panels |
| `fp-xr` | OpenXR: the session and swapchains, controller input, passthrough |
| `fp-xr-loader` | Finds the active OpenXR runtime and loads it directly (shared with `frame-probe`) |
| `fp-library` | The SQLite database: folder scanning, the metadata and thumbnail worker, search, watch history |
| `fp-sources` | Sources: local folders, HTTP, WebDAV, DLNA, SMB, SFTP, NFS, DeoVR and HereSphere feeds, Jellyfin, Emby, Plex and add-ons |
| `fp-haptics` | Funscripts, the sync engine, and TCode, Buttplug and Handy devices |
| `fp-remote` | The DeoVR remote API, the phone web remote, and the DLNA receiver other devices cast to |
| `fp-updater` | Signed update manifests, download, install and rollback; the `fp-release` maintainer tool |
| `frameplayerx-install` | The headset installer, run on a PC: pairs with the headset and installs over SSH |
| `frame-probe` | Reports what a Steam Frame offers a native app (see [The platform probe](#the-platform-probe)) |

| Folder | What's in it |
|---|---|
| `assets/` | The logo, the Steam library artwork made from it, and the README's pictures and buttons |
| `docs/` | The user guide and this one, which the [website](#the-website) shows too, and the example [add-ons](#making-an-add-on) |
| `packaging/` | What goes in the release zip besides the binary: the launcher, a README and the licences |
| `site/` | The [website](#the-website) at frameplayerx.org.uk |
| `tools/` | Build, package, preview and test scripts |
| `tools/depth3d/` | What `tools/build-depth.sh` builds the depth model of Show in 3D from |
| `tools/crash-relay/` | The Cloudflare Worker behind the [website](#the-website) and [crash reports](#crash-reports), and the website's build script |
| `tools/frame-desktop-install/` | The Desktop Mode installer (see its [README](../tools/frame-desktop-install/README.md)) |

## Code style

`cargo fmt` formats. Clippy, with the lints in `[workspace.lints]`, has to pass
with warnings denied.

Comments say what the code can't:

- **`//!`** opens each module: what it is for, in a sentence or a short
  paragraph.
- **`///`** documents an item when its name and signature leave something out:
  units, what `None` means, that it blocks, what it costs. A field called
  `title` needs no `/// Title.`
- **`//`** inside a function says why: a hardware or server quirk, an
  invariant, a workaround and what it works around. Not what the next line
  does.
- **`// SAFETY:`** goes on every `unsafe` block and says why it is sound
  (clippy checks).
- No commented-out code. A known gap is an issue, not a `TODO`.

## Translations

The interface's text is in [Fluent](https://projectfluent.org/) files, one per
language: `crates/frameplayerx/i18n/<language>/frameplayerx.ftl`. English is
the source, and a message a language lacks shows in English. Translators work
on [Codeberg Translate](https://translate.codeberg.org/projects/frameplayerx/),
which sends their changes as pull requests.

### Adding text

- Text goes through `tr!("message-id")`, or `tr!("message-id", name = value)`
  with arguments. Add the message to the English file only, with a comment
  saying where it shows, and "Short." for a button, chip or tab. One that
  isn't true on a PC gets an `id-pc` beside it (see
  [The PC version](#the-pc-version)).
- The build checks each `tr!` against the English file: an unknown id, or
  arguments that don't match, doesn't compile.
- `tr!` without arguments returns a `&'static str`, kept until the language
  changes. `const` and `static` items can't call it, so lists of labels are
  functions.
- Errors from `services/` and the other crates are put into words in
  `errors.rs`, and go to the log in English. Text from servers, decoders and
  drivers shows as it comes.
- The phone remote's pages (`crates/fp-remote/src/web/`) are filled in as they
  are served, by `remote_page_text` in `services/mod.rs`: write
  `{{remote-send:Send}}` in the HTML and `t('remote-sent', 'Sent to headset')`
  in `app.js`, each with the English as a fallback.
- [What's New](#whats-new) lines aren't on Codeberg Translate.
- The [website](#the-website) and the user guide have translations of their own.

### Adding a language

Weblate adds the language's folder. Then add an entry to `LANGUAGES` in
`src/i18n.rs`, named in itself, with Steam's name for it in `steam_code` if
Steam has it, and a layout in `ui/keyboard_layouts.rs`. egui can't yet show
right-to-left text or scripts that need shaping (Arabic, Hebrew, Thai, the
Indic scripts).

### Checking translations

```bash
cargo test -p frameplayerx every_translation -- --nocapture   # ids and arguments match English; prints how much is translated
UI_LANGUAGE=pseudo tools/ui-preview.sh /tmp/pseudo   # every screen in a made-up language
UI_LANGUAGE=de tools/ui-preview.sh /tmp/de           # or es, fr, pl, ja, zh-CN, zh-TW
```

The made-up language is English with accented letters and doubled vowels. Text
left untranslated stands out, and text that only just fits in English shows
where German won't. For Japanese and Chinese, install `fonts-noto-cjk` with
apt.

## Running without a headset

### With Monado

`tools/local-xr.sh` runs FramePlayerX against
[Monado](https://monado.freedesktop.org), the open-source OpenXR runtime.
Monado shows both eyes in a desktop window, and fakes the headset and
controllers from the keyboard and mouse. It works on Ubuntu and Debian, and
under WSL2, where Vulkan runs on llvmpipe, so expect a low frame rate.

```bash
tools/local-xr.sh setup                   # once: Monado, build tools, FFmpeg
tools/local-xr.sh run                     # Monado + FramePlayerX
tools/local-xr.sh run ~/Videos/clip.mp4   # ...opening a video
tools/local-xr.sh headless --exit-after 10 clip.mp4   # no window: smoke test
tools/local-xr.sh preview /tmp/shots      # every screen as PNGs (ui-preview.sh)
```

Click into Monado's debug window (*Monado!*) to drive it. Its *Qwerty › Help*
tab lists every key.

| Input | What it does |
|---|---|
| Keyboard and mouse | Move the headset |
| Left Ctrl / left Alt held | Move the left / right controller instead |
| WASD, Q/E | Move |
| Arrow keys, right-button drag | Turn |
| Left click | Trigger |
| Shift | Faster |

- `LOCAL_XR_WINDOW=1280x720` picks the window's size, 1600×900 otherwise.
- `XRT_COMPOSITOR_SCALE_PERCENTAGE=200 tools/local-xr.sh run` draws sharper,
  and `=60` smoother on a software renderer.
- Monado's log is `/tmp/monado-service.log`. `-v` turns on FramePlayerX's debug
  log.

### The preview harness

`--preview` needs no OpenXR runtime at all. It renders offscreen with a
simulated head and right controller, driven by a script, and saves
screenshots. The script commands are listed in
`crates/frameplayerx/src/headless/preview.rs`.

```bash
cat > /tmp/demo.fps <<'X'
wait 2
point main 0.24 0.04     # Watch history tab
click
shot history
open ~/Videos/clip_180_LR.mp4
wait-playing 20
shot playing
X
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/lvp_icd.json \
  cargo run -p frameplayerx -- --preview /tmp/shots --script /tmp/demo.fps
```

- `tools/ui-preview.sh` renders every screen this way, and so does CI. Its
  videos are AI-generated test clips from `crates/fp-media/tests/data`.
- `environment classic` (or `luxe`, `grand`, `den`, `park`) and
  `view cinema_row 4` show a [cinema room](#cinema-rooms) from that row; the
  Grand has its own, `grand_row`. `film-light off` turns
  [film light](#film-light) off, and `film-light 200` makes it twice as strong.
- `tools/marketing-preview.sh OUT_DIR` renders the README's and the website's
  pictures, from films and panoramas that may be shown freely. Its header lists
  the credits they need, which go in the README. The pictures with the Alps
  ride were made apart, and the control bar over it was recorded on the headset.

### Other modes

| Command | What it does |
|---|---|
| `frameplayerx --info FILE` | Prints what FramePlayerX detects about a video: format, streams, HDR |
| `frameplayerx --decode-bench FILE [--sw]` | Decodes without displaying, and prints the decoder and frame rate |
| `frameplayerx --seek-test FILE\|URL` | Skips through a video, and [measures its reads](#stream-reads) |

## On the headset

```bash
tools/build-frame.sh -p frameplayerx      # cross-compile for the Frame
tools/build-depth.sh aarch64              # Show in 3D's depth model, into third_party/
tools/package.sh                          # release zip and manifests in dist/
frameplayerx-install --zip dist/frameplayerx-<version>-aarch64.zip
ssh frame tail -f .local/share/frameplayerx/frameplayerx.log
```

Builds target `aarch64-unknown-linux-gnu` with glibc 2.28, so they run on any
SteamOS image. `tools/package.sh` checks that the binary is ARM64, needs
nothing newer and finds its libraries through `$ORIGIN/lib`.

### Environment variables

Steam can't pass environment variables to an app, so the launcher reads
`KEY=value` lines from `~/.config/frameplayerx/env` before starting.

| Variable | What it does |
|---|---|
| `FRAMEPLAYERX_DEBUG_INPUT=1` | Logs each controller's input when it changes |
| `FRAMEPLAYERX_DEPTH_DIR` | The folder with Show in 3D's depth model and library, instead of `depth/` beside the binary, or the binary's own folder on Windows |
| `FRAMEPLAYERX_HEADSET=1` | Makes a build for a PC act as the Frame's |
| `FRAMEPLAYERX_V4L2=0` | Turns off the native V4L2 decoder |
| `FRAMEPLAYERX_V4L2_DEVICE` | The V4L2 device to decode with, instead of the one found |
| `FRAMEPLAYERX_ZERO_COPY=0` | Copies decoded frames out of the decoder's buffers instead of reading them there, to compare the two |
| `FRAMEPLAYERX_TP10_EYES=0` | Converts 10-bit frames to P010 instead of sampling them in the eye passes, to compare the two |

### Data on the headset

| Folder | What's in it |
|---|---|
| `~/frameplayerx` | The app: binary, launcher, `lib/`, artwork, `VERSION` |
| `~/frameplayerx.old` | The previous version, kept for rollback |
| `~/.config/frameplayerx` | `settings.json`, `sources.json` (passwords, readable only by the user), the OpenSubtitles account, `profile.json` and the optional `env` file |
| `~/.local/share/frameplayerx` | The database, `running.lock`, `frameplayerx.log` (and `.log.old`), `subtitles/`, `downloads/`, `updates/` (deleted once that version or a later one runs) and `Interactive/`, searched for haptic scripts |
| `~/.cache/frameplayerx` | `shared-thumbnails/` (every profile's thumbnails, with `index.sqlite3`), `thumbnails/` (the frames where videos were left off), `images/` (server pictures) and `feeds/` (each feed's last listing, readable only by the user as its URLs can carry the server's API key) |

### The platform probe

`frame-probe` reports what a Frame offers a native app: the OpenXR runtime and
its extensions, refresh rates, render size, swapchain formats, controller
profiles, V4L2 decoders, Vulkan Video and DMA-BUF import.
`tools/frame-probe.sh --build` builds it, runs it on a paired headset and
copies the reports into `probe-reports/`.

## Measuring performance

Compare builds in one session, on medians: a link's speed can swing 2x between
runs, and the GPU's clock changes with load.

### Stream reads

`--seek-test` reports what the demuxer read for each first picture and skip,
and ends with medians.

```bash
frameplayerx --seek-test URL --rounds 1 --play 60 --seeks 8 --step 120   # playback and skips
frameplayerx --seek-test URL --rounds 5 --seeks 0 --play 0               # first picture
```

| Option | What it does |
|---|---|
| `--play SECONDS` | Plays first, reporting every 10 s |
| `--read-test SECONDS` | Plays nothing, and reads as fast as the source delivers |
| `--read-ahead SECONDS` | Replaces the player's buffer of video read ahead |
| `--trace-reads` | Prints every read's offset and length, and each jump |

- A skip slower than 2 s counts as a failure, so a slow route ends in `FAIL`.
  The numbers are still good.
- "Read speed while the buffer fills" counts only bursts of at least 16 MiB
  with no gap over 5 ms, so waiting with a full queue doesn't lower it.

### GPU time

Every 10 s the log has these lines:

| Line | What it says |
|---|---|
| `frame CPU ms` | The CPU's time per frame |
| `frame GPU ms` | The GPU's time per frame (median, 95th percentile, longest), the median of each part, and the GPU's clock |
| `eye pictures` | How many frames' eye pictures were drawn, and why, and how many were [shown again](#drawing-only-what-changed) |
| `comfort focus` | While it draws: measurements a second, the share that gave a distance, what is in focus, and what a measurement costs |

The parts of a frame are `video` (upload, 10-bit conversion, HDR measuring),
`eyes` (both eye passes), `panels` (painting the menus) and `layers` (copying
them for the compositor). The compositor's own work isn't in it. Frames shown
again count with no eye time, so with more than half of them shown again the
`eyes` median reads 0. The same work takes longer at a lower clock.

In `--preview`, the `gpu` script command prints the GPU and eye picture lines,
and `--size 2160` renders the eyes at the headset's size:

```bash
printf 'open clip_8k.mp4\nwait-playing 30\nwait 2\ngpu\nwait 10\ngpu\n' > /tmp/gpu.fps
frameplayerx --preview /tmp/shots --size 2160 --script /tmp/gpu.fps
```

To see what a cinema room costs, play one flat clip on the headset with
`environment dark` and then `environment classic`, and compare the `eyes`
medians.

## The app

### Where its code is

In `crates/frameplayerx/src`, one folder for each part:

| Folder | What's in it |
|---|---|
| `headset/` | The loop in the headset: a frame's input in, its pictures out |
| `headless/` | What runs without a headset: the preview, and tests of decoding and skipping |
| `app/` | `App`, which owns everything below and carries out each `Action` |
| `ui/` | The pages and panels, drawn with egui |
| `input/` | Controllers, hands, gaze, gamepads, keyboards and mice |
| `playback/` | The open video: its tracks, subtitles, queue and progress |
| `services/` | What runs as long as the app does: sources, the library's worker, downloads, picture caches |
| `platform/` | What each system does its own way, with Windows in `win/`, Linux on a PC in `linux/` and both PCs in `pc/` |

Something new goes in the folder for what it is about, and one a system does its
own way goes in `platform/`, however few lines it is. What several crates need
goes in `fp-core`, which already has the clock (`time`), writing a file whole
(`files`) and names in order (`text`).

`App` is made of parts, each in a file of its own in `app/` that keeps its own
state: `Panels`, `Placement`, `Opening`, `Subtitles`, `Updates` and so on. What
only that file needs is private to it. A step that takes several parts is a
method of `App`, in the file for what it is about. So new state goes in the part
it belongs to, or in a new part, rather than beside them in `App`.

The interface is the same: each page in `ui/` has its state, and the types that
go with it, in its own file, with what only that page uses private to it. The
player's is large enough for a folder, `ui/player/`, with a file for each panel
or tab.
`UiState` in `ui/mod.rs` holds one of each, and does only what takes several
pages, such as switching tabs. Buttons that ask again before they delete are a
`Confirm` (`ui/confirm.rs`).

What a page asks `App` to do is an enum beside its state, such as
`PlaylistAction`. `Action` (`ui/actions.rs`) holds one of each, and what is about
the whole app. The file in `app/` for the same thing carries it out:
`playlist_action`, in `app/playlists.rs`.

Opening a video is a step for each file in `playback/open/`: the video as its
source has it and what the library knows of it (`video.rs`), the files beside it
(`files.rs`), what its server offers (`server.rs`), then the player on the file
or on a transcode (`start.rs`). A step that fails says so with an `OpenError`,
and a library row made for the video goes again by itself (`NewRow`).

Beside the folders, `wording.rs` has what the app calls things (times, formats,
languages) and `errors.rs` what it says went wrong. `services/` and `playback/`
answer with an error of their own, such as `OpenError`, or of the crate they
asked, and what shows it puts it in words.

`input/`, `playback/`, `services/`, `platform/` and the files they share, such
as `settings.rs`, don't use `app/`, `ui/`, `headset/` or `headless/`, which a
test checks (`layers.rs`). The PC window has the interface's colours and fonts
(`ui/theme.rs`), and `world.rs`, the panels in the room, is between the two.

### The loop

One loop owns the OpenXR session and the Vulkan device. Each frame it reads the
controllers, builds the interface with egui and draws both eyes: the video
through the projection shader, then the panels as quads in the scene.
`App::frame` (`app/frame.rs`) has a frame's steps in order.

- Interface code only reads the open video and what the services hold. To change
  them it returns `Action`s, which `App::apply` carries out once every panel is
  drawn, in the same frame. What it changes in place, as egui's controls do, is
  the settings, which are saved when they differ, and what a page keeps for
  itself, such as an open tab.
- Anything slow (opening a video, browsing a server, scanning folders) runs as
  a background job whose result comes back on a channel, so a frame never waits
  on the network.

### One copy at a time

Every install uses the same data folders, and SteamVR closes the open copy as
soon as another creates a session. So a copy first takes the lock on
`running.lock` (`platform/running.rs`). If another holds it, it asks that one through
the same file and quits, and the open one says in the headset that it is
already open. A copy that hasn't answered after 10 seconds is taken to be
frozen, and the new one starts.

### Settings and sources from other versions

A value in `settings.json` that this version can't read goes back to its
default on its own, not the whole file with it. That value, and any setting
this version doesn't know, is written back on the next save unless the user has
changed it since (`fp_core::unread`). `sources.json` keeps unknown entries and
fields the same way.

### Profiles

The first profile's files are where they were before profiles, so older
versions open it. Every other profile has a `profiles/<id>` folder in each of
the three data folders, and its card downloads go in
`.frameplayerx-profiles/<id>`, beside `.frameplayerx-downloads`, as a clean-up
deletes any folder it doesn't own in there. `fp_core::dirs::own_*` are the open
profile's folders; the plain ones are the headset's. A profile's name, colour,
picture and PIN hash are in its own `profile.json`: the profiles are the
folders that have one (`profiles.rs`). A picture is one of the icon font's
(`ui::profiles::PICTURES`, saved by name) or a media server account's
(`Source::account_picture`), kept as a 256-pixel PNG in the profile's folder.

- **Deleting** one takes its `profile.json` away and leaves an empty
  `profiles/<id>.deleted` in the config folder. `profiles::clear_deleted`
  deletes what those marked had, in the background, after each deletion and
  each time a profile opens: their marks stay, for cards that were out. A
  folder without a mark is never deleted, whether its `profile.json` can't be
  read or it is another device's on the same card.
- **The headset's settings** (`Settings::take_headset`) are read from and saved
  to the first profile's `settings.json` whichever profile is open.
- **Switching** builds a new `App` in the main loop (`next_app`): the old one
  frees its panels in the renderer and shuts down, and hands over what is the
  headset's: the remote hub, the input reader, the update being downloaded, and
  casts and the video it was started with that wait for "Who's watching?"
  (`app/profiles.rs`). What the old one has to wait for, a server or a read
  that doesn't answer, it waits for on a thread (`App::leave`), so nothing it
  still does may ask `dirs::own_*` for its folders. "Who's watching?" is an
  `App` with no library or sources, as the update page is.
- **Each profile has its own Jellyfin and Emby device ID**, which a source
  takes when it is made.
- **All profiles write to one log**, so crash reports and diagnostics hide the
  names in every profile's library and sources (`Private::add_other_profiles`).
- **Thumbnails are made once for every profile**, in `shared-thumbnails/`
  (`fp-library/src/shared_thumbnails.rs`). Its index says what each shows (the
  file's address, size and date, and how it is cropped) and which profiles use
  it. A profile's clean-up drops the uses its library no longer has, deleting
  the thumbnail when no one is left, and so does deleting a profile. They are
  not in `thumbnails/`, which a version before profiles cleans of whatever its
  own library doesn't list; ones made there before are moved in once, and new
  ones are made there while the index can't be used. They are numbered at
  random, so that after the cache is cleared none takes the name another
  profile's library still has for another video. The
  frames where a video was left off stay in each profile's `thumbnails/`.
- In a preview script, `profiles Sam Bea* Kai` makes profiles on disk (`*`
  gives a PIN), `who`, `profile-form` and `plex-home` show their screens,
  `add-profile` adds one as Settings does, and `open-profile INDEX` (or `who`)
  switches as the main loop does.

### Keyboards, gamepads and typing

- `input/evdev.rs` reads Bluetooth and USB keyboards, mice, media remotes and
  gamepads from `/dev/input`, with libxkbcommon for the layout set in Desktop
  Mode. `mouse.rs` and `km_bindings.rs` turn them into the pointer and
  shortcuts.
- `gamepad.rs` works out which button is which: from the pad's Linux driver if
  it names them, or else from SDL_GameControllerDB, whose Linux entries
  `tools/update-gamepads.sh` fetches. Steam can make an Xbox copy of a pad, and
  then only the copy is read, or each press would count twice.
- With no gamepad at hand, the preview's `gamepad` and `pad` commands press its
  buttons, and Linux's `uinput` can make one for `evdev.rs` to read.
- The buttons of VR controllers other than the Frame's are shortcuts too, listed
  with the rest in Settings › Input devices, which then takes the place of the
  Frame controller page. `hand_buttons.rs` names them and says which are pressed,
  and `controls.rs` keeps what can't be changed. The preview's
  `controllers touch`, `index` and `vive` show the player with each.
- The on-screen keyboard (`ui/keyboard.rs`) takes its keys from
  `ui/keyboard_layouts.rs`. A test fails when an interface language has none.
- Chinese and Japanese go through `app/typing.rs` to `input/ime/`, which runs a
  private IBus around the input methods SteamOS ships: `ibus-pinyin` for Pinyin
  and Zhuyin, `ibus-anthy` for Japanese.

### Copying and pasting

SteamOS runs two X displays, one for Steam and its browser and one for the apps
Steam starts, each with a clipboard of its own. `platform/clipboard.rs` takes
the newest copy of either, and offers what is copied in the app on both. It runs
on its own thread, as another app may be slow to answer.

## Video

FFmpeg demuxes through fp-core's `ByteSource`, so every network protocol is
written in Rust and looks like a file to FFmpeg. H.264, HEVC and AV1 go to the
Frame's V4L2 decoder, and anything it can't take is decoded in software. The
projection shader then maps each pixel of each eye onto the video, for the
video's projection and stereo layout.

- `fp-media/src/decode/` has the `Decoder` the player uses. It picks the best way
  to decode a stream, and goes on to another when one fails. The Frame's decoder
  and a PC's GPU have a file each there (`native.rs`, `on_gpu.rs`), with a
  stand-in for systems without one, so the rest has no platform checks.
- `fp-media/src/v4l2/` is the Frame's decoder: what its driver allows and needs
  in a file for each subject, which build and are tested everywhere, and the
  device itself in `linux/`. Its `mod.rs` explains the driver.
- `fp-render/src/renderer/` records each frame: the video, the panels, and the
  two eye passes, which are drawn again only when something changed
  (`reuse.rs`).

### HLS streams

A cast address may be a playlist of small pieces (HLS). `fp-sources/src/hls.rs`
fetches the playlists and pieces, decrypts them, and picks the best quality.
FFmpeg's `hls` demuxer reads playlists rewritten from them, which name the
pieces for our code to open. It never seeks: `fp-media/src/input/runs.rs` opens
the stream again at the right piece for every skip, and wherever the timestamps
start over, as around an advert, and moves all of it onto one clock.

### Videos converted as they are sent

Some casting apps convert a video while they send it, and start a new
conversion for every request. They say so with `DLNA.ORG_CI=1`. Such a video is
read with one request until a skip (`fp-sources/src/converted.rs`), through any
filler between its parts, and nothing but the player reads it, so it has no seek
previews or 3D detection.

### Reading frames in place

On the Frame, hardware-decoded frames aren't copied. The decoder lends each
frame its buffer as a DMA-BUF (`VideoFrame::shared`), the renderer imports each
buffer once (`fp-render/src/shared.rs`), and the frame holds it until the GPU
is done.

- **8-bit** frames are NV12, which the eye passes sample directly.
- **10-bit** frames are Q10C, Qualcomm's compressed TP10, which only the GPU
  can read. The eye passes sample them through TP10 texture descriptors made
  from Turnip's own (`q10c.rs`, `tp10_eyes.rs`). That saves a conversion pass
  of about 6 ms for an 8K frame.
- **Frames are copied out instead** when the driver would be left with too few
  buffers, when an import fails, and for 8-bit HDR.
- **A conversion to P010** in a compute pass is still made for 10-bit frames
  that were copied out, and for the Dolby Vision described below.

### HDR and Dolby Vision

HDR is tone mapped in the eye passes, with BT.2390's curve to the scene's peak,
after compressing BT.2020 colours into BT.709 (`fp-render/src/hdr.rs`). A small
compute pass counts each new frame's brightness into a histogram, which the
peak comes from (`peak.rs`).

Dolby Vision without an HDR10 or SDR base (IPT-PQ-c2: profile 5, and profile
20, the 3D films of streaming services) is turned into BT.2020 PQ first, so the
rest of the renderer sees HDR10. `fp-media/src/dovi.rs` reads each picture's
RPU into curves and matrices, which are applied:

- in the Q10C conversion for the hardware decoder's frames
  (`shaders/q10c.wgsl` with `dovi.wgsl`);
- after the upload for software frames, and after the copy for hardware frames
  on a PC (`dovi_planes.wgsl`);
- on the CPU for thumbnails.

### Drawing only what changed

`Renderer::prepare` compares the eye passes with the last ones drawn. If
nothing would change, `Renderer::reuse_eyes` records nothing, and
`XrSession::end_frame` submits the last eye images again with the views they
were drawn for. The runtime turns them to where the head is now.

That needs the same video frame, subtitles, panels and settings, comfort focus
off, the eyes within 3 mm (0.3 mm in a cinema) and 5° of where they were, and
the gaze within 15°. It lasts at most half a second.

### Comfort focus

`fp-render/src/focus.rs` keeps what the viewer looks at in one piece when they
tilt their head, and softens its depth when it is close. Its module docs
explain the reasoning and every threshold. In short:

1. **Measure.** After the eye passes, 20 times a second, `fs_focus` draws
   strips of both eyes' picture round the gaze into a small target, and
   `shaders/focus.wgsl` matches them. The disparity gives the distance of what
   is looked at.
2. **Decide.** The distance in focus moves once two readings in a row agree on
   another one. Something nearer has to stay for a moment first, so what passes
   in front moves nothing.
3. **Re-project.** Each eye's rays start at its real offset from its camera and
   meet a sphere at that distance. This follows a new distance only when
   keeping the old one would misalign the picture by more than 0.15°.
4. **Ease.** For close things, the two pictures are turned apart a little. This
   follows only changes of a fifth or more.

A change shows while the eyes rest on something, so those are gentle. When the
eyes jump, changes are made at once, while they are still converging.

### 3D Blu-ray

`fp-media/src/mvc` rewrites H.264 MVC's second view into plain H.264 pictures
that any decoder takes.

- In MKV, the second view rides in the base view's packets. In transport
  streams it has a PID of its own, which FFmpeg's parser holds back whole, so
  `second_view.rs` reads it from the file.
- `fp-media/src/bluray` opens disc images: a read-only UDF reader, the
  playlists, and the main title, which is the longest playlist whose clips are
  all there, the 3D one of two as long. A stretch it plays again counts once, as
  a menu's background can loop for longer than the film. 3D titles read each
  clip's SSIF straight out of the image.
- Any other title is a video of its own in the library, at the image's location
  followed by `#title=` and its playlist's name (`fp_core::disc`).
  `MediaRecord` has the two apart, so only library lookups see them together.
  **Set main title** swaps the locations of two titles' rows and notes the
  pick in the image's row (`Library::make_main_title`).

### MV-HEVC

`fp-media/src/mv_hevc` does the same for MV-HEVC (streaming services' 3D films,
iPhone and Vision Pro spatial video): it rewrites the second view into the same
plain HEVC stream.

- When a picture's base picture is needed as both a short-term and a long-term
  reference, a skip-only copy of it (`copy.rs`) is decoded first and not shown.
- Pictures come out in decoding order, pair up by access unit and wait their
  turn in display order.
- A stream the rewrite can't take goes to FFmpeg's MV-HEVC decoder.
- Which view is which eye comes from the 3D reference displays SEI. An iPhone's
  base view is its right eye.
- The ITU conformance streams in `tests/data/mv-hevc` check that the rewrite
  decodes to exactly FFmpeg's pictures.

### Frame sequential 3D

`fp-media/src/frame_seq.rs` wraps an ordinary decoder and puts each left frame
and the right frame after it side by side. A frame's eye comes from its
timestamp, not a count, so a seek or a lost frame can't swap the eyes. Picking
or leaving this format reopens the video, with
`PlayerConfig::frame_sequential`.

### Interlaced video

`info::interlaced` finds it from the stream's headers. FFmpeg's own field order
isn't enough: it reads H.264's from the first picture alone, and gives VC-1
none. `fp-media/src/deinterlace.rs` runs the frames through bwdif, so each
field becomes a picture. Interlaced H.264 never goes to the hardware decoder,
which gives up on it only after seconds. The **Interlaced** switch reopens the
video, with `PlayerConfig::deinterlace`.

### Telling 3D by the picture

When only a video's shape says what it is, `prober.rs` grabs a few frames just
after it starts, and `fp_core::halves` compares their halves block by block. It
knows YouTube's VR180 by the soft black frame round each eye. The answer is
kept in the database, and the metadata worker does the same for libraries.

## Sound and subtitles

### Picking the tracks

- `audio_track.rs` picks the audio track a video starts with: the viewer's,
  else one in the Audio language setting, else the file's own.
- `subtitles.rs` picks the subtitles, from the Subtitles setting and the
  tracks' languages (`fp_core::language` reads `ara`, `pt-BR`, `de.forced`).
- A Jellyfin or Emby transcode has a single audio track, so it is asked for by
  the server's own number (`AudioStreamIndex`), which isn't the stream's place
  in the file.
- Servers encode AAC up to 5.1 only, so a 7.1 track is asked for in Opus
  (`transcode::audio_codec`).

### Mixing

`fp-media/src/audio/mix.rs` turns decoded sound into the stereo sent out, in
pieces of 5 ms so that it follows the head. Surround is always decoded as 7.1.

- **Virtual surround**: `surround.rs` knows where the speakers stand, and
  `ears.rs` how sound from any direction reaches each ear, from measurements
  that `tools/sound/make_ears.py` packs into `ears.bin`. Turned off, the 7.1 is
  mixed down as FFmpeg does it.
- **Bass**: the bass channel, which FFmpeg leaves out, is added to both ears
  either way.
- **Clearer dialogue** raises the centre channel, or the middle of a stereo mix
  around 2.5 kHz.
- **Softer loud scenes** is a compressor whose make-up gain keeps speech (about
  -28 dB RMS in films) where it was.
- **A limiter** comes last, after the volume, so nothing clips.

### Audio devices

Automatic plays through ALSA's `default`, which SteamOS routes to PipeWire. An
output picked in Settings plays through `libpulse-simple`, with numbered
channels (`AUX0`, `AUX1`) in place of left and right. That is deliberate: while
the headset's speakers are the default output, SteamOS 0.5.12 sends every
stream with ordinary channels through its spatial filter, which always ends at
the default output, whatever the stream asks for. `pactl` lists the outputs
(`audio_outputs.rs`).

### Drawing subtitles

- **Files** are loaded whole and turned into UTF-8 first
  (`fp_media::subtitle_text`), as FFmpeg drops each line that isn't. Tracks
  inside the video are decoded by the player.
- **Text** is set by cosmic-text with the system's fonts
  (`ui/subtitle_text.rs`), so every script is shaped.
- **ASS and SSA** on a flat picture are drawn by libass (`fp_media::ass`,
  `styled_subtitles.rs`), on a thread of its own, as animated typesetting can
  take longer than a frame. The renderer lays the newest drawing over the
  picture. libass is built without fontconfig: fonts come from the video's
  attachments, `fc-match` for the styles' families, and Noto Sans CJK.

### OpenSubtitles

The client is in `fp-sources/src/opensubtitles`. It searches only when the
search panel is opened or submitted, by the source's IDs and a hash of the
file, or else the file name. Results for another video, episode or IMDb ID are
dropped, and the rest ordered by file match, downloads, rating and trusted
uploader, as Jellyfin's plugin does. Only the API client sends the account
token and consumer key. A separate HTTP client fetches the files.

## Sources and library

### Sources

Every source implements one `Source` trait (`list`, `open`, `details`). Each
kind has its own browser in `ui/` (`local.rs`, `folders.rs`, `catalog.rs`,
`feeds.rs`), built from the pieces in `ui/page.rs`. Browsing a network source
adds no videos to the database: a video gets a row when it's opened, or when a
share that is a library is scanned.

The app asks a source what it can do, and doesn't compare kinds:

- `SourceKind` says what a kind always is: how it's browsed, whether it's on
  this device, whether it has files that can be moved.
- The `Source` trait has a method, with a default, for each thing a source does
  its own way, such as `report_offline` and `track_choice`. It's written in
  that source's file.

Only what is about the kind itself goes by kind: its icon, its name and the form
it's added with.

### Saved locations

A saved reference to a network video looks like this
(`fp-sources/src/location.rs`):

`source://source/<encoded-source-id>/<kind>/<encoded-key>`

- **The source's ID is the namespace.** Editing a source's address keeps its
  videos' identity. Removing it and adding it again makes a new one.
- **The key leaves out the server's address** wherever that is possible:

| Source | Key |
|---|---|
| HTTP, WebDAV, SMB, SFTP, NFS | The path from the configured root |
| Jellyfin, Emby | Item and version IDs |
| DLNA | Object IDs |
| Feeds | The scene's published ID, else its URLs exactly as published |
| Add-ons | The ID the script gave |

- **Plex** has its own form, `plex://source/<source-id>/<machine-id>/...`,
  which holds no tokens.
- **The opener sends each location to the source that owns it**, artwork,
  scripts and subtitles too. If the owner is missing, it fails instead of
  trying another source.
- **Older references are converted** by `Services` before the metadata worker
  starts and before a source's configuration changes, while the old address is
  still known. `Library::rewrite_source_locations` updates only the locations,
  in one transaction, and never merges rows.

### Media servers

Jellyfin, Emby and Plex implement `fp_sources::Catalog`.
`services/catalog.rs` asks for its pages and `ui/catalog.rs` shows them. Capability flags hide what a server doesn't have.

- **Markers.** A video's intro, recap and credits
  (`fp_core::source::Segment`) come from Jellyfin's `/MediaSegments`, Emby's
  marker chapters and Plex's markers. `skips.rs` turns them into the skip
  buttons and the Up next card.
- **Next episodes.** `catalog::next_episode` finds the episode after one, for
  every server. It joins Up next while the queue began with one video opened
  alone (`Queue::follows_series`).

### Plex

- **Linking** uses Plex's short-PIN flow at `plex.tv/api/v2/pins`. New links
  don't use JWT sign-ins, as a server that took the traditional token refused
  one with HTTP 401. Saved ones can still be read and refreshed.
- **Connection** maps to `PlexConfig.local_only` and `allow_relay`.
- **Addresses.** When a `plex.direct` name can't be resolved or reached,
  `HttpClient` tries the IP address Plex gave for the same connection. The host
  name, SNI and certificate checks stay the same.
- **Original files** are asked for with `directPlay=1`, `hasMDE=1` and
  `subtitles=none`: the player decides what it can decode, not Plex's generic
  client profile, and draws the subtitles itself.
- **Transcodes** are progressive Matroska over `ByteSource`. Seeking starts a
  new encoding session and stops the last one.
- **Tracks.** Plex plays the audio and burns in the subtitles saved for the
  video, whatever the address asks for. A picked track is therefore saved first
  (`PUT /library/parts/<id>`), and Plex's other apps follow it. That is why the
  Audio language setting isn't followed here.
- **Filters.** Genres use facet IDs. Studios use names with `studio==...`,
  encoded once, as Plex may already have encoded them.

### Add-ons

`fp-sources/src/addon/` reads the zips in the add-ons folder and runs their
scripts with QuickJS (`rquickjs`). What a script can do is under
[Making an add-on](#making-an-add-on).

- `package.rs` reads `addon.json`, `script.rs` runs the script, and `reach.rs`
  says which servers the script and the player may contact. `media.rs` makes a
  `Catalog` of the media server kind.
- The app keeps the history of that kind itself: `services/catalog.rs` adds
  Continue watching and the marks to what the script gave.
- The `add-ons` cargo feature leaves all of it out when it's off.
- `cargo test -p fp-sources --features add-ons --test addon` also runs the two
  examples in `docs/add-ons/`, against a stand-in for their sites.
- An add-on can be tried without the app:

```sh
cargo run -p fp-sources --features add-ons --example addon -- \
    docs/add-ons nasa '{}' search=moon 0
```

### Watch sync

Servers that keep watch state implement `Source::watch_session` and
`Source::report_watch` (`fp-sources/src/watch.rs`). The open video's `Watch`
(`frameplayerx/src/playback/watch.rs`) turns playback into events: start, pause,
resume, seek, speed, a tick every 10 s, and stop. One thread sends them in
order, and quitting waits up to 3 s for it. A server's resume point
(`Entry::resume`) wins over the database's. A download watched while its server
was out of reach is told to it later, with `Source::report_offline`.

### Reading ahead

- `fp-sources/src/cache.rs` serves a playing video's reads from a small cache
  of blocks, and fetches the next ones in the background.
- With Parallel downloads on, `spread.rs` spreads them over four connections,
  as one fills only part of the headset's Wi-Fi.
- `Input::read_only` has FFmpeg skip every track not playing. An MP4 can store
  each of dozens of subtitle tracks gigabytes away, and a line in all of them
  is then a read at each.

### Libraries and cards

A library is a source (`SourceConfig::Library`) whose folder is scanned into
the database under its own ID. The scanner marks missing files instead of
deleting them, so ratings and resume points survive a card being taken out.

Files on cards and drives are located as `volume:<filesystem ID>/<path>`
(`fp_core::volume`), and resolved to wherever the card is mounted, so two cards
with the same label and folders never share rows. The ID comes from
`/dev/disk/by-uuid`.

A share (`SourceConfig::share_library`) keeps its own kind and locations, and
has the same page. `folder_playback::scan_share` lists its folders, with the
walk Play all uses, and hands each to `Library::scan_source`.

- A share is scanned only when the viewer opens it or asks: listing it wakes a
  sleeping server and tries a refused password once more.
- Nothing is marked missing unless its folder was listed. A server that stops
  answering ends the scan.
- The metadata worker reads headset and card videos first. When a video can't
  be read, `prober.rs` asks its source again: while that doesn't answer, the
  video stays pending and the rest of the source waits for the next pass.

### Files that moved

A row is found by its location, so a moved file gets a new row, which then
absorbs the earlier one (`fp-library/src/follow.rs`).

- `media.known_by` holds what a video is known by wherever it goes: its size
  and a hash of its first and last 64 KB (`fp_core::fingerprint`), and a media
  server's IMDb and TMDb IDs.
- The earlier file has to be gone. Only a source answering "not found" counts,
  never one that is offline, a card that is out or a folder that isn't mounted.
- Scans do this for libraries on the headset and its cards. Elsewhere it
  happens when a video opens (`frameplayerx/src/services/follow.rs`).
- Jellyfin and Emby give a replaced or renamed file a new item ID. Plex keeps
  the item.

### Pictures

A card shows `MediaRecord::picture`: the frame where a partly watched video was
left, else its server's picture, else a thumbnail the metadata worker made
(`fp-library/src/worker.rs`). Each pass of the worker first deletes files no
video points to. A new resume frame gets a new file name, so the interface
never shows an old one from its cache.

Server pictures go through `image_cache.rs`: the least recently used go first,
those marked `immutable` are never checked again, and others once a day.

### The database

SQLite, with the schema version in `PRAGMA user_version` and forward-only
migrations in `fp-library/src/schema.rs`. The file is
`library-<FORMAT>.sqlite3`, shared by every version of the app with the same
`FORMAT`, whatever its schema.

- **A migration may only add**: new tables, indexes, and columns that are
  nullable or have a default. A test checks this. That way an older version can
  still use the file.
- **One that has to change or remove something raises `FORMAT`** to its own
  number. That version starts from a copy of the newest earlier file. Older
  versions that find a newer format open nothing, clean up nothing and ask to
  be updated.

## Making an add-on

An add-on gives FramePlayerX another kind of source. It is a zip with two
files:

- `addon.json` says what it is called, which sites it uses and what to ask the
  person who adds it.
- `source.js` is a script that says what there is to watch and where each video
  is.

The app draws every screen and plays the videos. The script only answers
questions. If you want to, you can add [translations](#several-languages).

This page describes format 1. There are two complete examples. Read them, or
download one and add it to the app to see what it does:

| Example | Kind | What it shows |
| --- | --- | --- |
| [NASA videos](add-ons/nasa) ([zip](https://frameplayerx.org.uk/add-ons/nasa.zip)) | Folders | [NASA's video library](https://images.nasa.gov), in about 30 lines: folders, search and subtitles |
| [PeerTube](add-ons/peertube) ([zip](https://frameplayerx.org.uk/add-ons/peertube.zip)) | Media server | Any [PeerTube](https://joinpeertube.org) server, starting with the one that has Blender's open movies: lists, search, a page for each video, several versions, subtitles, a setting and translations |

### Two kinds

| | Folders | Media server |
| --- | --- | --- |
| In `addon.json` | `"kind": "folders"`, or nothing | `"kind": "media"` |
| Good for | Cloud storage, a site with folders or channels | Films and series with posters |
| The app shows | Folders and videos | A front page with a row for each list, pages for films and series, Continue watching |
| The script needs | `list` and `play` | `lists`, `items`, `item` and `play` |

Start with folders if you aren't sure. It takes far less to write.

### A first add-on

`addon.json`:

```json
{
  "format": 1,
  "id": "org.example.clips",
  "name": "Example clips",
  "sites": ["api.example.org"]
}
```

`source.js`:

```js
async function list(folder) {
  const inside = encodeURIComponent(folder ?? "");
  const reply = await fetch(`https://api.example.org/list?in=${inside}`);
  if (!reply.ok) throw new Error(`The site answered ${reply.status}`);
  const found = await reply.json();
  return found.map((f) => ({ id: f.id, title: f.name, folder: f.isFolder }));
}

const play = (id) => `https://api.example.org/video/${encodeURIComponent(id)}.mp4`;
```

### Trying it

1. Make a folder called `add-ons` in the app's data folder:
   `~/.local/share/frameplayerx` on the headset and Linux,
   `%LOCALAPPDATA%\frameplayerx` on Windows.
2. Put your two files in a folder of their own in there. While you write, it
   doesn't have to be a zip.
3. In the app, open **Sources › Add source** and pick yours under **Add-ons**.

A changed file is read again the next time the app asks the script something.
`console.log` writes to `frameplayerx.log` in the data folder.

To give it to others, zip the files, either at the top of the zip or in one
folder. People choose the zip with **From a zip**, and the app keeps a copy.
Choosing a newer zip with the same `id` replaces it.

### addon.json

| Field | |
| --- | --- |
| `format` | `1` |
| `id` | 3 to 64 characters of `a-z`, `0-9`, `.`, `-` and `_`, starting with a letter or digit. Keep it the same in every version |
| `name` | What the app calls it |
| `kind` | `"folders"` or `"media"` |
| `author`, `version` | Shown when it is added |
| `support` | A web address where people can get help with it |
| `sites` | The sites the script contacts. The person sees this list before adding it |
| `search` | `true` if the script has `search` |
| `versions` | `true` if the script has `versions` (media server kind only) |
| `playFirst` | `true` if selecting a video plays its first version. Without it, selecting a video opens its page. This is only how the switch **Play the first stream** starts: the person can change it |
| `settings` | What to ask the person. See below |

Only `format`, `id` and `name` are needed.

#### Sites

- `example.com` is that site only.
- `*.example.com` is every site below it, but not `example.com` itself.
- A program on the same device or in the home network needs its port:
  `localhost:9000`.

`fetch` is refused for any other site, except for addresses the person types
into a setting of type `address`. A site you do name may send a request on to
another one on the internet.

This is only for the script. Videos, pictures and subtitles can be anywhere on
the internet, without being in the list. They can be in the home network only
if you name that address or the person types it in.

#### Settings

The app draws a field for each. What the person enters is in `settings` in the
script, under the setting's `id`.

```json
"settings": [
  { "id": "server", "type": "address", "label": "Server", "hint": "https://films.example.org", "required": true },
  { "id": "key", "type": "password", "label": "API key", "help": "You find it on your account page." },
  { "id": "quality", "type": "choice", "label": "Quality", "options": ["1080p", "720p"] }
]
```

| Field | |
| --- | --- |
| `id` | Its name in `settings` |
| `type` | `text`, `password`, `address`, `switch` or `choice` |
| `label` | The name of the field |
| `help` | A line of explanation |
| `hint` | Shown in the field while it is empty |
| `required` | It can't be left empty |
| `many` | Takes several values, one to a row. The script gets an array. For `text`, `password` and `address` |
| `options` | For `choice`: texts, or `{"value": "hd", "label": "High"}` |
| `default` | What it starts with |

A `switch` gives `true` or `false`, and the others give text. An `address`
reaches the script as a complete web address (`https://films.example.org/`),
with `https://` added if the person left it out, or `http://` for one in the
home network.

The settings are saved on the person's device, passwords too. Don't put a key
of your own in the script: anybody can open the zip.

### Functions of the folders kind

All functions may be `async`. An `id` is whatever you like, as text or a
number: the app only hands it back to you. Keep it the same from one day to the
next, since the app remembers what was watched by it.

#### list(folder)

Gives what is in a folder, in the order to show it. `folder` is the `id` of the
folder, and `null` for the top one.

| Field | |
| --- | --- |
| `id`, `title` | Needed. An item without them is left out |
| `folder` | `true` for a folder |
| `picture` | Address of a picture |
| `note` | A line below the title |
| `date` | An ISO date (`2026-12-31`), or seconds since 1970 |
| `length` | Seconds |
| `size` | Bytes |
| `file` | The name of the file, if the title doesn't say whether it is VR or 3D (`Reef_180_SBS.mp4`) |

#### search(text)

Gives the same kind of list. Needs `"search": true` in `addon.json`.

#### play(id)

Gives the address of a video, as text or with more about it:

```js
return {
  url: "https://files.example.org/reef.mp4",
  headers: { Authorization: "Bearer …" },
  subtitles: [{ url: "https://files.example.org/reef.de.srt", name: "Deutsch", language: "de" }],
};
```

| Field | |
| --- | --- |
| `url` | Needed. `http` or `https` |
| `headers` | Sent with every request for the video |
| `subtitles` | `url`, `name` and `language` of each |
| `title`, `description`, `picture` | If you know better than the list did |
| `length`, `size`, `file` | As in `list` |
| `live` | `true` for a stream that is going on now, such as a TV channel. It always starts where the stream is, keeps no place to resume from, and stays in Continue watching |

Give `null` if the video is gone.

The address is used for up to five minutes, then the script is asked again. If
an address stops working while the video is open, the script is asked for a new
one and playback goes on. A link that runs out is therefore no problem.

The file has to be one FramePlayerX can play, and its server should be able to
send parts of it, or skipping doesn't work. HLS works too.

#### check()

Optional, for both kinds. The app calls it when the person saves the source.
Throw an error if the settings can't work, such as for a wrong key. Without it,
the app tries the first page.

### Functions of the media server kind

#### lists()

Gives the lists. Each is a row on the front page, with **View all** for its own
page.

| Field | |
| --- | --- |
| `id`, `title` | Needed |
| `genres` | Names of genres the list can be filtered by |
| `search` | `true` if the list can be searched |
| `kind` | `"video"` for a list of videos with wide pictures, rather than films or series with posters |

#### items({ list, genre, search, from })

Gives what is in the list with the `id` in `list`. `genre` and `search` are
`null` unless the person chose one.

Give everything at once as an array, or a page at a time:

```js
return { items: page, next: 60 };
```

When the person scrolls on, the function is called again with your `next` as
`from`. It can be anything but `null`, which means there is no more. On the
first call, `from` is `null`.

| Field | |
| --- | --- |
| `id`, `title` | Needed |
| `kind` | `"film"` or `"series"`. Anything else is a video |
| `poster` | An upright picture |
| `picture` | A wide picture |
| `year` | |
| `file` | As in `list` of the folders kind |

The fields of `item` can be given here as well, but aren't needed.

#### item(id)

Gives everything there is to say about one, with the fields above and these:

| Field | |
| --- | --- |
| `plot` | |
| `backdrop` | A large picture for behind the page |
| `length` | Seconds |
| `rating` | Up to 10 |
| `age` | The age rating, as text |
| `genres`, `studios` | Arrays of names |
| `people` | Names, or `{name, role}` |
| `date` | When it came out |
| `episodes` | For a series. See below |

`episodes` is an array of all of them. Each has `id`, `title`, `season` and
`episode` (both numbers), and can have `plot`, `picture`, `length`, `date` and
`rating`. The app sorts them and makes the seasons. Season 0 is for specials
and comes last. An episode with a `date` in the future isn't shown yet.

#### versions(id)

Optional, with `"versions": true` in `addon.json`. Gives what a film or an
episode can be played from, with the best first: the app plays that one unless
the person picks another.

| Field | |
| --- | --- |
| `id`, `title` | Needed |
| `note` | More about it, over several lines if needed |
| `height` | Lines of the picture, such as `1080` |
| `size` | Bytes |
| `file` | As in `list` of the folders kind |
| `group` | The same text for versions of the same sort. The next episode then plays from the same group |

#### play(id, version)

As in the folders kind. `version` is the `id` of a version, and isn't given
without `"versions": true`. Give `null` if that version is gone: the app then
asks for the versions again and takes the most similar one.

#### search(text)

Gives films, series and videos from everywhere, as `items` does. Needs
`"search": true`.

### Saying that something is missing

Throw an error to say why something didn't work. The person sees its text:

```js
if (reply.status === 401) throw new Error("Wrong user name or password");
```

If some of it worked, give what you have with a notice, which is shown above
it. `list`, `lists`, `search` and `versions` can do this:

```js
return { items: found, notice: "One of the two servers didn't answer" };
```

Web addresses in both are cut down to the server, as the rest might hold
somebody's key.

### Several languages

An add-on can be in one language, whichever you like: write its texts straight
into the two files. This is for one that should speak several.

Put a folder `translations` beside `addon.json`, with a file for each language.
Each text has a key, the same in every file:

```text
addon.json
source.js
translations/en.json
translations/de.json
```

```json
{
  "key-help": "You find it on your account page.",
  "newest": "New",
  "answered": "The site answered {status}"
}
```

In `addon.json`, write the key between percent signs. This works for `name`,
and for the `label`, `help`, `hint` and `options` of a setting:

```json
{ "id": "key", "type": "password", "label": "API key", "help": "%key-help%" }
```

In the script, `t` gives the text, with your values in place of the names in
curly brackets:

```js
const lists = () => [{ id: "new", title: t("newest") }];

throw new Error(t("answered", { status: reply.status }));
```

The app is in `en`, `de`, `es`, `fr`, `ja`, `pl`, `zh-CN` and `zh-TW`. You
don't need all of them. If a text isn't there in the app's language, the
English one is shown, or else one from another of your files.

### What a script can use

The script is ordinary modern JavaScript, but it doesn't run in a browser.
There are no pages, files or timers, and no `URL`, `import` or `require`.
Besides the language itself it has:

| | |
| --- | --- |
| `settings` | What the person entered |
| `app.language` | The language the app is in, such as `en` or `zh-TW` |
| `t(key, values)` | A text from your [translations](#several-languages) |
| `app.format` | `1` |
| `fetch(url, options)` | `options` can have `method`, `headers`, `body` (text) and `timeout` in seconds. The reply has `status`, `ok`, `url`, `headers.get(name)`, `text()` and `json()` |
| `cache.get(key)`, `cache.set(key, value, seconds)` | Keeps anything that can be JSON, for 10 minutes if you don't say. `get` gives `undefined` if there is nothing. It is emptied when the app closes |
| `console.log(…)` | Writes to the app's log |
| `atob`, `btoa` | Base64 |

The script starts afresh for every call, so a variable doesn't last from one to
the next. Use `cache` for that, and also to keep from asking a site the same
thing twice.

Requests go out as `FramePlayerX` with its version. Some sites want to know
whom to write to about an add-on. Send your own `User-Agent` in the `headers`
of `fetch` and `play` to tell them.

#### Limits

| | |
| --- | --- |
| Time for a call | 40 seconds, of which 5 can be spent computing |
| Time for a request | 15 seconds if you don't say, and 60 at most |
| Requests | 8 at the same time, the rest wait. 500 in a call |
| Size of a reply | 16 MB |
| Memory | 192 MB |
| `cache` | 16 MB |
| Items in a folder or list | 5000 |
| The zip | 16 MB, and 4 MB for each file in it |

A script can't start other programs. If you need one, run it as a server on the
device or in the home network, and have the script talk to it.

## Steam Frame notes

What the code relies on about the platform.

### SteamVR and SteamOS

- SteamVR runs **on the headset** and is the OpenXR runtime. FramePlayerX finds
  its manifest and talks to it directly, so there's no Khronos loader to ship.
- Native ARM64 apps run **outside the Steam Linux Runtime** container, so the
  release carries FFmpeg, dav1d and libass in `lib/`, and asks nothing newer
  than glibc 2.28 of the system.
- The controllers have their own interaction profile,
  `/interaction_profiles/valve/frame_controller_valve`, from
  `XR_VALVE_frame_controller_interaction`. Without it SteamVR presents them as
  Touch controllers.
- On a PC the headset's name doesn't say which it is, so the player goes by its
  controllers. Touch, Index and Vive ones have profiles in `fp-xr`. SteamVR maps
  the others it knows, such as Pico's and PlayStation VR2's, to Touch.
- SteamVR runs each app at its own refresh rate, and
  `XR_FB_display_refresh_rate` refuses requests. Setting the app's
  `preferredRefreshRate` with `vrcmd` changes it at once, which is how the
  Display settings do it.
- The eye pictures' size is the app's own, up to 8192 per eye. The per-app
  resolution in SteamVR only changes what it recommends.
- SteamOS mounts only ext4 microSD cards itself, and no USB drives.
  FramePlayerX mounts exFAT, FAT32 and NTFS under `/run/media/steamos/<name>`.
- Apps installed in Developer Mode appear in the Steam library as non-Steam
  games. `frameplayerx-install` writes that entry to `shortcuts.vdf`.

### The hardware decoder

- It is a V4L2 stateful decoder for 4:2:0 H.264 (8-bit), HEVC (8- and 10-bit)
  and, on SteamOS 0.5.10 and later, AV1 (8- and 10-bit). One session takes at
  most 8192×4320.
- Every session open on the driver lowers that, idle ones and encoders too, so
  Steam's recording and browser can leave it busy. `/proc` shows who holds it.
- It writes 10-bit pictures correctly only as Q10C. Asked for NV12, it clamps
  the samples to 8 bits.
- Since SteamOS 0.5.10, all the driver's buffers share one address space of
  about 2.9 GB, each in a slot rounded up to a power of two. An 8192×4096
  10-bit picture (64.8 MiB) takes 128 MiB, and at a DPB of 6 the HEVC
  motion-vector buffer takes 512 MiB.
- To fit, the V4L2 decoder declares a smaller size for the start of such a
  stream, lowers an over-declared 10-bit HEVC level 6.1 DPB from 6 to 5, and
  adds 10-bit picture buffers after CAPTURE `STREAMON`.
- In the log, `V4L2 capture` says how many buffers a video got and why, and
  `V4L2 decoder stalled` where they were when no picture came for 5 seconds.
  The video then carries on in software.

### The GPU

- Turnip applies a fragment density map once per rendering bin, about 576
  pixels wide, so foveation uses a fragment shading rate attachment instead:
  8×8-pixel texels, `R8_UINT` in optimal tiling only, padded to 64 texels. The
  gaze comes from `XR_EXT_eye_gaze_interaction`.
- Turnip has no TP10 images, though the GPU reads TP10. A TP10 texture reads
  wrongly past 2^24 samples, so 10-bit planes are read in overlapping bands.

## Releasing

CI builds, signs and publishes every release. The version comes from the
[conventional commits](https://www.conventionalcommits.org/) since the last
stable tag.

| Release | How to make it | Version |
|---|---|---|
| Stable | Push or merge to `main` | A breaking change (`feat!:`, `BREAKING CHANGE:`) bumps X, a `feat` bumps Y, anything else Z |
| Beta | Run the `ci` workflow on `beta` from the Actions tab | `X.Y.Z-beta.N`, published as a pre-release |
| Alpha | Run it with **Alpha** ticked, on any branch | `X.Y.Z-alpha.N`, left as a draft |
| A version of your choice | Push a `vX.Y.Z` tag, or `vX.Y.Z-anything` for a pre-release | The tag's |

- **A push to `main` releases only if something that ships changed.** Changes to
  Markdown, `docs/`, `site/` and `tools/crash-relay/` alone build nothing.
  Those to `.github/`, `cliff.toml` and git's own files are built but not
  released.
- **A release starts as a draft.** It is published only once every file is in
  and downloads back identical to the one built. A run that fails leaves a
  draft, which the next run of that version replaces.
- **An alpha stays a draft**, which only people with push access see, and no
  installer offers it. Install its zip by hand, and delete the draft once done.
- **A release has** the headset's zip and the PC's, `manifest.json`, which
  offers them as updates, and its signature, the PC version's setup program for
  Windows, `frameplayerx.json` for Frame Control, `frameplayerx-install` for each
  PC, and the Desktop Mode installer, which is the Linux PC's as well, with its
  launchers.
  Its page starts with which file is for what (`tools/release-files.sh`).
- **FFmpeg, the depth model and cargo-xwin are built once**, by the `libraries`
  workflow, when their scripts or the tools they need change. They are kept in
  the `libraries` release, a pre-release that no installer or update check
  offers, under a name that ends in a fingerprint of what they were built from.
  A pull request that changes them adds its build there; one from a fork builds
  them for itself on each run. Any file deleted there is built again when it is
  next needed.
- **The Mac's `frameplayerx-install` is built on Linux**
  (`tools/build-mac-installer.sh`), as GitHub has few Macs, so nothing tests it
  on one.
- **The PC version for Windows is compiled on Linux** as well, by the
  `package-windows` job. The `setup-program` job then starts it on Windows and
  makes its setup program, and lint and tests run there too.

### Setting up once

| Secret | What it is |
|---|---|
| `FP_RELEASE_KEY` | The whole `.key` file from `fp-release keygen`. Its public key goes in `crates/fp-updater/src/lib.rs` (`RELEASE_PUBLIC_KEY`). Keep the key offline otherwise |
| `FP_OPENSUBTITLES_API_KEY` | An OpenSubtitles consumer key with anonymous downloads allowed. Packaging embeds it. Without it, **Find subtitles** says OpenSubtitles is unavailable |
| `DISCORD_WEBHOOK_URL` | A webhook for the announcements channel, where stable and beta releases are posted. Without it, nothing is |
| `SIGNPATH_API_TOKEN` | The API token of SignPath's CI user, for [signing for Windows](#signing-for-windows) |

### Signing for Windows

[SignPath](https://signpath.io) signs the Windows programs, with a certificate of
the SignPath Foundation. After the checks, the `sign-windows` job sends it
`frameplayerx.exe`, `fpdepth.dll` and the Windows `frameplayerx-install`, makes the
setup program from the signed ones, and sends that too. FFmpeg, libass and
FriBidi are others' and stay unsigned.

| Release | Signing policy | Approval |
|---|---|---|
| Alpha | `test-signing`, with a certificate Windows doesn't trust | None |
| Stable and beta | `release-signing` | By hand on SignPath, twice: the programs, then the setup program |

- **It takes two repository variables**: `SIGNPATH_ORGANIZATION_ID`, without
  which nothing is signed, and `SIGNPATH_SIGN_RELEASES`, which is `true` once
  the real certificate is there. Until then only alphas are signed.
- **Once releases are signed, none goes out unsigned.** One that isn't approved
  within 2.5 hours or can't be signed fails, and running its failed jobs again
  asks once more.
- **On SignPath**, the project is `frameplayerx`, linked to the GitHub.com build
  system, with the two policies above and the artifact configurations
  `programs` and `setup`. `packaging/signpath/` has copies of those; a change
  has to be made in both places.
- **On GitHub**, the [SignPath app](https://github.com/apps/signpath) has to be
  installed for this repository, or SignPath refuses the request.
- **SignPath asks for a code signing policy** on the website
  (`site/code-signing.html`, linked in the footer), in the README and on each
  release's page. Keep the people named in the first two up to date.
- **SignPath signs only files with our name and the release's version** in their
  properties. All three programs and the setup program have them.
- **`fpdepth.dll` is signed once** for each change to it. The first stable or beta
  release after one builds it, as only what the run itself built may be signed,
  and keeps the signed one in the `libraries` release as `fpdepth-signed-…`. The
  releases after it use that one, so its properties show the version it was
  signed for. To have it signed again, delete it there.

### What's New

The first start after an upgrade lists what changed since the version before,
in plain words. Each `feat`, `fix` and `perf` commit adds a file to
`crates/frameplayerx/whats-new/`, named for the change:

```json
{
  "kind": "feat",
  "en": "Download videos from your media servers and network shares to the headset or its microSD card, and watch them without a connection. You'll find them under Downloads in Sources.",
  "de": "…", "es": "…", "fr": "…", "pl": "…", "ja": "…", "zh-CN": "…", "zh-TW": "…"
}
```

- `kind` is `feat`, `fix` or `perf`.
- Write for someone who isn't technical: what they can do now, or what stopped
  going wrong, and where it is in the menus. Leave codecs, caches and other
  internals to the commit subject.
- Fill in every language, machine-translated, in the same commit.
  `cargo test -p frameplayerx whats_new` checks that none is missing.
- A later commit on the same branch that changes the feature edits its file.
  Rewording a file that has shipped doesn't show it again, but changes it on the
  [website](#the-website).

Packaging runs `tools/whats-new.sh`, which gives each file the first version
that shipped it, from the release tags. Local builds show no What's New;
`whats-new [FROM]` in a preview script shows every file.

### How updates are found

The app and `frameplayerx-install` read the [website's](#the-website) copy of
GitHub's release list (`/updates/releases`), and GitHub's own only when that
fails. GitHub allows 60 requests an hour from one network without a token,
which a shared address can use up. Stable takes the highest version without a
`-` part, and Beta the highest of all. Only releases whose manifest is signed
with the release key are installed.

### Install buttons

The README's install buttons are images in `assets/`, because GitHub strips the
HTML button Frame Control publishes. They point at the latest release, so they
need no change per release. GitHub also drops links that open apps, so the
Frame Control button opens
[frameplayerx.org.uk/frame-control](https://frameplayerx.org.uk/frame-control),
which opens `frame-control://`. The website's own pages link to that directly.

### Dependencies

CI runs only GitHub's own Actions. Dependabot opens one pull request a month
with the crates' compatible updates, Rust, the tools and the Actions. When a
new Rust's clippy finds something, fix it on that branch. A breaking crate
upgrade is made by hand.

## Website and crash reports

One Cloudflare Worker, in `tools/crash-relay/`, serves the website and takes
crash reports.

| Address | What it does |
|---|---|
| `https://frameplayerx.org.uk` | Serves the website |
| `GET /updates/releases` | A copy of GitHub's release list, for update checks, kept for 5 minutes |
| `GET /download/windows` | Leads to the latest stable release's setup program for Windows PCs, whose name has the version |
| `GET /updates/downloads-badge` | The total downloads, for the README's badge, refreshed every 30 minutes. The number never drops, even when a release is deleted |
| `POST /report` | Files a [crash report](#crash-reports) |

The `workers.dev` address stays active for copies of the app that use it.

### The website

`site/` holds the pages. The user guide (`/guide`) and this guide
(`/developers`) are made from `docs/USER-GUIDE.md` and `docs/DEVELOPMENT.md`
when the site is built, with a page for each `## ` section, so edit the
Markdown. Links to other files in the repository go to GitHub. The credits page
(`/credits`) is the README's Credits section. The What's new page
(`/changelog`) lists every stable release's [What's New](#whats-new) lines, and
the home page links to it with the newest one's number. Both read the release
tags, so building the site needs the whole history and its tags.

To see it on your computer, with Node.js 24, run this from the repository's
root:

```sh
npm ci --prefix tools/crash-relay --ignore-scripts   # once: the Markdown renderer
node tools/crash-relay/build-site.mjs                # again after each edit
npx --yes wrangler@4.161.0 dev --config tools/crash-relay/wrangler.toml
```

- The build script writes `dist/website/`: the pages, the logo, the app's font,
  `install.sh`, a zip of each example add-on and `sitemap.xml`.
- The header and footer are in `site/parts/`, and the build script puts them on
  every page.
- The privacy page (`site/privacy.html`) lists everything the app connects to,
  so change it when that changes.
- The guides' search box (`site/search.js`) runs in the reader's browser. The
  build script lists each guide's text for it, in `search.json`.
- `site/_redirects` sends old addresses to where their content went.

Every page but this guide is in the app's eight languages, each under its own
address (`/de/guide`). That includes the user guide and the README's Credits.

- `site/i18n/<language>.po` holds each translation, a paragraph or label at a
  time, by its English text. A text that has changed shows in English until it
  is translated again, so translate it in the same commit.
- `node tools/crash-relay/build-site.mjs --update` puts new and changed texts
  into those files, and takes out the ones no longer used.
- `--check` lists what isn't translated, menu names that aren't the app's own
  in that language, and links, code or placeholders that differ from the
  English.
- Links to a heading (`#the-control-bar`) are the English ones in every
  language.
- `translate="no"` on an element leaves it in English. Text that a script shows
  goes in a `data-say-` attribute in the HTML, so that it is translated too.
- The languages are in `LANGUAGES` in `tools/crash-relay/languages.mjs`. A new
  one also needs its common words in `FILLERS` in `site/search.js`.

`.github/workflows/cloudflare.yml` deploys changes on `main`, and CI runs it
again after a stable release, whose tag the What's new page needs. It needs the
`CLOUDFLARE_ACCOUNT_ID` Actions variable and the `CLOUDFLARE_API_TOKEN` secret,
a token that may edit Workers and Workers KV Storage in the account, read the
zone and manage its Worker routes. The first deploy creates the KV storage that
keeps the download count. To deploy by hand, sign in with
`npx --yes wrangler@4.161.0 login` and replace `dev` with `deploy` above.

Cloudflare's addresses are shared, so the Worker needs a GitHub token to read
the release list. Make a fine-grained one with **Public repositories
(read-only)** access and no permissions, and store it with
`npx --yes wrangler@4.161.0 secret put RELEASES_TOKEN --config tools/crash-relay/wrangler.toml`.
Without it, `GITHUB_TOKEN` is used.

### Crash reports

When the log of the run before ends in a panic or a fatal signal, the next
start offers to send a report. **Send diagnostics** in Settings › About sends
the same kind of report about any problem. Nothing is sent unless the user
chooses to.

- **What's in it:** the app and system versions, what happened, and part of the
  log. Diagnostics add what the user wrote, the open video's stream and decoder
  counters, the kinds of source, and `settings.json`.
- **What's taken out** (`crates/frameplayerx/src/crash.rs`): video titles and
  locations, everything in `sources.json`, haptic devices, URLs, IP and email
  addresses, paths under home and media folders, and media file names. Each is
  replaced by a placeholder such as `<video 1>`.
- **Where it goes:** the Worker files it as an issue in a private repository,
  so the GitHub token never ships in the app. The app shows the issue's number
  as the reference (`D-142`).
- **How long it's kept:** once a day the Worker permanently deletes reports sent
  more than 90 days ago (`KEPT_DAYS` in `worker.js`). The privacy page says 90
  days too, so change both.

To set up a relay, once:

1. Create a private repository for the reports (`REPO` in
   `tools/crash-relay/wrangler.toml`).
2. Create a fine-grained GitHub token for that repository only, with **Issues:
   Read and write**.
3. Deploy [the website](#the-website), then store the token with
   `npx --yes wrangler@4.161.0 secret put GITHUB_TOKEN --config tools/crash-relay/wrangler.toml`.
   Leave the Worker's logs off: the relay uses the sender's address only to
   limit reports to 5 a minute.
4. For a relay of your own, point `REPORT_URL` in
   `crates/frameplayerx/src/crash.rs` to its address plus `/report`. Without one
   (`None`), the app never offers to send anything.

Deploy a changed relay before the app that needs it ships. To test it:

```sh
curl -X POST <url>/report -d '{}'   # expect 400, and no issue
curl -X POST <url>/report -d '{"app":"frameplayerx","version":"test","summary":"test","text":"test"}'   # expect 201, and an issue
```

In a preview script, `crash-report` and `diagnostics [shown] WORDS` open the
two pages.

## Artwork

### The logo

`assets/logo.svg` is the logo. After changing it, run
`python3 tools/make-artwork.py` to render the Steam library artwork in
`assets/steam/` from it (needs Pillow and `rsvg-convert`).

### Cinema rooms

The rooms (Classic, Luxe, Grand, Den and Park) are in `crates/fp-render/rooms/`, and
`crates/fp-render/build.rs` embeds them in the binary. Scripts in
`tools/cinema/` model them in Blender and bake their lighting into textures:

| Room | Script | Also needs |
|---|---|---|
| Classic | `make_cinema.py --room classic` | |
| Luxe | `make_cinema.py --room luxe` | `--seat-model`, the recliner's `scene.gltf` |
| Grand | `make_grand.py` | |
| Den | `make_den.py` | `--models`, the folder of downloaded parts |
| Park | `make_park.py` | `--models`, the same |

```bash
blender -b --factory-startup --python tools/cinema/make_cinema.py -- \
  --room classic --out "$PWD/crates/fp-render/rooms/classic" --export
blender -b --factory-startup --python tools/cinema/make_cinema.py -- \
  --room luxe --seat-model "$PWD/target/cinema-models/recliner/scene.gltf" \
  --out "$PWD/crates/fp-render/rooms/luxe" --export
blender -b --factory-startup --python tools/cinema/make_grand.py -- \
  --out "$PWD/crates/fp-render/rooms/grand" --export
blender -b --factory-startup --python tools/cinema/make_den.py -- \
  --models "$PWD/target/cinema-models" \
  --out "$PWD/crates/fp-render/rooms/den" --export
blender -b --factory-startup --python tools/cinema/make_park.py -- \
  --models "$PWD/target/cinema-models" \
  --out "$PWD/crates/fp-render/rooms/park" --export
```

- `--preview` renders stills instead.
- `--check DIR` with `--export`, for the Den, renders it again from the baked
  textures alone, as the player draws the room.
- `--seats-only` with `--export` makes only the Luxe's recliners again, in a few
  minutes.
- Exporting the Classic, the Luxe or the Den leaves out its film light: add it
  afterwards.

### Film light

The picture on the screen lights every room but the Park in its own colours
(`fp-render/src/film.rs`). The screen is split into six parts, and each part's
mean colour is measured along with screen glow's. How much of its light reaches
each corner of the room is baked beforehand, so the vertex shader only adds up a
few colours. It is matte light: nothing in it moves with the head.

`make_grand.py` bakes it with the room. For the others, `film_light.py` adds it
to the files already exported, and leaves their baked textures as they are:

```bash
blender -b --factory-startup --python tools/cinema/film_light.py -- \
  --room classic --out "$PWD/crates/fp-render/rooms/classic"
blender -b --factory-startup --python tools/cinema/film_light.py -- \
  --room luxe --seat-model "$PWD/target/cinema-models/recliner/scene.gltf" \
  --out "$PWD/crates/fp-render/rooms/luxe"
blender -b --factory-startup --python tools/cinema/film_light.py -- \
  --room den --models "$PWD/target/cinema-models" \
  --out "$PWD/crates/fp-render/rooms/den"
```

`film_gain` in `params.json` sets how strong it is in a room, without baking
again. After changing a room's colours or shapes, compare it with film light on
and off: a dark surface that reflects little shows none of it.

### Downloaded models

These go into `target/cinema-models`. Sketchfab needs an account; the others
don't. Everything from Poly Haven, ambientCG and the Art Institute is CC0, and
the Sketchfab models are CC-BY 4.0.

| Folder | What to download |
|---|---|
| `recliner/` | The Luxe's [Recliner Brown_Leather](https://sketchfab.com/3d-models/recliner-brown-leather-4e3e06cf74fe48c8b7472a3549f6b5d2) by Puneet Sharma, as glTF |
| `couch/` | The Den's [Couch Sofa](https://sketchfab.com/3d-models/couch-sofa-4c21287f43c24e91a79f983dab90f771) by Pixion, as glTF |
| `coat/` | [Wool Coat](https://sketchfab.com/3d-models/wool-coat-216b5f7332b5475099c930c29acf9f37) by 3DECraft, as glTF |
| `hat-scarf/` | [Hanger with hat and scarf](https://sketchfab.com/3d-models/hanger-with-hat-and-scarf-fed658f0bdca4f6c9aca90d42522fa11) by Farkhad, as glTF |
| `polyhaven/<asset>/` | Each [Poly Haven](https://polyhaven.com/) model the scripts import, as glTF with 2k textures, from `https://api.polyhaven.com/files/<asset>` |
| `ambientcg/<material>/` | [ambientCG](https://ambientcg.com/)'s `WoodFloor015`, `Plaster001`, `Carpet016`, `Marble012` and `Wood095` for the Den and `Grass004` for the Park, the 2K-JPG zips unpacked |
| `art/` | `stieglitz_flatiron.jpg` and `stieglitz_fifth_avenue.jpg`: artworks 66315 and 66718 of the Art Institute of Chicago, from `https://www.artic.edu/iiif/2/<image_id>/full/843,/0/default.jpg` with an `AIC-User-Agent` header |
| `art/` | `kiara_1_dawn.jpg` and `moonlit_golf.jpg`: the tonemapped JPGs of those Poly Haven panoramas |
| `art/` | [`Empire_State_Building_at_night.jpg`](https://commons.wikimedia.org/wiki/File:Empire_State_Building_at_night.jpg), Carol M. Highsmith's photograph (public domain) |
| `fonts/` | `Limelight-Regular.ttf` and `AmaticSC-Bold.ttf` from [Google Fonts](https://fonts.google.com/) (OFL) |

### Room files

| File | What it is |
|---|---|
| `cinema.bin` | The meshes (`FPXC` version 4), each drawn at a list of places, such as one seat at every seat |
| `cinema-hall.jpg` | The room's baked texture |
| `props.jpg` | The seats' or the furniture's |
| `near.jpg` | What is nearest the eyes: the Den's sofa, and what goes with you in the Park |
| `film.bin` | Film light: how much of each part of the screen's light reaches each vertex of `cinema.bin`, in the same order |
| `cinema-hall-own.jpg`, `props-own.jpg`, `near-own.jpg` | Film light: how bright the surfaces on those textures are themselves, in grey |
| `detail.png` | Tiling patterns (fabric, carpet, leather) laid over the others, finer than they can hold |
| `sky.png` | The Park's sky: where trees hide it (red) and where a light shines among them (green) |
| `params.json` | Where things are, in metres, with the origin at one seat's eyes looking along -Z |

The fields of `params.json`; those marked "optional" are in some rooms only:

| Field | What it is |
|---|---|
| `screen_width`, `screen_height`, `screen_center` | The screen |
| `max_curvature` | The screen's deepest curve, 1 over its radius, where Curvature is 1 |
| `seats` | The eyes of each row's middle seat, front row first. The Row setting counts them |
| `screens` | Optional: the sizes the screen comes in, smallest first, each with the `mesh` that is its panel |
| `distances` | Optional: how near the screen and how far from it you may sit, in a room without rows |
| `yours` | Optional: the meshes that go with you, such as the Park's blanket |
| `sky` | Optional: the mesh of the sky, which the player draws last (`shaders/stars.wgsl`) |
| `dimmed` | Optional: how much of the room's light stays with the house lights down, 0.042 unless given |
| `film_gain` | Optional: how much brighter than a real screen's its light on the room is, 1 unless given |
| `near` | Optional: how near your eyes the room is cut off, 0.05 m unless given |

- A vertex's last byte is how much of its light goes out altogether with the
  house lights, as the Park's lanterns do.
- The player draws one sample a pixel, and anything thinner sparkles as the
  head moves. That is why the Park's grass is a picture of blades that moves
  with you, and the food van's shelves and signs are painted onto flat sheets.
