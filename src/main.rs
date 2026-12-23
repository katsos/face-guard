//! Tray app: a worker thread watches the camera, the main thread owns the tray and the alert.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod window;

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use face_guard::camera::{self, Camera};
use face_guard::panel::{Status, View};
use face_guard::settings::{self, Settings};
use face_guard::stats::{self, Counter, Stats};
use face_guard::watch::{Alarm, Event, Watcher};
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::CreateSolidBrush;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FLAGS, SND_MEMORY, SND_NODEFAULT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// What the camera thread, the tray and the settings window have in common.
pub struct Shared {
    settings: Mutex<Settings>,
    paused: AtomicBool,
    status: AtomicUsize,
    stats: Mutex<Stats>,
    autostart: AtomicBool,
    /// The settings window is open: pictures are wanted.
    viewing: AtomicBool,
    /// The latest picture, only while the settings window is open.
    view: Mutex<Option<View>>,
    cameras: Mutex<Vec<String>>,
}

impl Shared {
    /// A failure is shown in the window rather than in a message box every minute.
    fn save_stats(&self) {
        if let Ok(path) = stats::path() {
            let _ = self.stats.lock().unwrap().save(&path);
        }
    }
}

// ---------------------------------------------------------------------------- worker thread

const WM_STATUS: u32 = WM_APP + 1;
const WM_ALARM: u32 = WM_APP + 2;
const WM_CLEAR: u32 = WM_APP + 3;
const WM_MENU: u32 = WM_APP + 4;
/// A button in the settings window.
const WM_ACTION: u32 = WM_APP + 5;
/// A new picture is ready.
const WM_VIEW: u32 = WM_APP + 6;
const WM_OPEN: u32 = WM_APP + 7;
/// The app was started again.
const WM_AGAIN: u32 = WM_APP + 8;

const ACTION_PAUSE: usize = 0;
const ACTION_AUTOSTART: usize = 1;
const ACTION_TEST: usize = 2;
const ACTION_QUIT: usize = 3;

/// Pause between looks while the preview is shown.
const PREVIEW_S: f64 = 0.06;
const SAVE_STATS_S: f64 = 60.0;

#[derive(Clone, Copy)]
pub struct Window(isize);

impl Window {
    fn post(self, msg: u32, value: usize) {
        let _ = unsafe { PostMessageW(Some(HWND(self.0 as _)), msg, WPARAM(value), LPARAM(0)) };
    }
}

fn watch(shared: Arc<Shared>, window: Window) -> Result<()> {
    camera::init()?;
    let mut watcher = Watcher::new(1.0)?;
    let mut alarm = Alarm::new(1.0);
    let start = Instant::now();
    let mut camera: Option<(Camera, String)> = None;
    let mut status = None;
    let mut face_seen = false;
    let mut listed = false;
    let mut lost = false;
    let mut last_hands = vec![];
    let mut counter = Counter::default();
    let mut saved = 0.0;
    loop {
        let s = shared.settings.lock().unwrap().clone();
        watcher.zone_scale = s.zone_scale;
        watcher.whole_face = s.whole_face;
        alarm.dwell_s = s.delay_seconds;
        let viewing = shared.viewing.load(Relaxed);
        // The list for the camera menu, looked up each time the window opens or a camera fails.
        if viewing && !(listed && camera.is_some()) {
            *shared.cameras.lock().unwrap() = camera::names().unwrap_or_default();
        }
        listed = viewing;

        if camera.as_ref().is_some_and(|(_, wanted)| *wanted != s.camera) {
            camera = None;
        }
        let wanted = if shared.paused.load(Relaxed) {
            camera = None; // releases the device, so a video call can have it
            Status::Paused
        } else {
            // One that just failed gets a rest first, or this would spin.
            if camera.is_none() && !lost {
                camera = Camera::open(&s.camera).ok().map(|c| (c, s.camera.clone()));
                watcher.reset();
                face_seen = false;
            }
            lost = false;
            match (&camera, face_seen) {
                (None, _) => Status::NoCamera,
                (_, false) => Status::NoFace,
                _ => Status::Watching,
            }
        };
        if status != Some(wanted) {
            status = Some(wanted);
            window.post(WM_STATUS, wanted as usize);
        }
        let Some((cam, _)) = &camera else {
            if counter.stop() {
                shared.save_stats();
            }
            if alarm.clear().is_some() {
                window.post(WM_CLEAR, 0);
            }
            if shared.view.lock().unwrap().take().is_some() {
                window.post(WM_VIEW, 0);
            }
            // Resuming unparks the thread; a missing or busy camera is retried.
            thread::park_timeout(Duration::from_secs(if wanted == Status::Paused { 3600 } else { 3 }));
            continue;
        };
        let Ok(frame) = cam.read() else {
            camera = None;
            lost = true;
            continue;
        };
        let now = start.elapsed().as_secs_f64();
        let looked = Instant::now();
        let mut step = watcher.step(&frame, now)?;
        let analysis_ms = looked.elapsed().as_secs_f32() * 1e3;
        face_seen = step.face.is_some();
        // A skipped analysis means nothing moved, and only happens with no hand near the face.
        let event = alarm.update(now, step.touching.unwrap_or(false));
        let (watched, begun, touching) = counter.step(now, face_seen, alarm.lasted());
        {
            let mut stats = shared.stats.lock().unwrap();
            let day = stats.day(stats::today(), s.alerts(), s.whole_face, s.zone_scale);
            day.watched_s += watched;
            day.touches += begun;
            day.touching_s += touching;
            day.alarms += (event == Some(Event::Alarm(1))) as u32;
        }
        if now - saved > SAVE_STATS_S {
            saved = now;
            shared.save_stats();
        }
        match event {
            Some(Event::Alarm(level)) => window.post(WM_ALARM, level),
            Some(Event::Clear) => window.post(WM_CLEAR, 0),
            None if begun > 0 => window.post(WM_VIEW, 0), // a new number to show
            None => {}
        }
        let mut interval = step.interval;
        if viewing {
            interval = PREVIEW_S;
            if step.touching.is_none() {
                step.hands.clone_from(&last_hands); // nothing moved, so they are still there
            } else {
                last_hands.clone_from(&step.hands);
            }
            let view = View::new(&frame, &cam.name, step, alarm.held(now), analysis_ms);
            let mut slot = shared.view.lock().unwrap();
            // The window may have closed meanwhile, and then no picture may stay behind.
            if shared.viewing.load(Relaxed) {
                *slot = Some(view);
                window.post(WM_VIEW, 0);
            }
        }
        drop(frame);
        thread::park_timeout(Duration::from_secs_f64(interval));
    }
}

