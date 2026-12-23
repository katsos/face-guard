//! Face, palm and hand-landmark models, run in-process on NV12 camera frames.
//! Pre/post-processing follows Habit Guard (MIT) and the OpenCV Zoo.

use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::Arc;

use anyhow::{Context, Result};
use rten::{Model, NodeId, RunOptions, ThreadPool};
use rten_tensor::{NdTensor, prelude::*};

pub type Pt = [f32; 2];
/// x0, y0, x1, y1
pub type Rect = [f32; 4];

/// One camera picture in NV12: a luma plane, then interleaved half-resolution chroma.
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub stride: usize,
    pub data: Vec<u8>,
}

impl Frame {
    pub fn from_rgb(w: usize, h: usize, rgb: &[u8]) -> Frame {
        let (w2, h2) = (w & !1, h & !1);
        let at = |x: usize, y: usize| {
            let i = (y * w + x) * 3;
            [rgb[i] as f32, rgb[i + 1] as f32, rgb[i + 2] as f32]
        };
        let mut data = Vec::with_capacity(w2 * h2 * 3 / 2);
        for y in 0..h2 {
            for x in 0..w2 {
                let [r, g, b] = at(x, y);
                data.push((16.0 + 0.257 * r + 0.504 * g + 0.098 * b) as u8);
            }
        }
        for y in (0..h2).step_by(2) {
            for x in (0..w2).step_by(2) {
                let [r, g, b] = at(x, y);
                data.push((128.0 - 0.148 * r - 0.291 * g + 0.439 * b) as u8);
                data.push((128.0 + 0.439 * r - 0.368 * g - 0.071 * b) as u8);
            }
        }
        Frame { w: w2, h: h2, stride: w2, data }
    }

    /// RGB (0-255) at a position: bilinear luma, nearest chroma, black outside the picture.
    #[inline]
    fn rgb(&self, x: f32, y: f32) -> [f32; 3] {
        if !(x >= 0.0 && y >= 0.0 && x < (self.w - 1) as f32 && y < (self.h - 1) as f32) {
            return [0.0; 3];
        }
        let (xi, yi) = (x as usize, y as usize);
        let (fx, fy) = (x - xi as f32, y - yi as f32);
        let i = yi * self.stride + xi;
        let p = |k: usize| self.data[k] as f32;
        let top = p(i) + (p(i + 1) - p(i)) * fx;
        let bottom = p(i + self.stride) + (p(i + self.stride + 1) - p(i + self.stride)) * fx;
        let l = 1.164 * (top + (bottom - top) * fy - 16.0);
        let c = (self.h + yi / 2) * self.stride + (xi & !1);
        let (u, v) = (p(c) - 128.0, p(c + 1) - 128.0);
        [l + 1.596 * v, l - 0.813 * v - 0.391 * u, l + 2.018 * u].map(|c| c.clamp(0.0, 255.0))
    }

