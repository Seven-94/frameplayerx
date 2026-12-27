//! Windows's part of the app's window ([`crate::platform::pc::window`]), and which
//! gamepads are connected.

use super::wide;
use crate::input::evdev::{KmEvent, RawMouseButton};
use crate::input::km_bindings::{KeyCode, Modifiers, MouseBtn};
use crate::platform::pc::launcher::{self, Area, Launcher, Part};
use crate::platform::pc::picture::Picture;
use crate::platform::pc::window::{self as shared, GAP, MARGIN, SIZE, TEXT_SIZE, push};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS,
    DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject, DrawTextW, EndPaint, FW_NORMAL, FW_SEMIBOLD,
    GetDC, HDC, InvalidateRect, PAINTSTRUCT, ReleaseDC, SRCCOPY, SelectObject, SetBkMode,
    SetDIBitsToDevice, SetTextColor, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::HiDpi::{
    AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForSystem,
    GetDpiForWindow, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_BROWSER_BACK, VK_BROWSER_FORWARD,
    VK_BROWSER_HOME, VK_CONTROL, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK,
    VK_MEDIA_STOP, VK_MENU, VK_PAUSE, VK_SHIFT, VK_VOLUME_DOWN, VK_VOLUME_MUTE, VK_VOLUME_UP,
};
use windows_sys::Win32::UI::Input::XboxController::{
    XINPUT_STATE, XInputGetState, XUSER_MAX_COUNT,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIM_TYPEMOUSE, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Asks the window's thread to look again at what it is to do.
const LOOK: u32 = WM_APP;
/// Tells it that the window has something else to show.
const REDRAW: u32 = WM_APP + 1;
/// How often gamepads are looked for.
const PADS_EVERY_MS: u32 = 2000;

/// Zero while there is no window.
static WINDOW: AtomicIsize = AtomicIsize::new(0);
/// The mouse is kept in the window, and moves the app's dot.
static HELD: AtomicBool = AtomicBool::new(false);
/// Bit `n`: gamepad `n` is connected.
static PADS: AtomicU8 = AtomicU8::new(0);

thread_local! {
    /// Where the launcher's parts begin, under the text, in points.
    static PARTS_TOP: Cell<f32> = const { Cell::new(0.0) };
}

fn handle() -> Option<HWND> {
    let at = WINDOW.load(Ordering::Acquire);
    (at != 0).then_some(at as HWND)
}

/// `0x00BBGGRR`.
fn colour([r, g, b]: [u8; 3]) -> u32 {
    u32::from_le_bytes([r, g, b, 0])
}

/// Opens the window, says with `made` whether it could, and answers its
/// messages until it is gone.
pub fn run(made: impl FnOnce(bool)) {
    let there = make();
    made(there);
    if there {
        answer();
    }
}

/// Shows the launcher, or what [`shared::text`] says now.
pub fn redraw() {
    if let Some(window) = handle() {
        // SAFETY: a window that is gone only makes the call fail.
        unsafe { PostMessageW(window, REDRAW, 0, 0) };
    }
}

pub fn hide() {
    if let Some(window) = handle() {
        // SAFETY: as in `redraw`.
        unsafe { ShowWindow(window, SW_HIDE) };
    }
}

/// Has the window look again at what it is to do.
pub fn look() {
    if let Some(window) = handle() {
        // SAFETY: as in `redraw`.
        unsafe { PostMessageW(window, LOOK, 0, 0) };
    }
}

/// The gamepads connected, as bits.
pub fn pads() -> u8 {
    PADS.load(Ordering::Relaxed)
}

/// Shows the window of the copy that is open already.
pub fn show_other() {
    // SAFETY: a NUL-terminated name; there may be no such window.
    unsafe {
        let other = FindWindowW(windows_sys::w!("FramePlayerX"), std::ptr::null());
        if !other.is_null() {
            ShowWindow(other, SW_RESTORE);
            SetForegroundWindow(other);
        }
    }
}

/// Says why the app can't go on, on the PC's screen.
pub fn tell(problem: &str) {
    let (text, title) = (wide(problem), wide("FramePlayerX"));
    // SAFETY: NUL-terminated strings; it may have no owner.
    unsafe {
        MessageBoxW(
            handle().unwrap_or(std::ptr::null_mut()),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

fn make() -> bool {
    let (class, title) = (wide("FramePlayerX"), wide("FramePlayerX"));
    // SAFETY: a filled-in class and NUL-terminated names that outlive the
    // calls; the window is this thread's.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let app = GetModuleHandleW(std::ptr::null());
        // The first icon of the program, put there by `build.rs`.
        let icon = LoadIconW(app, std::ptr::without_provenance(1));
        let wanted = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(on_message),
            hInstance: app,
            hIcon: icon,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassExW(&wanted) == 0 {
            log::warn!("window: {}", std::io::Error::last_os_error());
            return false;
        }
        // About as large as it will be, for Windows to find it a place.
        let launcher = launcher::shown(|l| l.height()).unwrap_or(0.0);
        let dpi = GetDpiForSystem();
        let tall = scaled(SIZE.1 + launcher as i32, dpi);
        let (width, height) = outside(scaled(SIZE.0, dpi), tall, dpi);
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            STYLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            app,
            std::ptr::null(),
        );
        if window.is_null() {
            log::warn!("window: {}", std::io::Error::last_os_error());
            return false;
        }
        WINDOW.store(window as isize, Ordering::Release);
        let dark = 1i32;
        DwmSetWindowAttribute(
            window,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const dark).cast(),
            size_of::<i32>() as u32,
        );
        let mouse = RAWINPUTDEVICE {
            // Generic desktop, mouse.
            usUsagePage: 1,
            usUsage: 2,
            dwFlags: 0,
            hwndTarget: window,
        };
        if RegisterRawInputDevices(&mouse, 1, size_of::<RAWINPUTDEVICE>() as u32) == 0 {
            log::warn!("mouse: {}", std::io::Error::last_os_error());
        }
        SetTimer(window, 1, PADS_EVERY_MS, None);
        look_for_pads();
        fit(window);
        ShowWindow(window, SW_SHOWNORMAL);
        SetForegroundWindow(window);
    }
    true
}

const STYLE: WINDOW_STYLE = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;

/// Points in pixels.
fn scaled(points: i32, dpi: u32) -> i32 {
    points * dpi as i32 / 96
}

/// The size of a window with this one inside.
fn outside(width: i32, height: i32, dpi: u32) -> (i32, i32) {
    let mut area = RECT {
        right: width,
        bottom: height,
        ..Default::default()
    };
    // SAFETY: a place to read from and write to.
    unsafe { AdjustWindowRectExForDpi(&mut area, STYLE, 0, 0, dpi) };
    (area.right - area.left, area.bottom - area.top)
}

/// Makes the window as tall as what it shows, and paints it anew.
fn fit(window: HWND) {
    // SAFETY: plain calls on this thread's window; what it is measured with
    // is given back.
    unsafe {
        let dpi = GetDpiForWindow(window);
        let scale = dpi as f32 / 96.0;
        let screen = GetDC(window);
        let end = texts(screen, dpi, DT_CALCRECT);
        ReleaseDC(window, screen);
        let parts_top = end as f32 / scale + (2 * GAP) as f32;
        PARTS_TOP.set(parts_top);
        let end =
            launcher::shown(|l| ((parts_top + l.height()) * scale).ceil() as i32).unwrap_or(end);
        let height = (end + scaled(MARGIN, dpi)).max(scaled(SIZE.1, dpi));
        let (width, height) = outside(scaled(SIZE.0, dpi), height, dpi);
        SetWindowPos(
            window,
            std::ptr::null_mut(),
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
        InvalidateRect(window, std::ptr::null(), 0);
    }
}

/// The mouse is at `at` in the window, in pixels, or gone from it. Shows that
/// on the launcher's parts.
fn point(window: HWND, at: Option<[i16; 2]>) {
    // SAFETY: plain calls on this thread's window.
    unsafe {
        let scale = GetDpiForWindow(window) as f32 / 96.0;
        let at = at.map(|a| a.map(|v| f32::from(v) / scale));
        if launcher::shown(|l| l.point(PARTS_TOP.get(), at)) == Some(true) {
            InvalidateRect(window, std::ptr::null(), 0);
            // Windows says once that the mouse left, when asked to.
            let mut leave = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: window,
                dwHoverTime: 0,
            };
            if at.is_some() {
                TrackMouseEvent(&mut leave);
            }
        }
    }
}

/// Answers the window's messages until it is gone.
fn answer() {
    // SAFETY: a plain message loop on the window's own thread.
    unsafe {
        let mut m = std::mem::zeroed();
        while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    WINDOW.store(0, Ordering::Release);
}

fn look_for_pads() {
    let connected = (0..XUSER_MAX_COUNT).filter(|&n| {
        // SAFETY: a place for the state, which may be all zero.
        unsafe {
            let mut state: XINPUT_STATE = std::mem::zeroed();
            XInputGetState(n, &mut state) == 0
        }
    });
    let pads = connected.fold(0, |all, n| all | 1 << n);
    if PADS.swap(pads, Ordering::Relaxed) != pads {
        log::info!("gamepads connected: {}", pads.count_ones());
    }
}

unsafe extern "system" fn on_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: called by Windows with the message's own parameters, on the
    // window's thread.
    unsafe {
        match message {
            WM_PAINT => {
                paint(window);
                return 0;
            }
            // Painted whole by `paint`.
            WM_ERASEBKGND => return 1,
            WM_DPICHANGED => {
                let to = &*std::ptr::with_exposed_provenance::<RECT>(l as usize);
                SetWindowPos(
                    window,
                    std::ptr::null_mut(),
                    to.left,
                    to.top,
                    to.right - to.left,
                    to.bottom - to.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                fit(window);
                return 0;
            }
            REDRAW => {
                fit(window);
                return 0;
            }
            WM_MOUSEMOVE => point(window, Some(place(l))),
            WM_MOUSELEAVE => point(window, None),
            WM_LBUTTONDOWN => {
                point(window, Some(place(l)));
                if launcher::shown(Launcher::press).is_some() {
                    InvalidateRect(window, std::ptr::null(), 0);
                }
            }
            WM_CLOSE => {
                // The app closes the headset's side first.
                shared::set_closed(true);
                hold(window, false);
                ShowWindow(window, SW_HIDE);
                return 0;
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return 0;
            }
            WM_TIMER => {
                look_for_pads();
                return 0;
            }
            WM_ACTIVATE => {
                shared::set_front((w & 0xffff) as u32 != WA_INACTIVE);
                hold(window, shared::holds_mouse());
            }
            LOOK => {
                hold(window, shared::holds_mouse());
                return 0;
            }
            WM_INPUT => mouse(l),
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
                key(window, message, w, l);
                // Alt+F4 and the like still work.
                if matches!(message, WM_KEYDOWN | WM_KEYUP) {
                    return 0;
                }
            }
            // Alt alone would open the window's menu and hold the keyboard.
            WM_SYSCOMMAND if w & 0xfff0 == SC_KEYMENU as usize => return 0,
            WM_SYSCHAR => return 0,
            _ => {}
        }
        DefWindowProcW(window, message, w, l)
    }
}

/// Where a mouse message is about, in pixels.
fn place(l: LPARAM) -> [i16; 2] {
    [l as i16, (l >> 16) as i16]
}

/// Keeps the mouse in the window, unseen, or lets it go.
fn hold(window: HWND, on: bool) {
    if HELD.swap(on, Ordering::AcqRel) == on {
        return;
    }
    // SAFETY: plain calls on this thread's window, with places for what they
    // give.
    unsafe {
        if on {
            let mut inside = RECT::default();
            GetClientRect(window, &mut inside);
            let mut corner = POINT { x: 0, y: 0 };
            windows_sys::Win32::Graphics::Gdi::ClientToScreen(window, &mut corner);
            let area = RECT {
                left: corner.x,
                top: corner.y,
                right: corner.x + inside.right,
                bottom: corner.y + inside.bottom,
            };
            ClipCursor(&area);
            ShowCursor(0);
        } else {
            ClipCursor(std::ptr::null());
            ShowCursor(1);
        }
    }
}

/// Reads what the mouse did, in its own counts.
///
/// # Safety
/// `l` is a `WM_INPUT` message's.
unsafe fn mouse(l: LPARAM) {
    if !HELD.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: the message's input, read into a place of its size; a mouse's
    // is read as one.
    let m = unsafe {
        let mut input: RAWINPUT = std::mem::zeroed();
        let mut size = size_of::<RAWINPUT>() as u32;
        let read = GetRawInputData(
            l as HRAWINPUT,
            RID_INPUT,
            (&raw mut input).cast(),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        );
        if read == u32::MAX || input.header.dwType != RIM_TYPEMOUSE {
            return;
        }
        input.data.mouse
    };
    if m.usFlags & MOUSE_MOVE_ABSOLUTE == 0 && (m.lLastX, m.lLastY) != (0, 0) {
        push(KmEvent::MouseMove {
            dx: m.lLastX as f32,
            dy: m.lLastY as f32,
        });
    }
    // SAFETY: both ways of reading the union are plain numbers.
    let (flags, data) = unsafe {
        (
            m.Anonymous.Anonymous.usButtonFlags,
            m.Anonymous.Anonymous.usButtonData,
        )
    };
    for event in mouse_events(flags, data, modifiers()) {
        push(event);
    }
}

/// What a mouse report's button flags and wheel say, `RI_MOUSE_*`.
fn mouse_events(flags: u16, data: u16, mods: Modifiers) -> Vec<KmEvent> {
    const WHEEL: u16 = 0x400;
    const WHEEL_ACROSS: u16 = 0x800;
    use RawMouseButton::{Left, Other};
    let buttons = [
        Left,
        Other(MouseBtn::Right),
        Other(MouseBtn::Middle),
        Other(MouseBtn::Back),
        Other(MouseBtn::Forward),
    ];
    let mut events = Vec::new();
    for (i, button) in buttons.into_iter().enumerate() {
        for (bit, pressed) in [(0, true), (1, false)] {
            if flags >> (2 * i + bit) & 1 == 1 {
                events.push(KmEvent::MouseButton {
                    button,
                    pressed,
                    mods,
                });
            }
        }
    }
    let notches = f32::from(data as i16) / 120.0;
    if flags & WHEEL != 0 {
        events.push(KmEvent::MouseWheel {
            dx: 0.0,
            dy: notches,
        });
    }
    if flags & WHEEL_ACROSS != 0 {
        events.push(KmEvent::MouseWheel {
            dx: notches,
            dy: 0.0,
        });
    }
    events
}

fn modifiers() -> Modifiers {
    // SAFETY: a plain call.
    let held = |key: u16| unsafe { GetKeyState(key.into()) } < 0;
    Modifiers {
        shift: held(VK_SHIFT),
        ctrl: held(VK_CONTROL),
        alt: held(VK_MENU),
    }
}

/// Passes on a key message, with the text it types.
///
/// # Safety
/// `w` and `l` are a key message's.
unsafe fn key(window: HWND, message: u32, w: WPARAM, l: LPARAM) {
    let pressed = matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN);
    let mut typed = Vec::new();
    // SAFETY: `TranslateMessage` has put the text next in the queue.
    unsafe {
        let mut m = std::mem::zeroed();
        while pressed && PeekMessageW(&mut m, window, WM_CHAR, WM_CHAR, PM_REMOVE) != 0 {
            typed.push(m.wParam as u16);
        }
    }
    let Some(code) = key_code(w as u16, (l >> 16) as u8, l >> 24 & 1 == 1) else {
        return;
    };
    let repeat = pressed && l >> 30 & 1 == 1;
    let to_launcher = launcher::shown(|l| {
        // Not the Enter that opened the app, still held.
        if pressed && !repeat {
            l.key(code);
        }
    });
    if to_launcher.is_some() {
        // SAFETY: a plain call on this thread's window.
        unsafe { InvalidateRect(window, std::ptr::null(), 0) };
        return;
    }
    let text = Some(String::from_utf16_lossy(&typed))
        .filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
    let mut mods = modifiers();
    if text.is_some() && mods.ctrl && mods.alt {
        // AltGr, which Windows reports as both.
        (mods.ctrl, mods.alt) = (false, false);
    }
    push(KmEvent::Key {
        code,
        mods,
        pressed,
        repeat,
        text,
    });
}

