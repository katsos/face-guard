//! What the settings window looks like: the live preview with everything the detector used, and
//! a rack of controls in the manner of Ableton Live. Drawing only; the window is in `window.rs`.

use std::f32::consts::{PI, TAU};

use anyhow::Result;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::core::w;
use windows_numerics::Vector2;

use crate::settings::Settings;
use crate::stats::{Date, Day, Stats, Trend};
use crate::vision::{Frame, Pt, Rect};
use crate::watch::{Area, JOINTS_NEEDED, Parts, Step, is_tip, search_area};

/// Size of the window's inside, in units of 1/96 inch.
pub const SIZE: (f32, f32) = (900.0, 598.0);
const PREVIEW: Rect = [8.0, 42.0, 648.0, 402.0];
const READOUT: Rect = [654.0, 42.0, 892.0, 402.0];
const RACK_Y: (f32, f32) = (408.0, 590.0);

const BACK: u32 = 0x262626;
const PANEL: u32 = 0x3a3a3a;
const TITLE: u32 = 0x4b4b4b;
const WELL: u32 = 0x1c1c1c;
const TEXT: u32 = 0xd6d6d6;
const DIM: u32 = 0xa6a6a6;
const ORANGE: u32 = 0xffad56;
const CYAN: u32 = 0x1fc8db;
const RED: u32 = 0xff4b3e;
const BONE: u32 = 0xe8e8e8;

#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(usize)]
pub enum Status {
    Watching,
    Paused,
    NoCamera,
    NoFace,
}

/// One camera picture and what the detector made of it.
pub struct View {
    size: (usize, usize),
    /// Mirrored, BGRA.
    pixels: Vec<u8>,
    frame: (usize, usize),
    pub camera: String,
    pub step: Step,
    /// Seconds the touch has lasted, and whether it raised the alarm.
    pub held: Option<(f64, bool)>,
    pub analysis_ms: f32,
}

impl View {
    pub fn new(f: &Frame, camera: &str, step: Step, held: Option<(f64, bool)>, analysis_ms: f32) -> View {
        let (w, h, pixels) = f.mirrored_bgra(640, 360);
        View { size: (w, h), pixels, frame: (f.w, f.h), camera: camera.into(), step, held, analysis_ms }
    }
}

pub struct Model<'a> {
    pub settings: &'a Settings,
    pub status: Status,
    pub view: Option<&'a View>,
    pub stats: &'a Stats,
    pub today: Date,
    /// Show the statistics in place of the preview.
    pub show_stats: bool,
    /// The mouse, for reading off the chart.
    pub mouse: Option<Pt>,
    pub autostart: bool,
    pub focus: Option<Control>,
}

// -------------------------------------------------------------------------------- controls

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Control {
    Power,
    Stats,
    Camera,
    Zone,
    Delay,
    Eyes,
    Nose,
    Mouth,
    Face,
    Volume,
    Tint,
    Test,
    Silent,
    Autostart,
    Quit,
}

pub const CONTROLS: [Control; 15] = [
    Control::Power, Control::Stats, Control::Camera, Control::Zone, Control::Delay,
    Control::Eyes, Control::Nose, Control::Mouth, Control::Face, Control::Volume, Control::Tint, Control::Test,
    Control::Silent, Control::Autostart, Control::Quit,
];

pub struct Knob {
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub step: f32,
}

impl Control {
    pub fn rect(self) -> Rect {
        match self {
            Control::Power => [8.0, 8.0, 104.0, 34.0],
            Control::Stats => [110.0, 8.0, 206.0, 34.0],
            Control::Camera => [18.0, 454.0, 218.0, 478.0],
            Control::Zone => [242.0, 436.0, 332.0, 550.0],
            Control::Delay => [340.0, 436.0, 430.0, 550.0],
            Control::Eyes => [238.0, 556.0, 284.0, 580.0],
            Control::Nose => [288.0, 556.0, 334.0, 580.0],
            Control::Mouth => [338.0, 556.0, 384.0, 580.0],
            Control::Face => [388.0, 556.0, 434.0, 580.0],
            Control::Volume => [454.0, 436.0, 544.0, 550.0],
            Control::Tint => [560.0, 454.0, 688.0, 478.0],
            Control::Test => [560.0, 490.0, 688.0, 514.0],
            Control::Silent => [560.0, 526.0, 688.0, 550.0],
            Control::Autostart => [714.0, 454.0, 882.0, 478.0],
            Control::Quit => [714.0, 490.0, 882.0, 514.0],
        }
    }

    pub fn at(x: f32, y: f32) -> Option<Control> {
        CONTROLS.into_iter().find(|c| {
            let r = c.rect();
            x >= r[0] && x < r[2] && y >= r[1] && y < r[3]
        })
    }

