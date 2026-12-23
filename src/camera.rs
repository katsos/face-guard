//! Webcam frames through Windows Media Foundation.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::core::{GUID, PWSTR};

use crate::vision::Frame;

const STREAM: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

/// Call once on the thread that uses the camera.
pub fn init() -> Result<()> {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        MFStartup(MF_VERSION, MFSTARTUP_LITE)?;
    }
    Ok(())
}

fn string(a: &IMFActivate, key: &GUID) -> Result<String> {
    unsafe {
        let (mut p, mut n) = (PWSTR::null(), 0);
        a.GetAllocatedString(key, &mut p, &mut n)?;
        let s = p.to_string();
        CoTaskMemFree(Some(p.0 as _));
        Ok(s?)
    }
}

fn devices() -> Result<Vec<(String, IMFActivate)>> {
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.context("no attributes")?;
        attrs.SetGUID(
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        )?;
        let (mut list, mut n) = (std::ptr::null_mut(), 0);
        MFEnumDeviceSources(&attrs, &mut list, &mut n)?;
        let mut out = vec![];
        for i in 0..n as usize {
            if let Some(a) = (*list.add(i)).take() {
                out.push((string(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME).unwrap_or_default(), a));
            }
        }
        CoTaskMemFree(Some(list as _));
        Ok(out)
    }
}

pub fn names() -> Result<Vec<String>> {
    Ok(devices()?.into_iter().map(|d| d.0).collect())
}

pub struct Camera {
    pub name: String,
    pub fps: f64,
    source: IMFMediaSource,
    reader: IMFSourceReader,
    w: usize,
    h: usize,
    stride: usize,
}

impl Camera {
    /// Open the first camera whose name contains `wanted`; infrared ones only when asked for.
    pub fn open(wanted: &str) -> Result<Camera> {
        let wanted = wanted.to_lowercase();
        let (name, activate) = devices()?
            .into_iter()
            .find(|(n, _)| {
                n.to_lowercase().contains(&wanted)
                    && (!wanted.is_empty() || !n.split_whitespace().any(|w| w == "IR"))
            })
            .context("no matching camera")?;
        unsafe {
            let source: IMFMediaSource = activate.ActivateObject()?;
            match Self::start(name, source.clone()) {
                Ok(c) => Ok(c),
                Err(e) => {
                    let _ = source.Shutdown(); // or the camera stays claimed
                    Err(e)
                }
            }
        }
    }

    unsafe fn start(name: String, source: IMFMediaSource) -> Result<Camera> {
        unsafe {
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1)?;
            let attrs = attrs.context("no attributes")?;
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
            let reader = MFCreateSourceReaderFromMediaSource(&source, &attrs)?;

            // The cheapest mode that is still sharp enough: close to 640x480, slow, uncompressed.
            let mut best: Option<(u64, IMFMediaType, u64, f64)> = None;
            for i in 0.. {
                let Ok(t) = reader.GetNativeMediaType(STREAM, i) else { break };
                let (Ok(size), Ok(rate)) =
                    (t.GetUINT64(&MF_MT_FRAME_SIZE), t.GetUINT64(&MF_MT_FRAME_RATE))
                else {
                    continue;
                };
                let (w, h) = (size >> 32, size & 0xffff_ffff);
                let fps = (rate >> 32) as f64 / (rate & 0xffff_ffff).max(1) as f64;
                if h < 360 || fps < 9.0 {
                    continue;
                }
                let sub = t.GetGUID(&MF_MT_SUBTYPE)?;
                let raw = sub == MFVideoFormat_NV12 || sub == MFVideoFormat_YUY2;
                let cost = w * h * fps as u64 * if raw { 1 } else { 3 };
                if best.as_ref().is_none_or(|b| cost < b.0) {
                    best = Some((cost, t, size, fps));
                }
            }
            let (_, native, size, _) = best.context("camera offers no usable video mode")?;
            reader.SetCurrentMediaType(STREAM, None, &native)?;
            let nv12 = MFCreateMediaType()?;
            nv12.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            // Without a size the reader may silently go back to another camera mode.
            nv12.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            nv12.SetUINT64(&MF_MT_FRAME_RATE, native.GetUINT64(&MF_MT_FRAME_RATE)?)?;
            reader.SetCurrentMediaType(STREAM, None, &nv12)?;
            // Trust what is delivered, not what was asked for.
            let actual = reader.GetCurrentMediaType(STREAM)?;
            let size = actual.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let rate = actual.GetUINT64(&MF_MT_FRAME_RATE)?;
            let fps = (rate >> 32) as f64 / (rate & 0xffff_ffff).max(1) as f64;
            let (w, h) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
            let stride = actual
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map_or(w, |s| s as usize);
            Ok(Camera { name, fps, source, reader, w, h, stride })
        }
    }

    pub fn size(&self) -> (usize, usize) {
        (self.w, self.h)
    }

    /// The current picture. Pictures queued while we slept come back at once and are dropped;
    /// one we had to wait for is fresh.
    pub fn read(&self) -> Result<Frame> {
        let fresh = Duration::from_secs_f64(0.3 / self.fps);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut last = None;
        for _ in 0..12 {
            let started = Instant::now();
            let (mut flags, mut sample) = (0, None);
            unsafe {
                self.reader.ReadSample(STREAM, 0, None, Some(&mut flags), None, Some(&mut sample))?;
            }
            let bad = MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0;
            if flags & bad as u32 != 0 || Instant::now() > deadline {
                bail!("camera stopped");
            }
            if sample.is_some() {
                last = sample;
                if started.elapsed() >= fresh {
                    break;
                }
            }
        }
        let sample = last.context("camera delivered no picture")?;
        unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut p, mut len) = (std::ptr::null_mut(), 0);
            buffer.Lock(&mut p, None, Some(&mut len))?;
            let data = std::slice::from_raw_parts(p, len as usize).to_vec();
            buffer.Unlock()?;
            // The converter may pad rows; NV12 is 1.5 rows per picture row.
            let stride = if data.len() == self.w * self.h * 3 / 2 { self.w } else { self.stride };
            // A buffer that does not fit the size would be read as noise: fail loudly instead.
            if stride < self.w || data.len() / stride < self.h * 3 / 2 || data.len() / stride > self.h * 3 / 2 + 64 {
                bail!("unexpected frame: {} bytes for {}x{}", data.len(), self.w, self.h);
            }
            Ok(Frame { w: self.w, h: self.h, stride, data })
        }
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // Releases the device, which switches its light off.
        let _ = unsafe { self.source.Shutdown() };
    }
}
