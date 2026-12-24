//! The settings window: shows `panel` and turns mouse and keyboard into settings.
//! It exists as long as the app, hidden until the tray icon is clicked and again once closed. It keeps its own state, apart from the tray's, so opening it never blocks an alert.

use std::cell::RefCell;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::thread::Thread;

use anyhow::Result;
use face_guard::panel::{self, CONTROLS, Control, Fonts, Model, SIZE, Status};
use face_guard::{settings, stats};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{ClientToScreen, InvalidateRect, ScreenToClient, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::{ACTION_AUTOSTART, ACTION_PAUSE, ACTION_QUIT, ACTION_TEST, Shared, WM_ACTION, Window, error};

struct Panel {
    hwnd: HWND,
    main: Window,
    worker: Thread,
    shared: Arc<Shared>,
    target: Option<ID2D1HwndRenderTarget>,
    fonts: Fonts,
    scale: f32,
    focus: Option<Control>,
    drag: Option<Drag>,
    show_stats: bool,
    mouse: Option<[f32; 2]>,
}

struct Drag {
    control: Control,
    y: f32,
    /// Where the knob would be without snapping.
    value: f32,
}

/// What cannot be done while the panel's state is borrowed, as it runs its own message loop.
enum After {
    Nothing,
    Close,
    ChooseCamera,
}

thread_local!(static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) });

/// Create the window, hidden: only the tray icon shows until that is clicked.
pub fn create(shared: &Arc<Shared>, main: Window, worker: Thread) -> Result<()> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: w!("FaceGuardSettings"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: LoadIconW(Some(instance), PCWSTR(1 as _))?, // from build.rs
            ..Default::default()
        });
        let dpi = GetDpiForSystem();
        let scale = dpi as f32 / 96.0;
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut r = RECT { left: 0, top: 0, right: (SIZE.0 * scale) as i32, bottom: (SIZE.1 * scale) as i32 };
        AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE(0), dpi)?;
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let x = ((GetSystemMetrics(SM_CXSCREEN) - w) / 2).max(0);
        let y = ((GetSystemMetrics(SM_CYSCREEN) - h) / 2).max(0);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0), w!("FaceGuardSettings"), w!("Face Guard"), style, x, y, w, h,
            None, None, Some(instance), None,
        )?;
        let (dark, caption) = (1i32, 0x0026_2626u32);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as _, 4);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &caption as *const _ as _, 4);
        let panel = Panel {
            hwnd,
            main,
            worker,
            shared: shared.clone(),
            target: None,
            fonts: Fonts::new()?,
            scale,
            focus: None,
            drag: None,
            show_stats: false,
            mouse: None,
        };
        PANEL.set(Some(panel));
        Ok(())
    }
}

/// Open it, or bring it to the front.
pub fn show() {
    if let Some(hwnd) = PANEL.with_borrow(|p| p.as_ref().map(|p| p.hwnd)) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Something shown has changed.
pub fn refresh() {
    let hwnd = PANEL.try_with(|p| p.try_borrow().ok().and_then(|p| p.as_ref().map(|p| p.hwnd)));
    if let Ok(Some(hwnd)) = hwnd {
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}

/// Point at the taskbar button: somebody started the app again while it was running.
pub fn flash() {
    if let Some(hwnd) = PANEL.with_borrow(|p| p.as_ref().map(|p| p.hwnd)) {
        let info = FLASHWINFO {
            cbSize: size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: FLASHW_TRAY,
            uCount: 4,
            dwTimeout: 0,
        };
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE); // only in the tray: give it a button to flash
            }
            let _ = FlashWindowEx(&info);
        }
    }
}

fn shift() -> bool {
    unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
}

