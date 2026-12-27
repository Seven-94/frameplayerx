//! Linux's part of the app's window ([`crate::platform::pc::window`]), through X11:
//! every desktop has it, Wayland ones through XWayland, and SteamVR needs it
//! too.

use crate::input::evdev::{KmEvent, RawMouseButton, XkbTranslator};
use crate::input::km_bindings::{KeyCode, Modifiers, MouseBtn};
use crate::platform::pc::launcher::{self, Launcher, Part};
use crate::platform::pc::picture::Picture;
use crate::platform::pc::window::{self as shared, GAP, MARGIN, SIZE, TEXT_SIZE, push};
use crate::ui::theme;
use cosmic_text::{
    Align, Attrs, Buffer, Color, Ellipsize, EllipsizeHeightLimit, Family, FontSystem, Metrics,
    Shaping, SwashCache, Weight, Wrap,
};
use fp_core::sync::lock;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::image::{BitsPerPixel, ColorComponent, Image, ImageOrder, PixelLayout, ScanlinePad};
use x11rb::properties::{WmClass, WmHints, WmHintsState, WmSizeHints, WmSizeHintsSpecification};
use x11rb::protocol::Event;
use x11rb::protocol::xinput::{
    self, ConnectionExt as _, DeviceClassData, RawMotionEvent, ValuatorMode, XIEventMask,
};
use x11rb::protocol::xkb::{self, ConnectionExt as _, PerClientFlag};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ButtonPressEvent, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _,
    CreateGCAux, CreateWindowAux, Cursor, EventMask, FocusInEvent, Gcontext, GrabMode, GrabStatus,
    KeyPressEvent, NotifyDetail, NotifyMode, PropMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The first part of `WM_CLASS`, and the second.
const CLASS: &str = "frameplayerx";
/// How long to leave the mouse be after another program had hold of it.
const TRY_AGAIN: Duration = Duration::from_millis(250);

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_ICON,
        _NET_CLIENT_LIST,
        _NET_ACTIVE_WINDOW,
        FRAMEPLAYERX_LOOK,
        FRAMEPLAYERX_REDRAW,
    }
}

/// The open window, for every thread.
struct Open {
    conn: RustConnection,
    root: Window,
    window: Window,
    atoms: Atoms,
}

static OPEN: OnceLock<Open> = OnceLock::new();
/// Shown in place of what the app is doing.
static PROBLEM: Mutex<Option<String>> = Mutex::new(None);

impl Open {
    /// Wakes the window's thread with `message`.
    fn wake(&self, message: Atom) -> Result<()> {
        let event = ClientMessageEvent::new(32, self.window, message, [0; 5]);
        self.conn
            .send_event(false, self.window, EventMask::NO_EVENT, event)?;
        Ok(self.conn.flush()?)
    }
}

fn with_window(what: impl FnOnce(&Open) -> Result<()>) {
    if let Some(open) = OPEN.get()
        && let Err(e) = what(open)
    {
        log::debug!("window: {e}");
    }
}

/// Opens the window, says with `made` whether it could, and answers its
/// messages until it is gone.
pub fn run(made: impl FnOnce(bool)) {
    let view = View::open();
    made(view.is_ok());
    if let Err(e) = view.and_then(View::answer) {
        log::warn!("window: {e}");
    }
}

/// Shows the launcher, or what [`shared::text`] says now.
pub fn redraw() {
    with_window(|w| w.wake(w.atoms.FRAMEPLAYERX_REDRAW));
}

pub fn hide() {
    with_window(|w| {
        w.conn.unmap_window(w.window)?;
        Ok(w.conn.flush()?)
    });
}

/// Has the window look again at what it is to do.
pub fn look() {
    with_window(|w| w.wake(w.atoms.FRAMEPLAYERX_LOOK));
}