/// The key a message is about: by Windows's name for media keys, which other
/// programs send without a place, and by place for the rest, as on Linux.
fn key_code(name: u16, scan: u8, extended: bool) -> Option<KeyCode> {
    let place = match name {
        VK_MEDIA_PLAY_PAUSE | VK_PAUSE => 164,
        VK_MEDIA_STOP => 166,
        VK_MEDIA_NEXT_TRACK => 163,
        VK_MEDIA_PREV_TRACK => 165,
        VK_BROWSER_BACK => 158,
        VK_BROWSER_FORWARD => 159,
        VK_BROWSER_HOME => 172,
        // Windows itself turns the sound up and down.
        VK_VOLUME_MUTE | VK_VOLUME_DOWN | VK_VOLUME_UP => return None,
        _ if extended => match scan {
            0x1c => 96,
            0x35 => 98,
            0x47 => 102,
            0x48 => 103,
            0x49 => 104,
            0x4b => 105,
            0x4d => 106,
            0x4f => 107,
            0x50 => 108,
            0x51 => 109,
            0x52 => 110,
            0x53 => 111,
            _ => return None,
        },
        // Linux numbers the rest as keyboards always have.
        _ => scan.into(),
    };
    KeyCode::from_evdev(place)
}

fn paint(window: HWND) {
    // SAFETY: painting this thread's window between Begin and EndPaint, on a
    // bitmap first, as what is painted twice flickers; what is made is
    // deleted once it is no longer selected.
    unsafe {
        let dpi = GetDpiForWindow(window);
        let mut p: PAINTSTRUCT = std::mem::zeroed();
        let screen = BeginPaint(window, &mut p);
        let mut all = RECT::default();
        GetClientRect(window, &mut all);
        let to = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, all.right, all.bottom);
        let before = SelectObject(to, bitmap);
        let mut picture = Picture::new(all.right, all.bottom);
        put(to, &picture, all);
        texts(to, dpi, DT_LEFT);
        if let Some(l) = launcher::shown(|l| l.clone()) {
            let scale = dpi as f32 / 96.0;
            for (part, area) in l.parts(PARTS_TOP.get()) {
                let area = area.scaled(scale);
                let (inside, ink) = picture.part(&l, part, area, scale);
                put(to, &picture, rect(area));
                let (weight, align) = match part {
                    Part::Start => (FW_SEMIBOLD, DT_CENTER),
                    _ => (FW_NORMAL, DT_LEFT),
                };
                let size = scaled(TEXT_SIZE.1, dpi);
                let how = align | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
                write(to, l.text(part), size, weight, ink, rect(inside), how);
            }
        }
        BitBlt(screen, 0, 0, all.right, all.bottom, to, 0, 0, SRCCOPY);
        SelectObject(to, before);
        DeleteObject(bitmap);
        DeleteDC(to);
        EndPaint(window, &p);
    }
}