// ------------------------------------------------------------------------------ main thread

struct App {
    window: HWND,
    tray: TrayIcon,
    pause: MenuItem,
    autostart: CheckMenuItem,
    settings_item: MenuItem,
    quit: MenuItem,
    shared: Arc<Shared>,
    worker: thread::Thread,
    /// The sound being played; Windows reads it in the background.
    wav: Vec<u8>,
    alarming: bool,
}

thread_local!(static APP: RefCell<Option<App>> = const { RefCell::new(None) });

fn icon(rgb: [u8; 3]) -> Icon {
    const N: i32 = 32;
    let mut px = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let d = (x as f32 - 15.5).hypot(y as f32 - 15.5);
            // A face: a disc with two eyes.
            let eye = (y - 13).abs() <= 2 && ((x - 11).abs() <= 1 || (x - 20).abs() <= 1);
            let c = if eye { [20, 20, 20] } else { rgb };
            px.extend([c[0], c[1], c[2], ((15.5 - d).clamp(0.0, 1.0) * 255.0) as u8]);
        }
    }
    Icon::from_rgba(px, N as u32, N as u32).expect("valid icon")
}

/// A soft two-note chime as a WAV file in memory.
fn chime(volume: f32) -> Vec<u8> {
    const RATE: u32 = 22050;
    let n = RATE / 2;
    let mut wav = Vec::with_capacity(44 + n as usize * 2);
    wav.extend(b"RIFF");
    wav.extend((36 + n * 2).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend([1, 0, 1, 0]); // PCM, mono
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 2).to_le_bytes());
    wav.extend([2, 0, 16, 0]);
    wav.extend(b"data");
    wav.extend((n * 2).to_le_bytes());
    for i in 0..n {
        let t = i as f32 / RATE as f32;
        let (freq, t0) = if t < 0.18 { (880.0, t) } else { (660.0, t - 0.18) };
        let envelope = (t0 / 0.005).min(1.0) * (-t0 * 9.0).exp();
        let v = (t0 * freq * std::f32::consts::TAU).sin() * envelope * volume.clamp(0.0, 1.0);
        wav.extend(((v * 32767.0) as i16).to_le_bytes());
    }
    wav
}

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_NAME: PCWSTR = w!("FaceGuard");

fn autostart_enabled() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}