/// Shows the window of the copy that is open already.
pub fn show_other() {
    let show = || -> Result<()> {
        let (conn, screen) = RustConnection::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let atoms = Atoms::new(&conn)?.reply()?;
        let windows = conn
            .get_property(
                false,
                root,
                atoms._NET_CLIENT_LIST,
                AtomEnum::WINDOW,
                0,
                4096,
            )?
            .reply()?;
        for window in windows.value32().into_iter().flatten() {
            let class = WmClass::get(&conn, window)?.reply();
            if matches!(class, Ok(Some(c)) if c.class() == CLASS.as_bytes()) {
                bring_to_front(&conn, root, window, &atoms)?;
            }
        }
        Ok(conn.sync()?)
    };
    if let Err(e) = show() {
        eprintln!("window: {e}");
    }
}

/// Asks the desktop to, as its own taskbar does.
fn bring_to_front(
    conn: &RustConnection,
    root: Window,
    window: Window,
    atoms: &Atoms,
) -> Result<()> {
    const A_TASKBAR: u32 = 2;
    let ask = ClientMessageEvent::new(
        32,
        window,
        atoms._NET_ACTIVE_WINDOW,
        [A_TASKBAR, x11rb::CURRENT_TIME, 0, 0, 0],
    );
    let to = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
    conn.send_event(false, root, to, ask)?;
    Ok(())
}

