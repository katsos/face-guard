//! Diagnostics. Prints numbers only; no camera picture is stored.
//!   probe cameras            list the cameras
//!   probe live [seconds] [camera name]   what the watcher sees
//!   probe image FILE...      run on photos (.jpg/.png)
//!   probe pace FILE [seconds]   show one photo at the app's real pace, to measure CPU use
//!   probe panel FILE OUT.png [eyes+nose+mouth|face]   the settings window, showing a photo
//!   probe stats FILE.csv OUT.png [mouse x]   the statistics view of such a file
use std::time::Instant;

use face_guard::panel::{self, Control, Model, Status, View};
use face_guard::settings::Settings;
use face_guard::stats::{Counter, Stats};
use face_guard::watch::{Alarm, Parts};
use face_guard::{camera, vision::Frame, watch::Watcher};
use windows::Win32::Graphics::Direct2D::{D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES, D2D1CreateFactory, ID2D1Factory};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("cameras") => {
            camera::init()?;
            camera::names()?.iter().for_each(|n| println!("{n}"));
        }
        Some("live") => {
            camera::init()?;
            let seconds: f64 = args.get(1).map_or(Ok(15.0), |s| s.parse())?;
            let cam = camera::Camera::open(args.get(2).map_or("", |s| s))?;
            println!("{} {:?} at {:.0} fps", cam.name, cam.size(), cam.fps);
            for _ in 0..10 { cam.read()?; } // let the exposure settle
            print_stats(&cam.read()?);
            drop(cam);
            let cam = camera::Camera::open(args.get(2).map_or("", |s| s))?;
            println!("released and reopened");
            let mut w = Watcher::new(1.0)?;
            let start = Instant::now();
            let (mut looks, mut skipped, mut faces, mut hands, mut touching) = (0, 0, 0, 0, 0);
            let (mut wait, mut work, mut worst) = (0.0, 0.0, 0.0f64);
            while start.elapsed().as_secs_f64() < seconds {
                let t = Instant::now();
                let f = cam.read()?;
                wait += t.elapsed().as_secs_f64();
                let t = Instant::now();
                let s = w.step(&f, start.elapsed().as_secs_f64())?;
                let took = t.elapsed().as_secs_f64();
                work += took;
                worst = worst.max(took);
                looks += 1;
                skipped += s.touching.is_none() as u32;
                faces += s.face.is_some() as u32;
                hands += !s.hands.is_empty() as u32;
                touching += (s.touching == Some(true)) as u32;
                std::thread::sleep(std::time::Duration::from_secs_f64(s.interval));
            }
            println!("{looks} looks, {skipped} skipped as still, face in {faces}, hand in {hands}, touching in {touching}");
            println!("camera wait {:.1} ms, analysis {:.1} ms average, {:.1} ms worst",
                wait * 1e3 / looks as f64, work * 1e3 / looks as f64, worst * 1e3);
        }
        Some("image") => {
            for path in &args[1..] {
                let img = image::open(path)?.thumbnail(640, 640).to_rgb8();
                let f = Frame::from_rgb(img.width() as usize, img.height() as usize, &img);
                let mut w = Watcher::new(1.0)?;
                let s = w.step(&f, 0.0)?;
                let t = Instant::now();
                for i in 1..=20 { w.step(&f, i as f64 * 10.0)?; }
                println!("{path} {}x{}\n  touching {:?}, {:.1} ms\n  face {:?}\n  tips {:?}", f.w, f.h, s.touching,
                    t.elapsed().as_secs_f64() * 50.0,
                    s.face, s.hands.iter().map(|h| [4, 8, 12, 16, 20].map(|i| h[i].map(|v| v as i32))).collect::<Vec<_>>());
            }
        }
        Some("pace") => {
            let img = image::open(&args[1])?.thumbnail(640, 640).to_rgb8();
            let f = Frame::from_rgb(img.width() as usize, img.height() as usize, &img);
            let seconds: f64 = args.get(2).map_or(Ok(10.0), |s| s.parse())?;
            let mut w = Watcher::new(1.0)?;
            let start = Instant::now();
            let (mut looks, mut skipped) = (0, 0);
            let (mut alarm, mut counter, mut sums) = (Alarm::new(1.0), Counter::default(), (0.0, 0, 0.0));
            let mut alarms = 0;
            while start.elapsed().as_secs_f64() < seconds {
                let now = start.elapsed().as_secs_f64();
                let s = w.step(&f, now)?;
                looks += 1;
                skipped += s.touching.is_none() as u32;
                alarms += alarm.update(now, s.touching.unwrap_or(false)).is_some() as u32;
                let (a, b, c) = counter.step(now, s.face.is_some(), alarm.lasted());
                sums = (sums.0 + a, sums.1 + b, sums.2 + c);
                std::thread::sleep(std::time::Duration::from_secs_f64(s.interval));
            }
            println!("{looks} looks, {skipped} skipped as still; watched {:.1} s, touches {}, touching {:.1} s, alarms {alarms}", sums.0, sums.1, sums.2);
        }
        Some("panel") => {
            let img = image::open(&args[1])?.to_rgb8();
            let f = Frame::from_rgb(img.width() as usize, img.height() as usize, &img);
            let (mut w, mut alarm) = (Watcher::new(1.0)?, Alarm::new(1.0));
            let parts = args.get(3).map_or(Some(Parts::FEATURES), |p| Parts::parse(p)).ok_or_else(|| anyhow::anyhow!("unknown part"))?;
            w.parts = parts;
            let mut view = None;
            // Six looks at the active pace: long enough for the hold meter to be part full.
            for i in 0..6 {
                let (now, t) = (i as f64 * 0.125, Instant::now());
                let step = w.step(&f, now)?;
                let ms = t.elapsed().as_secs_f32() * 1e3;
                alarm.update(now, step.touching.unwrap_or(false));
                view = Some(View::new(&f, "Test photo", step, alarm.held(now), ms));
            }
            let status = if view.as_ref().is_some_and(|v| v.step.face.is_some()) { Status::Watching } else { Status::NoFace };
            let mut settings = Settings::default();
            settings.choose(parts);
            save_panel(&Model { settings: &settings, status, view: view.as_ref(), stats: &Stats::default(), today: (2026, 1, 1), show_stats: false, mouse: None, autostart: false, focus: None::<Control> }, &args[2])?;
        }
        Some("stats") => {
            let stats = Stats::load(std::path::Path::new(&args[1]));
            let mouse = args.get(3).map(|x| anyhow::Ok([x.parse()?, 200.0])).transpose()?;
            let today = stats.days.last().map_or((2026, 1, 1), |d| d.date);
            let settings = Settings::default();
            save_panel(&Model { settings: &settings, status: Status::Watching, view: None, stats: &stats, today, show_stats: true, mouse, autostart: false, focus: None }, &args[2])?;
        }
        _ => println!("usage: probe cameras | live [seconds] [camera] | image FILE... | pace FILE [seconds] | panel FILE OUT.png | stats FILE.csv OUT.png [mouse x]"),
    }
    Ok(())
}