    /// What is watched after a click on one of the four part buttons.
    pub fn toggled(self, now: Parts) -> Parts {
        // Leaving the whole face for a part starts with just that one.
        let mut p = if self == Control::Face { now } else { Parts { face: false, ..now } };
        match self {
            Control::Eyes => p.eyes = !p.eyes,
            Control::Nose => p.nose = !p.nose,
            Control::Mouth => p.mouth = !p.mouth,
            Control::Face => p.face = !p.face,
            _ => {}
        }
        p
    }

    pub fn knob(self) -> Option<Knob> {
        Some(match self {
            Control::Zone => Knob { min: 0.5, max: 1.5, default: 1.0, step: 0.05 },
            Control::Delay => Knob { min: 0.0, max: 5.0, default: 1.0, step: 0.1 },
            Control::Volume => Knob { min: 0.0, max: 1.0, default: 0.3, step: 0.05 },
            _ => return None,
        })
    }

    pub fn get(self, s: &Settings) -> f32 {
        match self {
            Control::Zone => s.zone_scale,
            Control::Delay => s.delay_seconds as f32,
            Control::Volume => s.volume,
            _ => 0.0,
        }
    }

    /// Set a knob, limited to its range and snapped to its grid (ten times finer when `fine`).
    pub fn set(self, s: &mut Settings, v: f32, fine: bool) {
        let Some(k) = self.knob() else { return };
        let grid = if fine { 10.0 / k.step } else { 1.0 / k.step };
        let v = ((v * grid).round() / grid).clamp(k.min, k.max);
        match self {
            Control::Zone => s.zone_scale = v,
            Control::Delay => s.delay_seconds = v as f64,
            Control::Volume => s.volume = v,
            _ => {}
        }
    }
}

// --------------------------------------------------------------------------------- drawing

/// The bones of a hand, as pairs of landmark numbers.
const BONES: [(usize, usize); 21] = [
    (0, 1), (1, 2), (2, 3), (3, 4), (0, 5), (5, 6), (6, 7), (7, 8), (5, 9), (9, 10), (10, 11),
    (11, 12), (9, 13), (13, 14), (14, 15), (15, 16), (13, 17), (0, 17), (17, 18), (18, 19), (19, 20),
];

pub struct Fonts {
    small: IDWriteTextFormat,
    normal: IDWriteTextFormat,
    big: IDWriteTextFormat,
}

impl Fonts {
    pub fn new() -> Result<Fonts> {
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let make = |size: f32, weight| -> Result<IDWriteTextFormat> {
                let f = factory.CreateTextFormat(
                    w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us"),
                )?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                Ok(f)
            };
            Ok(Fonts {
                small: make(11.0, DWRITE_FONT_WEIGHT_NORMAL)?,
                normal: make(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
                big: make(20.0, DWRITE_FONT_WEIGHT_SEMI_BOLD)?,
            })
        }
    }
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Center,
    Right,
}

struct Canvas<'a> {
    rt: &'a ID2D1RenderTarget,
    brush: ID2D1SolidColorBrush,
}

fn color(rgb: u32, a: f32) -> D2D1_COLOR_F {
    let c = |shift: u32| ((rgb >> shift) & 255) as f32 / 255.0;
    D2D1_COLOR_F { r: c(16), g: c(8), b: c(0), a }
}

fn rect(r: Rect) -> D2D_RECT_F {
    D2D_RECT_F { left: r[0], top: r[1], right: r[2], bottom: r[3] }
}

fn vec2(p: Pt) -> Vector2 {
    Vector2 { X: p[0], Y: p[1] }
}