/// Says why the app can't go on, on the PC's screen, until the viewer closes
/// the window.
pub fn tell(problem: &str) {
    *lock(&PROBLEM) = Some(problem.into());
    shared::set_closed(false);
    let mut shown = false;
    with_window(|w| {
        w.conn.map_window(w.window)?;
        bring_to_front(&w.conn, w.root, w.window, &w.atoms)?;
        w.wake(w.atoms.FRAMEPLAYERX_REDRAW)?;
        shown = true;
        Ok(())
    });
    while shown && !shared::closed() {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The window's own thread's.
struct View {
    open: &'static Open,
    fonts: Fonts,
    /// Pixels to a point.
    scale: f32,
    /// Where the launcher's parts begin, under the text, in points.
    parts_top: f32,
    gc: Gcontext,
    screen_pixels: PixelLayout,
    picture: Image<'static>,
    no_cursor: Cursor,
    /// The mouse is kept in the window, and moves the app's dot.
    held: bool,
    tried: Option<Instant>,
    keyboard: Option<XkbTranslator>,
    keys_down: Vec<u8>,
    /// Whether each mouse says how far it moved, not where it is.
    relative: HashMap<xinput::DeviceId, bool>,
}

impl View {
    fn open() -> Result<View> {
        let (conn, screen) = RustConnection::connect(None)?;
        let screen = conn.setup().roots[screen].clone();
        let atoms = Atoms::new(&conn)?.reply()?;
        let visual = screen
            .allowed_depths
            .iter()
            .flat_map(|d| &d.visuals)
            .find(|v| v.visual_id == screen.root_visual)
            .ok_or("no visual")?;
        let screen_pixels = PixelLayout::from_visual_type(*visual)?;
        let settings = x11rb::resource_manager::new_from_default(&conn)?;
        let dpi = settings.get_value("Xft.dpi", "").ok().flatten();
        let scale = dpi.map_or(1.0, |dpi: f32| (dpi / 96.0).clamp(1.0, 4.0));

        let window = conn.generate_id()?;
        let mut events = EventMask::EXPOSURE
            | EventMask::STRUCTURE_NOTIFY
            | EventMask::FOCUS_CHANGE
            | EventMask::KEY_PRESS
            | EventMask::KEY_RELEASE;
        if launcher::shown(|_| ()).is_some() {
            events |= EventMask::BUTTON_PRESS | EventMask::POINTER_MOTION | EventMask::LEAVE_WINDOW;
        }
        let background = shared::BACKGROUND.map(|c| u16::from(c) * 257);
        let look = CreateWindowAux::new()
            .background_pixel(screen_pixels.encode(background.into()))
            .event_mask(events);
        let (width, height) = (pixels(SIZE.0, scale), pixels(SIZE.1, scale));
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            screen.root,
            0,
            0,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &look,
        )?;
        let title = b"FramePlayerX";
        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title,
        )?;
        conn.change_property8(
            PropMode::REPLACE,
            window,
            atoms._NET_WM_NAME,
            atoms.UTF8_STRING,
            title,
        )?;
        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            format!("{CLASS}\0{CLASS}\0").as_bytes(),
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            window,
            atoms.WM_PROTOCOLS,
            AtomEnum::ATOM,
            &[atoms.WM_DELETE_WINDOW],
        )?;
        conn.change_property32(
            PropMode::REPLACE,
            window,
            atoms._NET_WM_ICON,
            AtomEnum::CARDINAL,
            &icon()?,
        )?;
        WmHints {
            input: Some(true),
            initial_state: Some(WmHintsState::Normal),
            ..WmHints::new()
        }
        .set(&conn, window)?;

        let gc = conn.generate_id()?;
        conn.create_gc(gc, window, &CreateGCAux::new().graphics_exposures(0))?;
        let (dot, no_cursor) = (conn.generate_id()?, conn.generate_id()?);
        conn.create_pixmap(1, dot, window, 1, 1)?;
        conn.create_cursor(no_cursor, dot, dot, 0, 0, 0, 0, 0, 0, 0, 0)?;

        // Without either the window still shows, and types.
        if let Err(e) = follow_mice(&conn, screen.root) {
            log::warn!("mouse: {e}");
        }
        if let Err(e) = tell_repeats(&conn) {
            log::warn!("keyboard: {e}");
        }
        let open = OPEN.get_or_init(|| Open {
            conn,
            root: screen.root,
            window,
            atoms,
        });
        let mut view = View {
            open,
            fonts: Fonts::load(),
            scale,
            parts_top: 0.0,
            gc,
            screen_pixels,
            picture: Image::allocate_native(1, 1, screen.root_depth, open.conn.setup())?,
            no_cursor,
            held: false,
            tried: None,
            keyboard: None,
            keys_down: Vec::new(),
            relative: HashMap::new(),
        };
        view.draw()?;
        open.conn.map_window(window)?;
        bring_to_front(&open.conn, open.root, window, &open.atoms)?;
        open.conn.flush()?;
        Ok(view)
    }

    fn answer(mut self) -> Result<()> {
        let Open {
            conn,
            window,
            atoms,
            ..
        } = self.open;
        loop {
            match conn.wait_for_event()? {
                Event::Expose(_) => self.put()?,
                Event::ClientMessage(m) if m.type_ == atoms.FRAMEPLAYERX_REDRAW => {
                    self.draw()?;
                    self.put()?;
                }
                Event::ClientMessage(m)
                    if m.type_ == atoms.WM_PROTOCOLS
                        && m.data.as_data32()[0] == atoms.WM_DELETE_WINDOW =>
                {
                    self.close()?;
                }
                Event::DestroyNotify(e) if e.window == *window => return Ok(()),
                Event::FocusIn(e) if is_ours(&e) => {
                    // The layout may have changed since.
                    self.keyboard = XkbTranslator::of_the_screen();
                    shared::set_front(true);
                }
                Event::FocusOut(e) if is_ours(&e) => {
                    self.keys_down.clear();
                    shared::set_front(false);
                }
                Event::MappingNotify(_) => self.keyboard = XkbTranslator::of_the_screen(),
                Event::KeyPress(e) => self.key(&e, true)?,
                Event::KeyRelease(e) => self.key(&e, false)?,
                Event::ButtonPress(e) if self.held => mouse_events(&e, true, push),
                Event::ButtonPress(e) if e.detail == 1 => {
                    self.point(Some([e.event_x, e.event_y]))?;
                    if launcher::shown(Launcher::press).is_some() {
                        self.draw()?;
                        self.put()?;
                    }
                }
                Event::MotionNotify(e) => self.point(Some([e.event_x, e.event_y]))?,
                Event::LeaveNotify(_) => self.point(None)?,
                Event::ButtonRelease(e) if self.held => mouse_events(&e, false, push),
                Event::XinputRawMotion(e) if self.held => self.moved(&e)?,
                Event::Error(e) => log::debug!("window: {e:?}"),
                _ => {}
            }
            self.hold(shared::holds_mouse())?;
        }
    }

    /// The mouse is at `at`, which shows on the launcher's parts.
    fn point(&mut self, at: Option<[i16; 2]>) -> Result<()> {
        let at = at.map(|a| a.map(|v| f32::from(v) / self.scale));
        let changed = launcher::shown(|l| l.point(self.parts_top, at));
        if changed == Some(true) {
            self.draw()?;
            self.put()?;
        }
        Ok(())
    }

    /// The app closes the headset's side first.
    fn close(&mut self) -> Result<()> {
        shared::set_closed(true);
        self.hold(false)?;
        self.open.conn.unmap_window(self.open.window)?;
        Ok(self.open.conn.flush()?)
    }

    /// Keeps the mouse in the window, unseen, or lets it go.
    fn hold(&mut self, on: bool) -> Result<()> {
        if self.held == on {
            return Ok(());
        }
        let conn = &self.open.conn;
        if !on {
            conn.ungrab_pointer(x11rb::CURRENT_TIME)?;
            conn.flush()?;
            self.held = false;
            return Ok(());
        }
        // The desktop has the mouse while its button is down on the title,
        // say: its next motion comes back here.
        if self.tried.is_some_and(|at| at.elapsed() < TRY_AGAIN) {
            return Ok(());
        }
        self.tried = Some(Instant::now());
        let grab = conn
            .grab_pointer(
                false,
                self.open.window,
                EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                self.open.window,
                self.no_cursor,
                x11rb::CURRENT_TIME,
            )?
            .reply()?;
        self.held = grab.status == GrabStatus::SUCCESS;
        Ok(())
    }

    /// Passes on how far a mouse moved, in its own counts.
    fn moved(&mut self, e: &RawMotionEvent) -> Result<()> {
        let relative = match self.relative.get(&e.sourceid) {
            Some(&known) => known,
            None => {
                let relative = self.moves_by_counts(e.sourceid)?;
                self.relative.insert(e.sourceid, relative);
                relative
            }
        };
        let [dx, dy] = motion(e);
        if relative && (dx, dy) != (0.0, 0.0) {
            push(KmEvent::MouseMove { dx, dy });
        }
        Ok(())
    }

    fn moves_by_counts(&self, mouse: xinput::DeviceId) -> Result<bool> {
        let found = self.open.conn.xinput_xi_query_device(mouse)?.reply()?;
        let mut classes = found.infos.iter().flat_map(|i| &i.classes);
        Ok(classes.any(|c| {
            matches!(&c.data, DeviceClassData::Valuator(v)
                if v.number == 0 && v.mode == ValuatorMode::RELATIVE)
        }))
    }

    fn key(&mut self, e: &KeyPressEvent, pressed: bool) -> Result<()> {
        let repeat = pressed && self.keys_down.contains(&e.detail);
        self.keys_down.retain(|&k| k != e.detail);
        if pressed {
            self.keys_down.push(e.detail);
        }
        let state = u16::from(e.state);
        // X numbers keys as Linux does, from 8.
        let place = u16::from(e.detail).saturating_sub(8);
        let mods = modifiers(state);
        let text = self
            .keyboard
            .as_mut()
            .filter(|_| pressed)
            .and_then(|k| k.text(place, state & 0xff, state >> 13 & 3))
            .filter(|_| !mods.ctrl && !mods.alt);
        let Some(code) = KeyCode::from_evdev(place).filter(|k| !is_the_desktops(*k)) else {
            return Ok(());
        };
        let dismissed = matches!(code, KeyCode::Enter | KeyCode::Escape | KeyCode::Space);
        if pressed && dismissed && lock(&PROBLEM).is_some() {
            return self.close();
        }
        if pressed && launcher::shown(|l| l.key(code)).is_some() {
            self.draw()?;
            return self.put();
        }
        push(KmEvent::Key {
            code,
            mods,
            pressed,
            repeat,
            text,
        });
        Ok(())
    }

    /// Draws the window's picture, and makes the window as tall as it.
    fn draw(&mut self) -> Result<()> {
        let problem = lock(&PROBLEM).clone();
        let launcher = launcher::shown(|l| l.clone());
        let (title, rest) = match &problem {
            Some(p) => p.split_once("\n\n").unwrap_or((p, "")),
            None => shared::text(),
        };
        let width = pixels(SIZE.0, self.scale);
        let least = pixels(SIZE.1, self.scale);
        let launcher = launcher.as_ref();
        let (picture, top) = self
            .fonts
            .picture(title, rest, launcher, self.scale, width, least);
        self.parts_top = top;
        let (height, rgb) = (picture.height as u16, picture.pixels);
        let data = rgb.iter().flat_map(|&[r, g, b]| [b, g, r, 0]).collect();
        let ours = PixelLayout::new(
            ColorComponent::new(8, 16)?,
            ColorComponent::new(8, 8)?,
            ColorComponent::new(8, 0)?,
        );
        let picture = Image::new(
            width,
            height,
            ScanlinePad::Pad32,
            24,
            BitsPerPixel::B32,
            ImageOrder::LsbFirst,
            Cow::Owned(data),
        )?;
        let conn = &self.open.conn;
        self.picture = picture
            .reencode(ours, self.screen_pixels, conn.setup())?
            .into_owned();
        let size = (i32::from(width), i32::from(height));
        WmSizeHints {
            size: Some((WmSizeHintsSpecification::ProgramSpecified, size.0, size.1)),
            min_size: Some(size),
            max_size: Some(size),
            ..WmSizeHints::new()
        }
        .set_normal_hints(conn, self.open.window)?;
        let size = ConfigureWindowAux::new()
            .width(u32::from(width))
            .height(u32::from(height));
        conn.configure_window(self.open.window, &size)?;
        Ok(())
    }

    fn put(&self) -> Result<()> {
        let conn = &self.open.conn;
        self.picture.put(conn, self.open.window, self.gc, 0, 0)?;
        Ok(conn.flush()?)
    }
}