    /// Resample into a `w`x`h` picture; `m` maps output pixels to frame pixels.
    fn warp(&self, m: [f32; 6], w: usize, h: usize, mut put: impl FnMut(usize, usize, [f32; 3])) {
        // Average several samples per output pixel when shrinking, or fine detail aliases.
        let n = (m[0].hypot(m[3]).ceil() as usize).clamp(1, 4);
        let norm = 1.0 / (n * n) as f32;
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0.0; 3];
                for s in 0..n * n {
                    let ox = x as f32 + ((s % n) as f32 + 0.5) / n as f32;
                    let oy = y as f32 + ((s / n) as f32 + 0.5) / n as f32;
                    let c = self.rgb(
                        m[0] * ox + m[1] * oy + m[2] - 0.5,
                        m[3] * ox + m[4] * oy + m[5] - 0.5,
                    );
                    for k in 0..3 {
                        sum[k] += c[k];
                    }
                }
                put(x, y, sum.map(|v| v * norm));
            }
        }
    }

    /// A mirrored BGRA copy that fits `max_w`x`max_h`, for the preview: width, height, pixels.
    pub fn mirrored_bgra(&self, max_w: usize, max_h: usize) -> (usize, usize, Vec<u8>) {
        let k = (self.w as f32 / max_w as f32).max(self.h as f32 / max_h as f32);
        let (w, h) = ((self.w as f32 / k).round() as usize, (self.h as f32 / k).round() as usize);
        let mut out = Vec::with_capacity(w * h * 4);
        for y in 0..h {
            for x in (0..w).rev() {
                let at = |v: usize, n: usize| ((v as f32 + 0.5) * k - 0.5).clamp(0.0, n as f32 - 1.01);
                let [r, g, b] = self.rgb(at(x, self.w), at(y, self.h));
                out.extend([b as u8, g as u8, r as u8, 255]);
            }
        }
        (w, h, out)
    }

    /// A tiny brightness map of `r`, for the motion gate.
    pub fn thumbnail(&self, r: Rect) -> Vec<f32> {
        const W: usize = 32;
        const H: usize = 24;
        const N: usize = 4;
        let (sx, sy) = ((r[2] - r[0]) / (W * N) as f32, (r[3] - r[1]) / (H * N) as f32);
        let mut out = vec![0.0; W * H];
        for y in 0..H * N {
            let py = ((r[1] + y as f32 * sy).max(0.0) as usize).min(self.h - 1);
            for x in 0..W * N {
                let px = ((r[0] + x as f32 * sx).max(0.0) as usize).min(self.w - 1);
                out[y / N * W + x / N] += self.data[py * self.stride + px] as f32 / (N * N) as f32;
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    /// x, y, width, height
    pub bbox: [f32; 4],
    /// The eyes, left to right in the image.
    pub eyes: [Pt; 2],
    pub nose: Pt,
    /// The corners of the mouth.
    pub mouth: [Pt; 2],
    pub score: f32,
}

pub type Hand = [Pt; 21];

const FACE_W: usize = 320;
const FACE_H: usize = 256;
const PALM_IN: usize = 192;
const HAND_IN: usize = 224;
const FACE_SCORE: f32 = 0.6;
const PALM_SCORE: f32 = 0.5;
/// A new hand needs more confidence than one already followed, so a half-hidden hand
/// at the mouth does not flicker while shoulders and beards are not taken for hands.
const HAND_START: f32 = 0.7;
const HAND_KEEP: f32 = 0.5;
const MAX_HANDS: usize = 2;
const RESCAN_S: f64 = 1.0;

struct Net {
    model: Model,
    input: NodeId,
    outputs: Vec<NodeId>,
}

impl Net {
    fn load(bytes: &'static [u8]) -> Result<Net> {
        let model = Model::load_static_slice(bytes)?;
        let input = *model.input_ids().first().context("model has no input")?;
        let outputs = model.output_ids().to_vec();
        Ok(Net { model, input, outputs })
    }

    /// Run, returning every output flattened, in the model's own order.
    fn run(&self, x: NdTensor<f32, 4>, pool: &Arc<ThreadPool>) -> Result<Vec<Vec<f32>>> {
        let opts = RunOptions::default().with_thread_pool(Some(pool.clone()));
        let out = self.model.run(vec![(self.input, x.view().into())], &self.outputs, Some(opts))?;
        out.into_iter()
            .map(|v| Ok(v.into_tensor::<f32>().context("output is not f32")?.to_vec()))
            .collect()
    }
}

/// A square, rotated crop that turns a hand upright.
#[derive(Clone, Copy)]
struct Roi {
    center: Pt,
    size: f32,
    angle: f32,
}

impl Roi {
    fn new(center: Pt, size: f32, dir: Pt) -> Roi {
        let angle = -FRAC_PI_2 - dir[1].atan2(dir[0]);
        Roi { center, size: size.max(8.0), angle: (angle + PI).rem_euclid(2.0 * PI) - PI }
    }

    /// Crop pixels to frame pixels.
    fn matrix(&self) -> [f32; 6] {
        let k = self.size / HAND_IN as f32;
        let (s, c) = self.angle.sin_cos();
        let half = HAND_IN as f32 / 2.0;
        [
            c * k,
            s * k,
            self.center[0] - (c + s) * k * half,
            -s * k,
            c * k,
            self.center[1] - (c - s) * k * half,
        ]
    }
}

fn unit(v: Pt) -> Pt {
    let n = v[0].hypot(v[1]);
    if n > 1e-6 { [v[0] / n, v[1] / n] } else { [0.0, -1.0] }
}

fn roi_from_landmarks(p: &Hand) -> Roi {
    let dir = [p[9][0] - p[0][0], p[9][1] - p[0][1]];
    let fold = |i: usize, f: fn(f32, f32) -> f32| p.iter().map(|q| q[i]).reduce(f).unwrap();
    let (x0, x1) = (fold(0, f32::min), fold(0, f32::max));
    let (y0, y1) = (fold(1, f32::min), fold(1, f32::max));
    let (w, h, u) = (x1 - x0, y1 - y0, unit(dir));
    let center = [(x0 + x1) / 2.0 + u[0] * 0.1 * h, (y0 + y1) / 2.0 + u[1] * 0.1 * h];
    Roi::new(center, 2.0 * w.max(h), dir)
}

fn iou(a: Rect, b: Rect) -> f32 {
    let w = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0);
    let h = (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let area = |r: Rect| (r[2] - r[0]) * (r[3] - r[1]);
    w * h / (area(a) + area(b) - w * h).max(1e-6)
}

pub struct Detector {
    face: Net,
    palm: Net,
    hand: Net,
    pool: Arc<ThreadPool>,
    anchors: Vec<Pt>,
    tracked: Vec<Hand>,
    last_scan: f64,
}

impl Detector {
    pub fn new() -> Result<Detector> {
        // Two feature maps: 24x24 cells with 2 anchors, then 12x12 cells with 6.
        let mut anchors = Vec::with_capacity(2016);
        for (grid, per_cell) in [(24, 2), (12, 6)] {
            for i in 0..grid * grid * per_cell {
                let cell = i / per_cell;
                let at = |v: usize| (v as f32 + 0.5) / grid as f32;
                anchors.push([at(cell % grid), at(cell / grid)]);
            }
        }
        Ok(Detector {
            face: Net::load(include_bytes!("../models/face_detection_yunet_256x320.onnx"))?,
            palm: Net::load(include_bytes!("../models/palm_detection_mediapipe_2023feb.onnx"))?,
            hand: Net::load(include_bytes!("../models/handpose_estimation_mediapipe_2023feb.onnx"))?,
            pool: Arc::new(ThreadPool::with_num_threads(2)),
            anchors,
            tracked: vec![],
            last_scan: f64::NEG_INFINITY,
        })
    }

    pub fn reset(&mut self) {
        self.tracked.clear();
        self.last_scan = f64::NEG_INFINITY;
    }

    /// The most prominent face, in frame pixels.
    pub fn face(&self, f: &Frame) -> Result<Option<Face>> {
        let k = (f.w as f32 / FACE_W as f32).max(f.h as f32 / FACE_H as f32);
        let mut x = NdTensor::<f32, 4>::zeros([1, 3, FACE_H, FACE_W]);
        f.warp([k, 0.0, 0.0, 0.0, k, 0.0], FACE_W, FACE_H, |px, py, c| {
            for ch in 0..3 {
                x[[0, ch, py, px]] = c[2 - ch]; // BGR, 0-255
            }
        });
        // Outputs: cls, obj, bbox, kps, each at strides 8, 16, 32.
        let out = self.face.run(x, &self.pool)?;
        let mut best: Option<Face> = None;
        for (s, stride) in [8usize, 16, 32].into_iter().enumerate() {
            let (cls, obj, bb, kp) = (&out[s], &out[3 + s], &out[6 + s], &out[9 + s]);
            let (cols, st) = (FACE_W / stride, stride as f32 * k);
            for i in 0..cls.len() {
                let score = (cls[i].clamp(0.0, 1.0) * obj[i].clamp(0.0, 1.0)).sqrt();
                if score < FACE_SCORE {
                    continue;
                }
                let (c, r) = ((i % cols) as f32, (i / cols) as f32);
                let b = &bb[i * 4..i * 4 + 4];
                let (w, h) = (b[2].exp() * st, b[3].exp() * st);
                // The biggest confident box wins, so overlapping candidates need no NMS.
                if best.is_some_and(|p| p.bbox[2] * p.bbox[3] * p.score >= w * h * score) {
                    continue;
                }
                let p = &kp[i * 10..i * 10 + 10];
                let at = |k: usize| [(p[2 * k] + c) * st, (p[2 * k + 1] + r) * st];
                let mut eyes = [at(0), at(1)];
                eyes.sort_by(|a, b| a[0].total_cmp(&b[0]));
                let (cx, cy) = ((c + b[0]) * st, (r + b[1]) * st);
                best = Some(Face { bbox: [cx - w / 2.0, cy - h / 2.0, w, h], eyes, nose: at(2), mouth: [at(3), at(4)], score });
            }
        }
        Ok(best)
    }

    /// Hands in the frame. New ones are looked for inside `search`, known ones are followed.
    pub fn hands(&mut self, f: &Frame, now: f64, search: Rect) -> Result<Vec<Hand>> {
        let mut rois: Vec<(Roi, f32)> =
            self.tracked.iter().map(|h| (roi_from_landmarks(h), HAND_KEEP)).collect();
        // Finding a palm is the expensive step, following one is cheap.
        if rois.is_empty() || (rois.len() < MAX_HANDS && now - self.last_scan >= RESCAN_S) {
            self.last_scan = now;
            for roi in self.palms(f, search)? {
                let known = rois.iter().any(|(o, _)| {
                    (roi.center[0] - o.center[0]).hypot(roi.center[1] - o.center[1])
                        < 0.5 * roi.size.min(o.size)
                });
                if rois.len() < MAX_HANDS && !known {
                    rois.push((roi, HAND_START));
                }
            }
        }
        self.tracked.clear();
        for (roi, needed) in rois {
            let (points, score) = self.landmarks(f, roi)?;
            if score >= needed && points.iter().flatten().all(|v| v.is_finite()) {
                self.tracked.push(points);
            }
        }
        Ok(self.tracked.clone())
    }

    fn palms(&self, f: &Frame, r: Rect) -> Result<Vec<Roi>> {
        let r = [r[0].max(0.0), r[1].max(0.0), r[2].min(f.w as f32), r[3].min(f.h as f32)];
        let side = (r[2] - r[0]).max(r[3] - r[1]);
        if side < 16.0 {
            return Ok(vec![]);
        }
        // Letterbox the search area into the square input, centred.
        let (ox, oy) = ((r[0] + r[2] - side) / 2.0, (r[1] + r[3] - side) / 2.0);
        let k = side / PALM_IN as f32;
        let mut x = NdTensor::<f32, 4>::zeros([1, PALM_IN, PALM_IN, 3]);
        f.warp([k, 0.0, ox, 0.0, k, oy], PALM_IN, PALM_IN, |px, py, c| {
            for ch in 0..3 {
                x[[0, py, px, ch]] = c[ch] / 255.0;
            }
        });
        let out = self.palm.run(x, &self.pool)?;
        let (boxes, scores) =
            if out[0].len() > out[1].len() { (&out[0], &out[1]) } else { (&out[1], &out[0]) };
        let mut found: Vec<(f32, Rect, Roi)> = vec![];
        for (i, a) in self.anchors.iter().enumerate() {
            let score = 1.0 / (1.0 + (-scores[i]).exp());
            if score < PALM_SCORE {
                continue;
            }
            let b = &boxes[i * 18..i * 18 + 18];
            let px = |j: usize| ox + (b[j] + a[0] * PALM_IN as f32) * k;
            let py = |j: usize| oy + (b[j] + a[1] * PALM_IN as f32) * k;
            let (cx, cy, w, h) = (px(0), py(1), b[2] * k, b[3] * k);
            // Key points: 0 is the wrist, 2 the base of the middle finger.
            let dir = [px(8) - px(4), py(9) - py(5)];
            let u = unit(dir);
            let center = [cx + u[0] * 0.5 * h, cy + u[1] * 0.5 * h];
            let rect = [cx - w / 2.0, cy - h / 2.0, cx + w / 2.0, cy + h / 2.0];
            found.push((score, rect, Roi::new(center, 2.6 * w.max(h), dir)));
        }
        found.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut kept: Vec<(Rect, Roi)> = vec![];
        for (_, rect, roi) in found {
            if kept.iter().all(|(o, _)| iou(*o, rect) <= 0.3) {
                kept.push((rect, roi));
            }
        }
        Ok(kept.into_iter().map(|(_, roi)| roi).collect())
    }

    fn landmarks(&self, f: &Frame, roi: Roi) -> Result<(Hand, f32)> {
        let m = roi.matrix();
        let mut x = NdTensor::<f32, 4>::zeros([1, HAND_IN, HAND_IN, 3]);
        f.warp(m, HAND_IN, HAND_IN, |px, py, c| {
            for ch in 0..3 {
                x[[0, py, px, ch]] = c[ch] / 255.0;
            }
        });
        let out = self.hand.run(x, &self.pool)?;
        let points = std::array::from_fn(|i| {
            let (x, y) = (out[0][i * 3], out[0][i * 3 + 1]);
            [m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5]]
        });
        Ok((points, out[1][0]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roi_turns_a_sideways_hand_upright() {
        // Fingers point right: the crop's top centre must map to the right of the hand's centre.
        let m = Roi::new([100.0, 50.0], 40.0, [1.0, 0.0]).matrix();
        let (x, y) = (HAND_IN as f32 / 2.0, 0.0);
        let p = [m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5]];
        assert!((p[0] - 120.0).abs() < 0.01 && (p[1] - 50.0).abs() < 0.01, "{p:?}");
    }

    #[test]
    fn nv12_round_trip_keeps_colour() {
        let f = Frame::from_rgb(4, 4, &[200, 100, 50].repeat(16));
        let c = f.rgb(1.0, 1.0);
        assert!((c[0] - 200.0).abs() < 5.0 && (c[1] - 100.0).abs() < 5.0 && (c[2] - 50.0).abs() < 5.0);
    }
}