fn rect(area: Area) -> RECT {
    RECT {
        left: area.left as i32,
        top: area.top as i32,
        right: (area.left + area.width) as i32,
        bottom: (area.top + area.height) as i32,
    }
}

/// Copies `area` of the picture.
///
/// # Safety
/// `to` can be drawn on.
unsafe fn put(to: HDC, picture: &Picture, mut area: RECT) {
    // The window may be smaller than what it shows, on a small screen.
    area.bottom = area.bottom.min(picture.height);
    if area.top >= area.bottom {
        return;
    }
    let lines = area.top * picture.width..area.bottom * picture.width;
    let pixels = &picture.pixels[lines.start as usize..lines.end as usize];
    let pixels: Vec<[u8; 4]> = pixels.iter().map(|&[r, g, b]| [b, g, r, 0]).collect();
    let height = area.bottom - area.top;
    let look = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: picture.width,
            // From the top down.
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: as many lines of pixels as `look` says.
    unsafe {
        SetDIBitsToDevice(
            to,
            area.left,
            area.top,
            (area.right - area.left) as u32,
            height as u32,
            area.left,
            0,
            0,
            height as u32,
            pixels.as_ptr().cast(),
            &look,
            DIB_RGB_COLORS,
        );
    }
}

/// Writes the window's title and the text under it, or with `DT_CALCRECT`
/// only measures them. Gives where they end, in pixels.
///
/// # Safety
/// As for [`put`].
unsafe fn texts(to: HDC, dpi: u32, how: DRAW_TEXT_FORMAT) -> i32 {
    let (title, rest) = shared::text();
    let mut top = scaled(MARGIN, dpi);
    let mut end = top;
    for (text, points, weight, ink) in [
        (title, TEXT_SIZE.0, FW_SEMIBOLD, shared::TEXT),
        (rest, TEXT_SIZE.1, FW_NORMAL, shared::TEXT_2),
    ] {
        let area = RECT {
            left: scaled(MARGIN, dpi),
            top,
            right: scaled(SIZE.0 - MARGIN, dpi),
            bottom: i16::MAX.into(),
        };
        let size = scaled(points, dpi);
        // SAFETY: as the caller says.
        end = top + unsafe { write(to, text, size, weight, ink, area, how | DT_WORDBREAK) };
        top = end + scaled(GAP, dpi);
    }
    end
}