fn pixels(points: i32, scale: f32) -> u16 {
    (points as f32 * scale).round() as u16
}

/// The app's icon, as desktops want it: its width and height, then its
/// pixels as `0xAARRGGBB`.
fn icon() -> Result<Vec<u32>> {
    const ICON: &[u8] = include_bytes!("../../../../../assets/steam/icon.png");
    let icon = image::load_from_memory(ICON)?
        .thumbnail(128, 128)
        .into_rgba8();
    let pixels = icon
        .pixels()
        .map(|&image::Rgba([r, g, b, a])| u32::from_be_bytes([a, r, g, b]));
    Ok([icon.width(), icon.height()]
        .into_iter()
        .chain(pixels)
        .collect())
}

/// Has every mouse's own motion reported here, whatever window it is over.
fn follow_mice(conn: &RustConnection, root: Window) -> Result<()> {
    conn.extension_information(xinput::X11_EXTENSION_NAME)?
        .ok_or("no XInput")?;
    conn.xinput_xi_query_version(2, 2)?.reply()?;
    let motion = xinput::EventMask {
        deviceid: xinput::Device::ALL_MASTER.into(),
        mask: vec![XIEventMask::RAW_MOTION],
    };
    conn.xinput_xi_select_events(root, &[motion])?.check()?;
    Ok(())
}