impl Canvas<'_> {
    fn ink(&self, rgb: u32, a: f32) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&color(rgb, a)) };
        &self.brush
    }

    fn fill(&self, r: Rect, rgb: u32) {
        unsafe { self.rt.FillRectangle(&rect(r), self.ink(rgb, 1.0)) }
    }

    fn frame(&self, r: Rect, rgb: u32, alpha: f32) {
        let r = [r[0] + 0.5, r[1] + 0.5, r[2] - 0.5, r[3] - 0.5];
        unsafe { self.rt.DrawRectangle(&rect(r), self.ink(rgb, alpha), 1.0, None) }
    }

    fn dot(&self, p: Pt, radius: f32, rgb: u32) {
        let e = D2D1_ELLIPSE { point: vec2(p), radiusX: radius, radiusY: radius };
        unsafe { self.rt.FillEllipse(&e, self.ink(rgb, 1.0)) }
    }

    /// A chart column: rounded at the top, square on the baseline.
    fn column(&self, r: Rect, rgb: u32) {
        let round = 4f32.min((r[3] - r[1]) / 2.0);
        let shape = D2D1_ROUNDED_RECT { rect: rect(r), radiusX: round, radiusY: round };
        unsafe { self.rt.FillRoundedRectangle(&shape, self.ink(rgb, 1.0)) };
        self.fill([r[0], r[3] - round, r[2], r[3]], rgb);
    }

    fn line(&self, a: Pt, b: Pt, rgb: u32, width: f32) {
        unsafe { self.rt.DrawLine(vec2(a), vec2(b), self.ink(rgb, 1.0), width, None) }
    }

    fn curve(&self, points: impl Iterator<Item = Pt>, rgb: u32, width: f32) -> Result<()> {
        let points: Vec<Vector2> = points.map(vec2).collect();
        let Some((first, rest)) = points.split_first() else { return Ok(()) };
        unsafe {
            let path = self.rt.GetFactory()?.CreatePathGeometry()?;
            let sink = path.Open()?;
            sink.BeginFigure(*first, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddLines(rest);
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            sink.Close()?;
            self.rt.DrawGeometry(&path, self.ink(rgb, 1.0), width, None);
        }
        Ok(())
    }

    fn text(&self, s: &str, r: Rect, font: &IDWriteTextFormat, align: Align, rgb: u32) {
        let s: Vec<u16> = s.encode_utf16().collect();
        let align = match align {
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        };
        unsafe {
            let _ = font.SetTextAlignment(align);
            let (area, ink) = (rect(r), self.ink(rgb, 1.0));
            self.rt.DrawText(&s, font, &area, ink, D2D1_DRAW_TEXT_OPTIONS_CLIP, DWRITE_MEASURING_MODE_NATURAL);
        }
    }
}

pub fn draw(rt: &ID2D1RenderTarget, fonts: &Fonts, m: &Model) -> Result<()> {
    unsafe {
        let brush = rt.CreateSolidColorBrush(&color(TEXT, 1.0), None)?;
        let c = Canvas { rt, brush };
        rt.BeginDraw();
        rt.Clear(Some(&color(BACK, 1.0)));
        let drawn = top_bar(&c, fonts, m)
            .and_then(|_| if m.show_stats { chart(&c, fonts, m) } else { preview(&c, fonts, m) })
            .and_then(|_| if m.show_stats { trend(&c, fonts, m) } else { readout(&c, fonts, m) })
            .and_then(|_| rack(&c, fonts, m));
        if let Some(control) = m.focus {
            c.frame(grow(control.rect(), 3.0), CYAN, 1.0);
        }
        rt.EndDraw(None, None)?;
        drawn
    }
}

fn grow(r: Rect, by: f32) -> Rect {
    [r[0] - by, r[1] - by, r[2] + by, r[3] + by]
}

fn top_bar(c: &Canvas, f: &Fonts, m: &Model) -> Result<()> {
    let on = m.status != Status::Paused;
    button(c, f, Control::Power, if on { "Watching" } else { "Paused" }, on);
    button(c, f, Control::Stats, "Statistics", m.show_stats);
    let (rgb, text) = match m.status {
        Status::Watching => (0x6bd68c, "Face in view"),
        Status::NoFace => (0x74a8ff, "No face in view"),
        Status::NoCamera => (ORANGE, "Camera missing, or another app is using it"),
        Status::Paused => (DIM, "Camera is off and free for other apps"),
    };
    c.dot([224.0, 21.0], 4.0, rgb);
    c.text(text, [236.0, 8.0, 580.0, 34.0], &f.small, Align::Left, TEXT);
    let (n, watched) = m.stats.total(m.today);
    let touches = format!("Today  {}, {} watched", plural(n, "touch", "touches"), duration(watched));
    c.text(&touches, [600.0, 8.0, 892.0, 34.0], &f.small, Align::Right, TEXT);
    Ok(())
}