impl Panel {
    fn paint(&mut self) -> Result<()> {
        if unsafe { IsIconic(self.hwnd) }.as_bool() {
            return Ok(()); // no graphics memory for what nobody sees
        }
        if self.target.is_none() {
            let size = D2D_SIZE_U { width: (SIZE.0 * self.scale) as u32, height: (SIZE.1 * self.scale) as u32 };
            let dpi = 96.0 * self.scale;
            let props = D2D1_RENDER_TARGET_PROPERTIES { dpiX: dpi, dpiY: dpi, ..Default::default() };
            let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: size,
                // Never wait for the screen: this thread also delivers the alerts.
                presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
            };
            self.target = Some(unsafe {
                let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
                factory.CreateHwndRenderTarget(&props, &window)?
            });
        }
        let settings = self.shared.settings.lock().unwrap().clone();
        let view = self.shared.view.lock().unwrap();
        let stats = self.shared.stats.lock().unwrap();
        let model = Model {
            settings: &settings,
            status: self.shared.status(),
            view: view.as_ref(),
            stats: &stats,
            today: stats::today(),
            show_stats: self.show_stats,
            mouse: self.mouse,
            autostart: self.shared.autostart.load(Relaxed),
            focus: self.focus,
        };
        panel::draw(self.target.as_ref().unwrap(), &self.fonts, &model)
    }

    fn set(&self, control: Control, value: f32, fine: bool) {
        control.set(&mut self.shared.settings.lock().unwrap(), value, fine);
    }

    fn get(&self, control: Control) -> f32 {
        control.get(&self.shared.settings.lock().unwrap())
    }

    /// No pictures are made while none are shown.
    fn want_pictures(&self, wanted: bool) {
        self.shared.viewing.store(wanted, Relaxed);
        if wanted {
            self.worker.unpark();
        } else {
            *self.shared.view.lock().unwrap() = None;
        }
    }

    fn save(&self) {
        let settings = self.shared.settings.lock().unwrap().clone();
        if let Err(e) = settings::path().and_then(|p| settings.save(&p)) {
            error(&e);
        }
    }

    fn nudge(&self, control: Control, steps: f32) {
        if let Some(k) = control.knob() {
            let step = if shift() { k.step / 10.0 } else { k.step };
            self.set(control, self.get(control) + steps * step, shift());
            self.save();
        }
    }

    fn press(&mut self, control: Control) -> After {
        match control {
            Control::Stats => {
                self.show_stats = !self.show_stats;
                self.want_pictures(!self.show_stats);
            }
            Control::Power => self.main.post(WM_ACTION, ACTION_PAUSE),
            Control::Autostart => self.main.post(WM_ACTION, ACTION_AUTOSTART),
            Control::Test => self.main.post(WM_ACTION, ACTION_TEST),
            Control::Quit => self.main.post(WM_ACTION, ACTION_QUIT),
            Control::Camera => return After::ChooseCamera,
            Control::Eyes | Control::Nose | Control::Mouth | Control::Face => {
                {
                    let mut s = self.shared.settings.lock().unwrap();
                    let parts = control.toggled(s.parts());
                    s.choose(parts);
                }
                self.save();
            }
            Control::Tint | Control::Silent => {
                {
                    let mut s = self.shared.settings.lock().unwrap();
                    let which = if control == Control::Tint { &mut s.screen_tint } else { &mut s.silent };
                    *which = !*which;
                }
                self.save();
            }
            _ => {}
        }
        After::Nothing
    }

    fn mouse(&mut self, msg: u32, x: f32, y: f32) -> After {
        match msg {
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                self.focus = None; // the outline is for the keyboard
                let Some(control) = Control::at(x, y) else { return After::Nothing };
                let Some(knob) = control.knob() else { return self.press(control) };
                if msg == WM_LBUTTONDBLCLK {
                    self.set(control, knob.default, false);
                    self.save();
                } else {
                    self.drag = Some(Drag { control, y, value: self.get(control) });
                    unsafe { SetCapture(self.hwnd) };
                }
            }
            WM_MOUSEMOVE => {
                if self.mouse.is_none() {
                    // Tell us when it leaves, to take the chart's label away.
                    let mut t = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: self.hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = unsafe { TrackMouseEvent(&mut t) };
                }
                self.mouse = Some([x, y]);
                if let Some(mut d) = self.drag.take() {
                    let k = d.control.knob().unwrap();
                    // 150 units of travel cover the whole range.
                    let speed = (k.max - k.min) / if shift() { 1500.0 } else { 150.0 };
                    if d.y != y {
                        d.value = (d.value + (d.y - y) * speed).clamp(k.min, k.max);
                        d.y = y;
                        self.set(d.control, d.value, shift());
                    }
                    self.drag = Some(d);
                }
            }
            _ => {
                if self.drag.take().is_some() {
                    let _ = unsafe { ReleaseCapture() };
                    self.save();
                }
            }
        }
        After::Nothing
    }

    fn key(&mut self, key: VIRTUAL_KEY) -> After {
        match key {
            VK_ESCAPE => return After::Close,
            VK_TAB => {
                let n = CONTROLS.len();
                let now = self.focus.and_then(|f| CONTROLS.iter().position(|c| *c == f));
                let next = match (now, shift()) {
                    (None, false) => 0,
                    (None, true) => n - 1,
                    (Some(i), back) => (i + if back { n - 1 } else { 1 }) % n,
                };
                self.focus = Some(CONTROLS[next]);
            }
            VK_UP | VK_RIGHT => self.focus.into_iter().for_each(|c| self.nudge(c, 1.0)),
            VK_DOWN | VK_LEFT => self.focus.into_iter().for_each(|c| self.nudge(c, -1.0)),
            VK_SPACE | VK_RETURN => {
                if let Some(c) = self.focus {
                    return self.press(c);
                }
            }
            _ => {}
        }
        After::Nothing
    }
}