/// Has a key held down reported as pressed again and again, not as let go
/// in between.
fn tell_repeats(conn: &RustConnection) -> Result<()> {
    conn.extension_information(xkb::X11_EXTENSION_NAME)?
        .ok_or("no XKB")?;
    conn.xkb_use_extension(1, 0)?.reply()?;
    let flag = PerClientFlag::DETECTABLE_AUTO_REPEAT;
    let none = xkb::BoolCtrl::from(0u32);
    conn.xkb_per_client_flags(xkb::ID::USE_CORE_KBD.into(), flag, flag, none, none, none)?
        .reply()?;
    Ok(())
}

/// Whether the window itself got or lost the keyboard, not to a shortcut of
/// the desktop's for a moment.
fn is_ours(e: &FocusInEvent) -> bool {
    !matches!(e.mode, NotifyMode::GRAB | NotifyMode::UNGRAB)
        && !matches!(
            e.detail,
            NotifyDetail::POINTER | NotifyDetail::POINTER_ROOT | NotifyDetail::INFERIOR
        )
}

fn modifiers(state: u16) -> Modifiers {
    Modifiers {
        shift: state & 1 != 0,
        ctrl: state & 4 != 0,
        alt: state & 8 != 0,
    }
}

/// The desktop itself turns the sound up and down.
fn is_the_desktops(key: KeyCode) -> bool {
    matches!(key, KeyCode::Mute | KeyCode::VolumeUp | KeyCode::VolumeDown)
}