fn preview(c: &Canvas, f: &Fonts, m: &Model) -> Result<()> {
    c.fill(PREVIEW, WELL);
    let Some(v) = m.view else {
        let text = match m.status {
            Status::Paused => "Paused",
            Status::NoCamera => "No camera",
            _ => "Starting camera",
        };
        c.text(text, PREVIEW, &f.big, Align::Center, DIM);
        return Ok(());
    };
    let (w, h) = (v.size.0 as f32, v.size.1 as f32);
    let x0 = (PREVIEW[0] + (640.0 - w) / 2.0).floor();
    let y0 = (PREVIEW[1] + (360.0 - h) / 2.0).floor();
    let picture = [x0, y0, x0 + w, y0 + h];
    unsafe {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U { width: v.size.0 as u32, height: v.size.1 as u32 };
        let bitmap = c.rt.CreateBitmap(size, Some(v.pixels.as_ptr() as _), size.width * 4, &props)?;
        c.rt.DrawBitmap(&bitmap, Some(&rect(picture)), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        c.rt.PushAxisAlignedClip(&rect(picture), D2D1_ANTIALIAS_MODE_ALIASED);
    }
    let drawn = overlay(c, f, m, v, |p| {
        // Mirrored, like the picture.
        [x0 + w - p[0] * w / v.frame.0 as f32, y0 + p[1] * h / v.frame.1 as f32]
    });
    unsafe { c.rt.PopAxisAlignedClip() };
    drawn
}

/// Everything the decision was based on, over the picture. `to` maps camera to window positions.
fn overlay(c: &Canvas, f: &Fonts, m: &Model, v: &View, to: impl Fn(Pt) -> Pt) -> Result<()> {
    let Some(face) = &v.step.face else { return Ok(()) };
    let boxed = |r: Rect| {
        let (a, b) = (to([r[2], r[1]]), to([r[0], r[3]]));
        [a[0], a[1], b[0], b[1]]
    };
    c.frame(boxed(search_area(face)), BONE, 0.35);
    let [x, y, w, h] = face.bbox;
    let face_box = boxed([x, y, x + w, y + h]);
    c.frame(face_box, BONE, 0.9);
    let label = if v.step.face_remembered { "Face (hidden)".into() } else { format!("Face {:.0}%", face.score * 100.0) };
    let tag = [face_box[0], face_box[1] - 17.0, face_box[0] + 78.0, face_box[1]];
    c.fill(tag, WELL);
    c.text(&label, tag, &f.small, Align::Center, BONE);

    let area = Area::new(face, m.settings.zone_scale, m.settings.parts());
    let touching = v.step.touching == Some(true);
    for z in &area.zones {
        let ring = (0..=72).map(|i| to(z.outline(i as f32 / 72.0 * TAU)));
        // On the whole face knuckles can decide, so there the verdict sets the colour.
        let on = if area.whole_face { touching } else { touching && v.step.hands.iter().any(|h| z.has_tip(h)) };
        c.curve(ring, if on { RED } else { CYAN }, 2.0)?;
    }
    // In whole-face mode the eyes still show what the zone is measured from.
    for eye in face.eyes.map(&to).into_iter().filter(|_| area.whole_face) {
        c.line([eye[0] - 5.0, eye[1]], [eye[0] + 5.0, eye[1]], CYAN, 1.5);
        c.line([eye[0], eye[1] - 5.0], [eye[0], eye[1] + 5.0], CYAN, 1.5);
    }
    for hand in &v.step.hands {
        for (a, b) in BONES {
            c.line(to(hand[a]), to(hand[b]), BONE, 1.5);
        }
        for (i, p) in hand.iter().enumerate() {
            let inside = area.counts(i) && area.contains(*p);
            let radius = if is_tip(i) { 5.0 } else { 3.0 };
            c.dot(to(*p), radius + 1.5, WELL);
            c.dot(to(*p), radius, if inside { RED } else { ORANGE });
        }
    }
    Ok(())
}

fn readout(c: &Canvas, f: &Fonts, m: &Model) -> Result<()> {
    device(c, f, READOUT, "Detection", m.view.is_some());
    let [x0, y0, x1, _] = grow(READOUT, -10.0);
    let row = |i: usize, name: &str, value: &str, rgb: u32| {
        let y = y0 + 18.0 + i as f32 * 21.0;
        c.text(name, [x0, y, x1, y + 20.0], &f.small, Align::Left, DIM);
        c.text(value, [x0, y, x1, y + 20.0], &f.normal, Align::Right, rgb);
    };
    let step = m.view.map(|v| &v.step);
    let face = step.and_then(|s| s.face.as_ref());
    let area = face.map(|k| Area::new(k, m.settings.zone_scale, m.settings.parts()));
    // The hand with the most points inside is the one that decides.
    let (tips, joints) = step
        .zip(area.as_ref())
        .and_then(|(s, a)| s.hands.iter().map(|h| a.count(h)).max())
        .unwrap_or_default();
    let none = || "-".to_string();
    row(0, "Face", &match (face, step) {
        (Some(_), Some(s)) if s.face_remembered => "hidden by hand".into(),
        (Some(k), _) => format!("{:.0}% sure", k.score * 100.0),
        _ => none(),
    }, TEXT);
    row(1, "Hands", &step.map_or_else(none, |s| s.hands.len().to_string()), TEXT);
    let count = |n: usize, needed: usize| (format!("{n}  (needs {needed})"), if n >= needed { RED } else { TEXT });
    let (t, rgb) = count(tips, 1);
    row(2, "Fingertips in zone", &t, rgb);
    if m.settings.whole_face {
        let (t, rgb) = count(joints, JOINTS_NEEDED);
        row(3, "or knuckles in zone", &t, rgb);
    } else {
        let part = step.zip(area.as_ref()).and_then(|(s, a)| s.hands.iter().find_map(|h| a.part(h)));
        row(3, "Finger on", part.unwrap_or("-"), if part.is_some() { RED } else { TEXT });
    }
    row(4, "Analysis", &match m.view {
        Some(v) if v.step.touching.is_none() => "skipped, no movement".into(),
        Some(v) => format!("{:.0} ms", v.analysis_ms),
        None => none(),
    }, TEXT);

    // The hold meter: the alert comes when it is full.
    let (held, alerted) = m.view.and_then(|v| v.held).unwrap_or_default();
    let delay = m.settings.delay_seconds;
    let y = y0 + 132.0;
    c.text("Hold time", [x0, y, x1, y + 18.0], &f.small, Align::Left, DIM);
    c.text(&format!("{:.1} of {delay:.1} s", held.min(delay)), [x0, y, x1, y + 18.0], &f.normal, Align::Right, TEXT);
    let meter = [x0, y + 21.0, x1, y + 31.0];
    c.fill(meter, WELL);
    let part = if alerted { 1.0 } else if delay > 0.0 { (held / delay).min(1.0) as f32 } else { 0.0 };
    c.fill([meter[0], meter[1], meter[0] + (x1 - x0) * part, meter[3]], if alerted { RED } else { ORANGE });

    let (text, back, ink) = match (m.view, face, held > 0.0 || step.is_some_and(|s| s.touching == Some(true))) {
        (None, ..) => ("Not watching", WELL, DIM),
        _ if alerted => ("Alert", RED, WELL),
        (_, None, _) => ("No face", WELL, DIM),
        (_, _, true) => ("Touching", ORANGE, WELL),
        _ => ("Not touching", WELL, TEXT),
    };
    let big = [x0, y + 40.0, x1, y + 80.0];
    c.fill(big, back);
    c.text(text, big, &f.big, Align::Center, ink);

    let y = y + 92.0;
    let legend: [(&str, u32, f32); 4] = [
        (if m.settings.whole_face { "Face zone and eyes" } else { "Zones being watched" }, CYAN, 0.0),
        ("Fingertip (large), joint (small)", ORANGE, 5.0),
        ("Point that counts as touching", RED, 5.0),
        ("Face found, and area searched for hands", BONE, 0.0),
    ];
    for (i, (name, rgb, radius)) in legend.into_iter().enumerate() {
        let y = y + i as f32 * 19.0 + 9.0;
        if radius > 0.0 {
            c.dot([x0 + 6.0, y], radius, rgb);
        } else {
            c.line([x0, y], [x0 + 12.0, y], rgb, 2.0);
        }
        c.text(name, [x0 + 20.0, y - 9.0, x1, y + 9.0], &f.small, Align::Left, DIM);
    }
    Ok(())
}

// ------------------------------------------------------------------------------ statistics

/// Checked for contrast and colour blindness on `WELL`.
const WITH_ALERTS: u32 = 0xd98324;
const SILENT: u32 = 0x199fb0;
const GRID: u32 = 0x343434;
const CHART_DAYS: usize = 30;

fn plural(n: u32, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn duration(s: f64) -> String {
    let m = (s / 60.0) as u32;
    if m < 60 { format!("{m} min") } else { format!("{} h {:02} min", m / 60, m % 60) }
}

fn date(d: Date) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{} {}", d.2, MONTHS[(d.1.clamp(1, 12) - 1) as usize])
}

/// The top of the scale and the distance between its lines, both round.
fn scale(max: f64) -> (f64, f64) {
    let max = max.max(1.0);
    let ten = 10f64.powf((max / 4.0).log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].map(|k| k * ten).into_iter().find(|s| s * 4.0 >= max).unwrap_or(max);
    ((max / step).ceil() * step, step)
}

/// Touches per hour watched, a column for each day.
fn chart(c: &Canvas, f: &Fonts, m: &Model) -> Result<()> {
    device(c, f, PREVIEW, "Touches per hour watched", true);
    let [x0, y0, x1, y1] = PREVIEW;
    c.fill([x0, y0 + 20.0, x1, y1], WELL);
    let days: Vec<&Day> = m.stats.counted(m.settings.parts()).collect();
    let days = &days[days.len().saturating_sub(CHART_DAYS)..];
    let plot = [x0 + 40.0, y0 + 62.0, x1 - 16.0, y1 - 30.0];
    let high = days.iter().filter(|d| d.usable()).map(|d| d.per_hour()).reduce(f64::max);
    let Some(high) = high else {
        let middle = (y0 + y1) / 2.0;
        c.text("No full day yet", [x0, middle - 24.0, x1, middle + 4.0], &f.big, Align::Center, TEXT);
        let text = "A day shows up here once your face was in view for 30 minutes";
        c.text(text, [x0, middle + 6.0, x1, middle + 26.0], &f.small, Align::Center, DIM);
        return Ok(());
    };
    let (top, step) = scale(high);
    let y = |v: f64| plot[3] - (v / top) as f32 * (plot[3] - plot[1]);
    for i in 0..=(top / step).round() as usize {
        let v = i as f64 * step;
        let at = y(v).round() + 0.5;
        c.line([plot[0], at], [plot[2], at], GRID, 1.0);
        let label = if step < 1.0 { format!("{v:.1}") } else { format!("{v:.0}") };
        c.text(&label, [x0, at - 9.0, plot[0] - 8.0, at + 9.0], &f.small, Align::Right, DIM);
    }
    for (x, name, rgb) in [(plot[0], "With alerts", WITH_ALERTS), (plot[0] + 100.0, "Counted silently", SILENT)] {
        c.fill([x, y0 + 35.0, x + 10.0, y0 + 45.0], rgb);
        c.text(name, [x + 16.0, y0 + 31.0, x + 140.0, y0 + 49.0], &f.small, Align::Left, TEXT);
    }

    // A few days do not get columns spread over the whole width.
    let slot = (plot[2] - plot[0]) / days.len().max(10) as f32;
    let width = (slot - 2.0).min(24.0);
    let label_every = (44.0 / slot).ceil() as usize;
    let mut hovered = None;
    for (i, d) in days.iter().enumerate() {
        let left = plot[0] + i as f32 * slot;
        let mid = left + slot / 2.0;
        // Counted from the right, so that the latest day always has its date.
        if (days.len() - 1 - i).is_multiple_of(label_every) {
            c.text(&date(d.date), [mid - 24.0, plot[3] + 5.0, mid + 24.0, plot[3] + 23.0], &f.small, Align::Center, DIM);
        }
        if m.mouse.is_some_and(|p| p[0] >= left && p[0] < left + slot && p[1] >= plot[1] && p[1] < plot[3] + 24.0) {
            hovered = Some((mid, d));
        }
        if d.usable() {
            c.column([mid - width / 2.0, y(d.per_hour()), mid + width / 2.0, plot[3]], if d.alerts { WITH_ALERTS } else { SILENT });
        }
    }
    if let Some((mid, d)) = hovered {
        let lines = [
            format!("{}, {}", date(d.date), if d.alerts { "with alerts" } else { "silent" }),
            if d.usable() { format!("{:.1} touches per hour", d.per_hour()) } else { "Too short to compare".into() },
            format!("{} in {}", plural(d.touches, "touch", "touches"), duration(d.watched_s)),
            format!("{:.0} s with a hand on the face", d.touching_s),
        ];
        let (w, h) = (190.0, 82.0);
        let x = if mid + 14.0 + w > plot[2] { mid - 14.0 - w } else { mid + 14.0 };
        let tip = [x, plot[1] + 4.0, x + w, plot[1] + 4.0 + h];
        c.fill(tip, TITLE);
        for (i, line) in lines.iter().enumerate() {
            let y = tip[1] + 5.0 + i as f32 * 18.0;
            c.text(line, [x + 10.0, y, tip[2], y + 18.0], if i == 1 { &f.normal } else { &f.small }, Align::Left, TEXT);
        }
    }
    Ok(())
}

/// Is it getting better?
fn trend(c: &Canvas, f: &Fonts, m: &Model) -> Result<()> {
    device(c, f, READOUT, "Is it helping?", true);
    let [x0, y0, x1, y1] = grow(READOUT, -10.0);
    let line = |y: f32, text: &str, rgb: u32| c.text(text, [x0, y, x1, y + 18.0], &f.small, Align::Left, rgb);
    let big = [x0, y0 + 20.0, x1, y0 + 60.0];
    c.fill(big, WELL);
    match m.stats.trend(m.settings.parts()) {
        Trend::Collecting(more) => {
            c.text("Collecting", big, &f.big, Align::Center, DIM);
            line(y0 + 70.0, &format!("{} to go for a comparison.", plural(more as u32, "more day", "more days")), TEXT);
            line(y0 + 88.0, "A day counts from 30 min watched.", DIM);
        }
        Trend::Known { before, now, silent, zone_changed } => {
            c.text(&change(before.per_hour, now.per_hour), big, &f.big, Align::Center, TEXT);
            line(y0 + 66.0, "touches per hour watched, against", DIM);
            let n = before.days;
            line(y0 + 82.0, &if silent { format!("your {n} silent days") } else { format!("your first {n} days") }, DIM);

            let columns = |y: f32, name: &str, a: &str, b: &str, rgb: u32| {
                c.text(name, [x0, y, x1, y + 20.0], &f.small, Align::Left, DIM);
                c.text(a, [x0, y, x1 - 62.0, y + 20.0], &f.normal, Align::Right, rgb);
                c.text(b, [x0, y, x1, y + 20.0], &f.normal, Align::Right, rgb);
            };
            let y = y0 + 110.0;
            columns(y, "", if silent { "Silent" } else { "First" }, "Latest", DIM);
            columns(y + 21.0, "Touches / hour", &format!("{:.1}", before.per_hour), &format!("{:.1}", now.per_hour), TEXT);
            let s = |v: f64| format!("{v:.0} s");
            columns(y + 42.0, "On face / hour", &s(before.touching_per_hour), &s(now.touching_per_hour), TEXT);
            columns(y + 63.0, "Days", &before.days.to_string(), &now.days.to_string(), TEXT);
            if zone_changed {
                line(y + 90.0, "The Zone knob was moved between", TEXT);
                line(y + 106.0, "these days: a rough comparison.", TEXT);
            }
        }
    }
    let y = y1 - 92.0;
    if m.stats.failed {
        line(y - 16.0, "The statistics file cannot be written.", RED);
    }
    let parts = m.settings.parts();
    let names = if parts.face { "the whole face".into() } else { parts.names().join(", ") };
    line(y + 2.0, &format!("Days counted on {names}."), TEXT);
    line(y + 22.0, "A touch is a hold of half a second or", DIM);
    line(y + 38.0, "more, whatever the Delay knob says.", DIM);
    line(y + 60.0, "For the fairest answer, turn on Count", DIM);
    line(y + 76.0, "silently for 3 days, then off again.", DIM);
    Ok(())
}

/// Small differences are chance.
fn change(before: f64, now: f64) -> String {
    let percent = (now / before.max(0.01) - 1.0) * 100.0;
    match percent {
        _ if before < 0.01 && now < 0.01 => "No touches".into(),
        p if p.abs() < 10.0 => "About the same".into(),
        p if p < 0.0 => format!("{:.0}% fewer", -p),
        p if p > 200.0 => "Many more".into(),
        p => format!("{p:.0}% more"),
    }
}

fn rack(c: &Canvas, f: &Fonts, m: &Model) -> Result<()> {
    let s = m.settings;
    let unit = |x0: f32, x1: f32, name: &str, on: bool| device(c, f, [x0, RACK_Y.0, x1, RACK_Y.1], name, on);

    unit(8.0, 228.0, "Camera", matches!(m.status, Status::Watching | Status::NoFace));
    let r = Control::Camera.rect();
    c.text("Input", [r[0], r[1] - 18.0, r[2], r[1]], &f.small, Align::Left, DIM);
    c.fill(r, WELL);
    let name = if s.camera.is_empty() { "Automatic" } else { &s.camera };
    c.text(name, [r[0] + 8.0, r[1], r[2] - 20.0, r[3]], &f.small, Align::Left, ORANGE);
    let (ax, ay) = (r[2] - 11.0, (r[1] + r[3]) / 2.0);
    c.curve([[ax - 4.0, ay - 2.0], [ax, ay + 2.0], [ax + 4.0, ay - 2.0]].into_iter(), DIM, 1.5)?;
    if let Some(v) = m.view {
        c.text(&v.camera, [r[0], 488.0, r[2], 506.0], &f.small, Align::Left, TEXT);
        let size = format!("{} x {}, never saved", v.frame.0, v.frame.1);
        c.text(&size, [r[0], 506.0, r[2], 524.0], &f.small, Align::Left, DIM);
    }

    unit(232.0, 440.0, "Detector", true);
    knob(c, f, Control::Zone, s, "Zone", &format!("{:.0} %", s.zone_scale * 100.0))?;
    knob(c, f, Control::Delay, s, "Delay", &format!("{:.2} s", s.delay_seconds))?;
    let p = s.parts();
    button(c, f, Control::Eyes, "Eyes", p.eyes);
    button(c, f, Control::Nose, "Nose", p.nose);
    button(c, f, Control::Mouth, "Mouth", p.mouth);
    button(c, f, Control::Face, "Face", p.face);

    unit(444.0, 700.0, "Alert", s.alerts());
    knob(c, f, Control::Volume, s, "Volume", &format!("{:.0} %", s.volume * 100.0))?;
    button(c, f, Control::Tint, "Red screen tint", s.screen_tint);
    button(c, f, Control::Test, "Test alert", false);
    button(c, f, Control::Silent, "Count silently", s.silent);
    let hint = if s.silent { "No alerts, only counting" } else { "For days to compare with" };
    c.text(hint, [544.0, 556.0, 700.0, 576.0], &f.small, Align::Center, DIM);

    unit(704.0, 892.0, "System", m.autostart);
    button(c, f, Control::Autostart, "Start with Windows", m.autostart);
    button(c, f, Control::Quit, "Quit Face Guard", false);
    c.text("Double-click resets a knob", [714.0, 540.0, 890.0, 558.0], &f.small, Align::Left, DIM);
    c.text("Hold Shift for fine steps", [714.0, 558.0, 890.0, 576.0], &f.small, Align::Left, DIM);
    Ok(())
}

/// A panel with a title strip and the round "on" light of a Live device.
fn device(c: &Canvas, f: &Fonts, r: Rect, name: &str, on: bool) {
    c.fill(r, PANEL);
    c.fill([r[0], r[1], r[2], r[1] + 20.0], TITLE);
    c.dot([r[0] + 12.0, r[1] + 10.0], 4.5, WELL);
    c.dot([r[0] + 12.0, r[1] + 10.0], 3.5, if on { ORANGE } else { 0x6a6a6a });
    c.text(name, [r[0] + 24.0, r[1], r[2], r[1] + 20.0], &f.normal, Align::Left, TEXT);
}

fn button(c: &Canvas, f: &Fonts, control: Control, name: &str, on: bool) {
    let r = control.rect();
    c.fill(r, if on { ORANGE } else { WELL });
    c.text(name, r, &f.normal, Align::Center, if on { WELL } else { TEXT });
}

fn knob(c: &Canvas, f: &Fonts, control: Control, s: &Settings, name: &str, value: &str) -> Result<()> {
    let Some(k) = control.knob() else { return Ok(()) };
    let r = control.rect();
    let (cx, cy, radius) = ((r[0] + r[2]) / 2.0, r[1] + 54.0, 24.0);
    // From 7 o'clock over the top to 5 o'clock.
    let at = |t: f32, radius: f32| {
        let a = PI * (0.75 + 1.5 * t);
        [cx + a.cos() * radius, cy + a.sin() * radius]
    };
    let t = ((control.get(s) - k.min) / (k.max - k.min)).clamp(0.0, 1.0);
    c.text(name, [r[0], r[1], r[2], r[1] + 18.0], &f.small, Align::Center, TEXT);
    c.curve((0..=48).map(|i| at(i as f32 / 48.0, radius)), WELL, 4.0)?;
    if t > 0.0 {
        c.curve((0..=48).map(|i| at(t * i as f32 / 48.0, radius)), ORANGE, 4.0)?;
    }
    c.line([cx, cy], at(t, radius), TEXT, 2.5);
    let field = [cx - 32.0, r[3] - 24.0, cx + 32.0, r[3] - 4.0];
    c.fill(field, WELL);
    c.text(value, field, &f.small, Align::Center, ORANGE);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knobs_snap_and_stay_in_range() {
        let mut s = Settings::default();
        Control::Delay.set(&mut s, 1.234, false);
        assert!((s.delay_seconds - 1.2).abs() < 1e-6);
        Control::Delay.set(&mut s, 1.234, true);
        assert!((s.delay_seconds - 1.23).abs() < 1e-6);
        Control::Volume.set(&mut s, 7.0, false);
        assert_eq!(s.volume, 1.0);
    }

    #[test]
    fn the_scale_is_round_and_high_enough() {
        for (max, wanted) in [(0.0, (1.0, 0.5)), (7.3, (8.0, 2.0)), (18.0, (20.0, 5.0)), (41.0, (60.0, 20.0))] {
            assert_eq!(scale(max), wanted);
        }
    }

    #[test]
    fn controls_do_not_overlap() {
        for a in CONTROLS {
            let r = a.rect();
            assert!(r[2] <= SIZE.0 && r[3] <= SIZE.1);
            for (x, y) in [(r[0], r[1]), (r[2] - 1.0, r[3] - 1.0)] {
                assert_eq!(Control::at(x, y), Some(a));
            }
        }
    }
}