/// A native menu of the cameras. It runs its own message loop, so nothing may be borrowed.
fn choose_camera(hwnd: HWND, shared: &Shared, scale: f32) -> Result<()> {
    let names = shared.cameras.lock().unwrap().clone();
    let current = shared.settings.lock().unwrap().camera.clone();
    let picked = unsafe {
        let menu = CreatePopupMenu()?;
        for (i, name) in std::iter::once("Automatic").chain(names.iter().map(String::as_str)).enumerate() {
            let checked = if i == 0 { current.is_empty() } else { name == current };
            AppendMenuW(menu, if checked { MF_CHECKED } else { MF_STRING }, i + 1, &HSTRING::from(name.replace('&', "&&")))?;
        }
        let r = Control::Camera.rect();
        let mut p = POINT { x: (r[0] * scale) as i32, y: (r[3] * scale) as i32 };
        let _ = ClientToScreen(hwnd, &mut p);
        let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, hwnd, None).0;
        let _ = DestroyMenu(menu);
        picked
    };
    let name = match picked {
        0 => return Ok(()), // dismissed
        1 => String::new(),
        i => names[i as usize - 2].clone(),
    };
    let settings = {
        let mut s = shared.settings.lock().unwrap();
        s.camera = name;
        s.clone()
    };
    settings.save(&settings::path()?)
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let default = || unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_CLOSE => {
            // Leaves only the tray icon. Watching goes on; there is a Quit button for ending it.
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            return LRESULT(0);
        }
        // Minimized or restored; closed or shown again.
        WM_SIZE | WM_SHOWWINDOW => {
            let open = if msg == WM_SIZE {
                wp.0 as u32 != SIZE_MINIMIZED
            } else {
                wp.0 != 0 && !unsafe { IsIconic(hwnd) }.as_bool()
            };
            PANEL.with(|p| {
                if let Ok(mut p) = p.try_borrow_mut()
                    && let Some(p) = p.as_mut()
                {
                    p.want_pictures(open && !p.show_stats);
                    if !open {
                        // The drawing surface stays: making a new one each time leaks handles in the driver.
                        p.drag = None;
                        p.mouse = None;
                    }
                }
            });
            return default();
        }
        WM_PAINT | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_CAPTURECHANGED | WM_MOUSEMOVE
        | WM_MOUSELEAVE | WM_MOUSEWHEEL | WM_KEYDOWN => {}
        _ => return default(),
    }
    let after = PANEL.with(|p| {
        let mut p = p.try_borrow_mut().ok()?;
        let p = p.as_mut()?;
        let (mut x, mut y) = ((lp.0 & 0xffff) as i16 as i32, (lp.0 >> 16 & 0xffff) as i16 as i32);
        Some(match msg {
            WM_PAINT => {
                let _ = unsafe { ValidateRect(Some(hwnd), None) };
                if p.paint().is_err() {
                    p.target = None; // the graphics device went away; the next paint makes a new one
                }
                return Some((After::Nothing, p.shared.clone(), p.scale));
            }
            WM_MOUSELEAVE => {
                p.mouse = None;
                (After::Nothing, p.shared.clone(), p.scale)
            }
            WM_KEYDOWN => (p.key(VIRTUAL_KEY(wp.0 as u16)), p.shared.clone(), p.scale),
            WM_MOUSEWHEEL => {
                let mut at = POINT { x, y };
                let _ = unsafe { ScreenToClient(hwnd, &mut at) };
                (x, y) = (at.x, at.y);
                if let Some(c) = Control::at(x as f32 / p.scale, y as f32 / p.scale) {
                    p.nudge(c, ((wp.0 >> 16) as u16 as i16) as f32 / WHEEL_DELTA as f32);
                }
                (After::Nothing, p.shared.clone(), p.scale)
            }
            _ => (p.mouse(msg, x as f32 / p.scale, y as f32 / p.scale), p.shared.clone(), p.scale),
        })
    });
    let Some((after, shared, scale)) = after else { return default() };
    match after {
        After::Nothing => {}
        After::Close => {
            let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        }
        After::ChooseCamera => {
            if let Err(e) = choose_camera(hwnd, &shared, scale) {
                error(&e);
            }
        }
    }
    if msg != WM_PAINT {
        refresh();
    }
    LRESULT(0)
}

// `Status` travels as a number, both in messages and in `Shared`.
impl Shared {
    pub fn status(&self) -> Status {
        [Status::Watching, Status::Paused, Status::NoCamera, Status::NoFace][self.status.load(Relaxed)]
    }
}