/// How far a mouse moved right and down, before the desktop's own speed.
fn motion(e: &RawMotionEvent) -> [f32; 2] {
    let has = |axis: usize| {
        e.valuator_mask
            .get(axis / 32)
            .is_some_and(|m| m >> (axis % 32) & 1 == 1)
    };
    let mut values = e
        .axisvalues_raw
        .iter()
        .map(|v| (f64::from(v.integral) + f64::from(v.frac) / 4_294_967_296.0) as f32);
    // Only the axes that changed have one.
    [0, 1].map(|axis| if has(axis) { values.next() } else { None }.unwrap_or(0.0))
}

/// What a button did: X has the wheel's notches as buttons too.
fn mouse_events(e: &ButtonPressEvent, pressed: bool, mut push: impl FnMut(KmEvent)) {
    let button = match e.detail {
        1 => RawMouseButton::Left,
        2 => RawMouseButton::Other(MouseBtn::Middle),
        3 => RawMouseButton::Other(MouseBtn::Right),
        8 => RawMouseButton::Other(MouseBtn::Back),
        9 => RawMouseButton::Other(MouseBtn::Forward),
        wheel => {
            let (dx, dy) = match wheel {
                4 => (0.0, 1.0),
                5 => (0.0, -1.0),
                6 => (-1.0, 0.0),
                7 => (1.0, 0.0),
                _ => return,
            };
            if pressed {
                push(KmEvent::MouseWheel { dx, dy });
            }
            return;
        }
    };
    push(KmEvent::MouseButton {
        button,
        pressed,
        mods: modifiers(e.state.into()),
    });
}

/// What the window's text is drawn with.
struct Fonts {
    fonts: FontSystem,
    glyphs: SwashCache,
}

impl Fonts {
    /// Inter, and the system's for what it lacks.
    fn load() -> Fonts {
        let mut db = cosmic_text::fontdb::Database::new();
        db.load_system_fonts();
        for font in [theme::INTER_REGULAR, theme::INTER_SEMIBOLD] {
            db.load_font_data(font.to_vec());
        }
        Fonts {
            // Its language picks between Chinese and Japanese shapes.
            fonts: FontSystem::new_with_locale_and_db(crate::i18n::current().into(), db),
            glyphs: SwashCache::new(),
        }
    }

    /// A picture `width` pixels across, and `least` high or more, with
    /// `title` over `rest`, and the launcher's parts under them. With it,
    /// where those begin, in points.
    fn picture(
        &mut self,
        title: &str,
        rest: &str,
        launcher: Option<&Launcher>,
        scale: f32,
        width: u16,
        least: u16,
    ) -> (Picture, f32) {
        let margin = MARGIN as f32 * scale;
        let across = f32::from(width) - 2.0 * margin;
        let mut top = margin;
        let mut texts = Vec::new();
        for (text, points, strong, ink) in [
            (title, TEXT_SIZE.0, true, shared::TEXT),
            (rest, TEXT_SIZE.1, false, shared::TEXT_2),
        ] {
            let buffer = self.laid_out(text, points as f32 * scale, strong, across, None);
            let lines = buffer.layout_runs().map(|r| r.line_top + r.line_height);
            let tall = lines.fold(0.0, f32::max);
            texts.push((buffer, top, ink));
            top += tall + GAP as f32 * scale;
        }
        let parts_top = top / scale + GAP as f32;
        let end = match launcher {
            Some(l) => (parts_top + l.height()) * scale,
            None => top - GAP as f32 * scale,
        };
        let height = ((end + margin).ceil() as i32).max(least.into());
        let mut picture = Picture::new(width.into(), height);
        for (buffer, top, ink) in texts {
            self.write(&mut picture, buffer, margin, top, ink);
        }
        if let Some(l) = launcher {
            for (part, area) in l.parts(parts_top) {
                let (area, ink) = picture.part(l, part, area.scaled(scale), scale);
                let start = part == Part::Start;
                let align = start.then_some(Align::Center);
                let size = TEXT_SIZE.1 as f32 * scale;
                let buffer = self.laid_out(l.text(part), size, start, area.width, Some(align));
                let top = area.top + (area.height - size * LINE_HEIGHT) / 2.0;
                self.write(&mut picture, buffer, area.left, top, ink);
            }
        }
        (picture, parts_top)
    }