fn set_autostart(on: bool) -> Result<()> {
    unsafe {
        if on {
            let cmd: Vec<u16> = format!("\"{}\"\0", std::env::current_exe()?.display()).encode_utf16().collect();
            let bytes = (cmd.len() * 2) as u32;
            RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ.0, Some(cmd.as_ptr() as _), bytes).ok()?;
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME).ok()?;
        }
    }
    Ok(())
}

/// Ends the tint of a test alert.
const TEST_TIMER: usize = 1;

impl App {
    fn refresh(&self) {
        let (color, text) = match self.shared.status() {
            _ if self.alarming => ([235, 60, 50], "hand on face"),
            Status::Watching => ([70, 200, 120], "watching"),
            Status::Paused => ([150, 150, 150], "paused, camera off"),
            Status::NoFace => ([90, 160, 240], "no face in view"),
            Status::NoCamera => ([240, 170, 40], "camera missing or in use"),
        };
        let _ = self.tray.set_icon(Some(icon(color)));
        let touches = self.shared.stats.lock().unwrap().total(stats::today()).0;
        let tip = format!("Face Guard: {text}\n{touches} touches today");
        let _ = self.tray.set_tooltip(Some(tip));
    }

    /// Chime and tint; each level is louder.
    fn alert(&mut self, level: usize) {
        let s = self.shared.settings.lock().unwrap().clone();
        if s.volume > 0.0 {
            unsafe {
                // Stop first: the buffer of a sound still playing must not be freed.
                let _ = PlaySoundW(PCWSTR::null(), None, SND_FLAGS(0));
                self.wav = chime(s.volume * [1.0, 1.7, 2.5][level.clamp(1, 3) - 1]);
                let _ = PlaySoundW(PCWSTR(self.wav.as_ptr() as _), None, SND_MEMORY | SND_ASYNC | SND_NODEFAULT);
            }
        }
        if s.screen_tint {
            unsafe {
                // Measured each time, because monitors come and go.
                let [x, y, w, h] = [SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN]
                    .map(|m| GetSystemMetrics(m));
                let show = SWP_NOACTIVATE | SWP_SHOWWINDOW;
                let _ = SetWindowPos(self.window, Some(HWND_TOPMOST), x, y, w, h, show);
            }
        }
    }

    fn handle(&mut self, msg: u32, value: usize) {
        match msg {
            WM_STATUS => {
                self.shared.status.store(value, Relaxed);
                self.refresh();
            }
            WM_ALARM => {
                if self.shared.settings.lock().unwrap().silent {
                    return; // counted by the camera thread; nothing may give it away
                }
                self.alarming = true;
                self.refresh();
                self.alert(value);
            }
            WM_CLEAR => {
                self.alarming = false;
                let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
                self.refresh();
            }
            WM_ACTION => match value {
                ACTION_PAUSE => self.toggle_pause(),
                ACTION_AUTOSTART => self.set_autostart(!autostart_enabled()),
                ACTION_QUIT => unsafe { PostQuitMessage(0) },
                ACTION_TEST => {
                    self.alert(1);
                    unsafe { SetTimer(Some(self.window), TEST_TIMER, 1200, None) };
                }
                _ => {}
            },
            WM_TIMER => unsafe {
                let _ = KillTimer(Some(self.window), TEST_TIMER);
                if !self.alarming {
                    let _ = ShowWindow(self.window, SW_HIDE);
                }
            },
            WM_MENU => {
                while let Ok(event) = MENU.1.lock().unwrap().try_recv() {
                    self.menu(&event.id.0);
                }
            }
            _ => {}
        }
    }

    fn toggle_pause(&self) {
        let paused = !self.shared.paused.load(Relaxed);
        self.shared.paused.store(paused, Relaxed);
        self.pause.set_text(if paused { "Resume" } else { "Pause (releases camera)" });
        self.worker.unpark();
    }

    fn set_autostart(&self, on: bool) {
        if let Err(e) = set_autostart(on) {
            error(&e);
        }
        let on = autostart_enabled();
        self.autostart.set_checked(on);
        self.shared.autostart.store(on, Relaxed);
    }