fn save_panel(m: &Model, path: &str) -> anyhow::Result<()> {
    const SCALE: f32 = 1.5;
    camera::init()?;
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let (w, h) = ((panel::SIZE.0 * SCALE) as u32, (panel::SIZE.1 * SCALE) as u32);
        let bitmap = wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppPBGRA, WICBitmapCacheOnDemand)?;
        let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES { dpiX: 96.0 * SCALE, dpiY: 96.0 * SCALE, ..Default::default() };
        let rt = factory.CreateWicBitmapRenderTarget(&bitmap, &props)?;
        panel::draw(&rt, &panel::Fonts::new()?, m)?;
        let mut px = vec![0u8; (w * h * 4) as usize];
        bitmap.CopyPixels(std::ptr::null(), w * 4, &mut px)?;
        px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
        image::save_buffer(path, &px, w, h, image::ColorType::Rgba8)?;
    }
    Ok(())
}

/// Tells a covered lens (dark, flat) and a misread buffer (neighbouring rows unrelated) from a
/// normal picture without showing it.
fn print_stats(f: &Frame) {
    let mean = |v: &[u8]| v.iter().map(|&b| b as f64).sum::<f64>() / v.len() as f64;
    let (y, uv) = f.data.split_at(f.stride * f.h);
    let m = mean(y);
    let sd = (y.iter().map(|&b| (b as f64 - m).powi(2)).sum::<f64>() / y.len() as f64).sqrt();
    let rows = y.iter().zip(&y[f.stride..]).map(|(a, b)| a.abs_diff(*b) as f64).sum::<f64>() / (y.len() - f.stride) as f64;
    println!("brightness {m:.0} (spread {sd:.0}), row-to-row change {rows:.1}, colour planes {:.0}, {} bytes, expected {}",
        mean(uv), f.data.len(), f.w * f.h * 3 / 2);
}