    /// `text` in lines up to `width`, or with `one_line` in one, placed as
    /// that says.
    fn laid_out(
        &mut self,
        text: &str,
        size: f32,
        strong: bool,
        width: f32,
        one_line: Option<Option<Align>>,
    ) -> Buffer {
        // The fonts' own names, which differ.
        let (font, weight) = if strong {
            ("Inter SemiBold", Weight::SEMIBOLD)
        } else {
            ("Inter", Weight::NORMAL)
        };
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, size * LINE_HEIGHT));
        buffer.set_size(Some(width), None);
        if one_line.is_some() {
            buffer.set_wrap(Wrap::None);
            buffer.set_ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)));
        }
        let look = Attrs::new().family(Family::Name(font)).weight(weight);
        buffer.set_text(text, &look, Shaping::Advanced, one_line.flatten());
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
    }

    fn write(
        &mut self,
        picture: &mut Picture,
        mut buffer: Buffer,
        left: f32,
        top: f32,
        [r, g, b]: [u8; 3],
    ) {
        let (left, top) = (left.round() as i32, top.round() as i32);
        buffer.draw(
            &mut self.fonts,
            &mut self.glyphs,
            Color::rgb(r, g, b),
            |x, y, across, down, ink| {
                let over = [ink.r(), ink.g(), ink.b()];
                for y in y + top..y + top + down as i32 {
                    for x in x + left..x + left + across as i32 {
                        picture.mix(x, y, over, f32::from(ink.a()) / 255.0);
                    }
                }
            },
        );
    }
}

/// The height of a line of text, of its size.
const LINE_HEIGHT: f32 = 1.35;

#[cfg(test)]
mod tests {
    use super::*;
    use x11rb::protocol::xinput::Fp3232;

    #[test]
    fn only_the_axes_a_mouse_moved_along_have_a_value() {
        let value = |integral, frac| Fp3232 { integral, frac };
        let event = |mask, values| RawMotionEvent {
            valuator_mask: vec![mask],
            axisvalues_raw: values,
            ..blank()
        };
        let both = event(0b11, vec![value(3, 0), value(-2, 1 << 31)]);
        assert_eq!(motion(&both), [3.0, -1.5]);
        assert_eq!(motion(&event(0b10, vec![value(7, 0)])), [0.0, 7.0]);
        // Its wheel's axis.
        assert_eq!(motion(&event(0b1000, vec![value(120, 0)])), [0.0, 0.0]);
    }

    fn blank() -> RawMotionEvent {
        RawMotionEvent {
            response_type: 0,
            extension: 0,
            sequence: 0,
            length: 0,
            event_type: 0,
            deviceid: 0,
            time: 0,
            detail: 0,
            sourceid: 0,
            flags: 0u32.into(),
            valuator_mask: Vec::new(),
            axisvalues: Vec::new(),
            axisvalues_raw: Vec::new(),
        }
    }

    #[test]
    fn a_long_problem_makes_the_window_taller() {
        let mut fonts = Fonts::load();
        let (short, _) = fonts.picture("Title", "A line", None, 1.0, 480, 220);
        assert_eq!((short.height, short.pixels.len()), (220, 480 * 220));
        let light = short.pixels.iter().any(|p| p[0] > 200);
        assert!(light, "the title is light");
        let (tall, _) = fonts.picture("Title", &"A line\n".repeat(20), None, 1.0, 480, 220);
        assert!(tall.height > 400, "{}", tall.height);
    }
}