    fn menu(&self, id: &str) {
        if id == self.pause.id().0 {
            self.toggle_pause();
        } else if id == self.autostart.id().0 {
            self.set_autostart(self.autostart.is_checked());
        } else if id == self.settings_item.id().0 {
            Window(self.window.0 as isize).post(WM_OPEN, 0);
        } else if id == self.quit.id().0 {
            unsafe { PostQuitMessage(0) };
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_STATUS..=WM_ACTION | WM_TIMER => {
            APP.with(|app| {
                if let Ok(mut app) = app.try_borrow_mut()
                    && let Some(app) = app.as_mut()
                {
                    app.handle(msg, wp.0);
                }
            });
            window::refresh();
            return LRESULT(0);
        }
        WM_VIEW => {
            window::refresh();
            return LRESULT(0);
        }
        WM_AGAIN => {
            window::flash();
            return LRESULT(0);
        }
        WM_ENDSESSION if wp.0 != 0 => {
            // Windows is shutting down and ends the process right after this.
            APP.with(|app| {
                if let Ok(app) = app.try_borrow()
                    && let Some(app) = app.as_ref()
                {
                    app.shared.save_stats();
                }
            });
            return LRESULT(0);
        }
        WM_OPEN => {
            // Not inside the borrow above: showing a window sends messages.
            window::show();
            return LRESULT(0);
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

type MenuQueue = (std::sync::mpsc::Sender<MenuEvent>, std::sync::Mutex<std::sync::mpsc::Receiver<MenuEvent>>);
static MENU: std::sync::LazyLock<MenuQueue> = std::sync::LazyLock::new(|| {
    let (tx, rx) = std::sync::mpsc::channel();
    (tx, rx.into())
});

/// The alert: a see-through, click-through red sheet over every monitor, hidden until needed.
fn create_window() -> Result<HWND> {
    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: w!("FaceGuard"),
            hbrBackground: CreateSolidBrush(COLORREF(0x0000_00ff)),
            ..Default::default()
        };
        RegisterClassW(&class);
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let window = CreateWindowExW(
            ex, w!("FaceGuard"), w!("Face Guard"), WS_POPUP, 0, 0, 0, 0, None, None, Some(instance), None,
        )?;
        SetLayeredWindowAttributes(window, COLORREF(0), 70, LWA_ALPHA)?;
        Ok(window)
    }
}

fn error(e: &anyhow::Error) {
    let text = HSTRING::from(format!("{e:#}"));
    unsafe { MessageBoxW(None, &text, w!("Face Guard"), MB_OK | MB_ICONERROR) };
}

fn run() -> Result<()> {
    unsafe {
        let _instance = CreateMutexW(None, false, w!("FaceGuardSingleInstance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Two copies would fight over the camera; show where the first one is.
            if let Ok(first) = FindWindowW(w!("FaceGuard"), w!("Face Guard")) {
                let _ = PostMessageW(Some(first), WM_AGAIN, WPARAM(0), LPARAM(0));
            }
            return Ok(());
        }
        let _ = SetProcessDPIAware();
        let settings = Settings::load(&settings::path()?)?;
        let window = create_window()?;
        let target = Window(window.0 as isize);

        let pause = MenuItem::new("Pause (releases camera)", true, None);
        let autostart = CheckMenuItem::new("Start with Windows", true, autostart_enabled(), None);
        let settings_item = MenuItem::new("Settings and preview...", true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        menu.append_items(&[&pause, &autostart, &settings_item, &PredefinedMenuItem::separator(), &quit])?;
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            let _ = MENU.0.send(event);
            target.post(WM_MENU, 0);
        })));
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                target.post(WM_OPEN, 0);
            }
        }));
        let tray = TrayIconBuilder::new().with_menu(Box::new(menu)).with_menu_on_left_click(false).with_icon(icon([150, 150, 150])).build()?;

        let shared = Arc::new(Shared {
            settings: Mutex::new(settings),
            paused: AtomicBool::new(false),
            status: AtomicUsize::new(Status::NoFace as usize),
            stats: Mutex::new(Stats::load(&stats::path()?)),
            autostart: AtomicBool::new(autostart_enabled()),
            viewing: AtomicBool::new(false),
            view: Mutex::new(None),
            cameras: Mutex::new(vec![]),
        });
        let worker = thread::Builder::new().name("camera".into()).spawn({
            let shared = shared.clone();
            move || {
                if let Err(e) = watch(shared, target) {
                    error(&e); // never look like it is watching when it is not
                    std::process::exit(1);
                }
            }
        })?;
        APP.set(Some(App {
            window, tray, pause, autostart, settings_item, quit, shared: shared.clone(),
            worker: worker.thread().clone(),
            wav: vec![],
            alarming: false,
        }));
        window::create(&shared, target, worker.thread().clone())?;

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        shared.save_stats();
        APP.set(None); // takes the tray icon away
        Ok(())
    }
}

fn main() {
    // Without a console a crash would go unnoticed, and the user would believe to be watched over.
    std::panic::set_hook(Box::new(|info| {
        error(&anyhow::anyhow!("Face Guard has stopped because of a bug.\n\n{info}"));
    }));
    if let Err(e) = run() {
        error(&e);
        std::process::exit(1);
    }
}