/// Writes `text` in `area`, placed as `how` says. Gives how tall it is.
///
/// # Safety
/// As for [`put`].
unsafe fn write(
    to: HDC,
    text: &str,
    size: i32,
    weight: u32,
    ink: [u8; 3],
    mut area: RECT,
    how: DRAW_TEXT_FORMAT,
) -> i32 {
    // Windows's own choice for these from Segoe UI is an old, thin one.
    let face = wide(match crate::i18n::current() {
        "ja" => "Yu Gothic UI",
        "zh-CN" => "Microsoft YaHei UI",
        "zh-TW" => "Microsoft JhengHei UI",
        _ => "Segoe UI",
    });
    let text = wide(text);
    // SAFETY: NUL-terminated strings; the font is deleted once it is no
    // longer selected.
    unsafe {
        let font = CreateFontW(
            -size,
            0,
            0,
            0,
            weight as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            face.as_ptr(),
        );
        let before = SelectObject(to, font);
        SetBkMode(to, TRANSPARENT as i32);
        SetTextColor(to, colour(ink));
        let tall = DrawTextW(to, text.as_ptr(), -1, &mut area, how | DT_NOPREFIX);
        SelectObject(to, before);
        DeleteObject(font);
        tall
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_known_by_their_place() {
        let plain = |scan| key_code(0, scan, false);
        assert_eq!(plain(0x1e), Some(KeyCode::A));
        assert_eq!(plain(0x39), Some(KeyCode::Space));
        assert_eq!(plain(0x58), Some(KeyCode::F12));
        assert_eq!(plain(0x48), Some(KeyCode::Kp8));
        assert_eq!(key_code(0, 0x48, true), Some(KeyCode::Up));
        assert_eq!(key_code(0, 0x1c, true), Some(KeyCode::KpEnter));
        assert_eq!(plain(0x2a), None, "Shift alone does nothing");
        assert_eq!(
            key_code(VK_MEDIA_PLAY_PAUSE, 0, false),
            Some(KeyCode::MediaPlayPause)
        );
        assert_eq!(key_code(VK_VOLUME_UP, 0x30, true), None, "Windows's own");
    }

    #[test]
    fn mouse_reports_give_buttons_and_the_wheel() {
        let none = Modifiers::NONE;
        let button = |button, pressed| KmEvent::MouseButton {
            button,
            pressed,
            mods: none,
        };
        assert_eq!(
            mouse_events(0x1, 0, none),
            [button(RawMouseButton::Left, true)]
        );
        assert_eq!(
            mouse_events(0x2 | 0x4, 0, none),
            [
                button(RawMouseButton::Left, false),
                button(RawMouseButton::Other(MouseBtn::Right), true)
            ]
        );
        assert_eq!(
            mouse_events(0x200, 0, none),
            [button(RawMouseButton::Other(MouseBtn::Forward), false)]
        );
        let down = mouse_events(0x400, (-120i16) as u16, none);
        assert_eq!(down, [KmEvent::MouseWheel { dx: 0.0, dy: -1.0 }]);
    }
}
