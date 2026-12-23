//! Decides how often to look, whether a hand is on the face, and when that is an alarm.
//! Time is always passed in, so all of it is testable without a camera.

use anyhow::Result;

use crate::vision::{Detector, Face, Frame, Hand, Pt, Rect};

/// Seconds until the next look: nobody there / hands away / hand near the face.
const NO_FACE_S: f64 = 1.0;
const IDLE_S: f64 = 0.4;
const ACTIVE_S: f64 = 0.125;
/// Analyse at least this often even when nothing moves.
const FORCED_S: f64 = 2.0;
/// Keep looking quickly for this long after a hand was near.
const ACTIVE_HOLD_S: f64 = 1.5;
/// Mean brightness change (0-255) that counts as movement; camera noise is about 1.
const MOTION: f32 = 3.0;
/// A hand hides the face from the detector, so the last face stays valid meanwhile.
const HOLD_NEAR_S: f64 = 60.0;
const HOLD_S: f64 = 2.0;

pub struct Step {
    /// Is a hand on the face? `None` when nothing moved and the analysis was skipped.
    pub touching: Option<bool>,
    pub interval: f64,
    pub face: Option<Face>,
    /// The face was not detected this time (a hand hides it); this is where it last was.
    pub face_remembered: bool,
    pub hands: Vec<Hand>,
}

pub struct Watcher {
    detector: Detector,
    pub zone_scale: f32,
    face: Option<(Face, f64)>,
    reference: Vec<f32>,
    active_until: f64,
    last_full: f64,
}

impl Watcher {
    pub fn new(zone_scale: f32) -> Result<Watcher> {
        Ok(Watcher {
            detector: Detector::new()?,
            zone_scale,
            face: None,
            reference: vec![],
            active_until: f64::NEG_INFINITY,
            last_full: f64::NEG_INFINITY,
        })
    }

    pub fn reset(&mut self) {
        self.detector.reset();
        self.face = None;
        self.active_until = f64::NEG_INFINITY;
        self.last_full = f64::NEG_INFINITY;
    }

    pub fn step(&mut self, f: &Frame, now: f64) -> Result<Step> {
        // A hand cannot reach the face without moving: skip the models while all is still.
        if let Some((face, _)) = &self.face
            && now >= self.active_until
            && now - self.last_full < FORCED_S
            && !moved(&self.reference, &f.thumbnail(around(face, 1.0)))
        {
            return Ok(Step {
                touching: None,
                interval: IDLE_S,
                face: Some(*face),
                face_remembered: false,
                hands: vec![],
            });
        }

        let detected = self.detector.face(f)?;
        let known = detected.or(self.face.map(|k| k.0));
        let hands = match &known {
            Some(face) => self.detector.hands(f, now, search_area(face))?,
            None => {
                self.detector.reset();
                vec![]
            }
        };
        let near = known.is_some_and(|k| hand_near(&k, &hands));
        self.face = match (detected, self.face) {
            (Some(d), _) => Some((d, now)),
            (None, Some((_, seen))) => {
                let hold = if near { HOLD_NEAR_S } else { HOLD_S };
                self.face.filter(|_| now - seen <= hold)
            }
            _ => None,
        };
        let face = self.face.map(|k| k.0);
        if near && face.is_some() {
            self.active_until = now + ACTIVE_HOLD_S;
        }
        self.reference = face.map(|k| f.thumbnail(around(&k, 1.0))).unwrap_or_default();
        self.last_full = now;

        let touching = face.is_some_and(|k| hands.iter().any(|h| on_face(&k, h, self.zone_scale)));
        let interval = match face {
            None => NO_FACE_S,
            Some(_) if now < self.active_until => ACTIVE_S,
            Some(_) => IDLE_S,
        };
        Ok(Step {
            touching: Some(touching),
            interval,
            face,
            face_remembered: face.is_some() && detected.is_none(),
            hands,
        })
    }
}

fn moved(a: &[f32], b: &[f32]) -> bool {
    a.len() != b.len()
        || a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f32>() / a.len() as f32 > MOTION
}

/// The face box widened by `margin` box sizes on every side.
fn around(face: &Face, margin: f32) -> Rect {
    let [x, y, w, h] = face.bbox;
    [x - margin * w, y - margin * h, x + (1.0 + margin) * w, y + (1.0 + margin) * h]
}

/// Where new hands are looked for.
pub fn search_area(face: &Face) -> Rect {
    around(face, 1.2)
}

fn hand_near(face: &Face, hands: &[Hand]) -> bool {
    let r = around(face, 0.9);
    hands.iter().flatten().any(|p| p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3])
}

/// The face area: an ellipse measured in eye distances, so it follows the head's size and tilt.
pub struct Zone {
    center: Pt,
    /// Unit vector from the left eye to the right one.
    axis: Pt,
    radii: Pt,
}

impl Zone {
    pub fn new(face: &Face, scale: f32) -> Option<Zone> {
        let [l, r] = face.eyes;
        let (dx, dy) = (r[0] - l[0], r[1] - l[1]);
        let unit = dx.hypot(dy);
        // In profile the eyes nearly coincide; the box width keeps the zone face-sized.
        let size = unit.max(face.bbox[2] * 0.35);
        if unit < 1.0 || size < 6.0 {
            return None;
        }
        let axis = [dx / unit, dy / unit];
        let down = 0.5 * size;
        let center = [(l[0] + r[0]) / 2.0 - axis[1] * down, (l[1] + r[1]) / 2.0 + axis[0] * down];
        Some(Zone { center, axis, radii: [1.4 * scale * size, 1.6 * scale * size] })
    }

    pub fn contains(&self, p: Pt) -> bool {
        let (x, y) = (p[0] - self.center[0], p[1] - self.center[1]);
        let [ax, ay] = self.axis;
        ((x * ax + y * ay) / self.radii[0]).powi(2) + ((y * ax - x * ay) / self.radii[1]).powi(2) <= 1.0
    }

    /// The point on the outline at angle `t`, for drawing.
    pub fn outline(&self, t: f32) -> Pt {
        let (u, v) = (t.cos() * self.radii[0], t.sin() * self.radii[1]);
        let [ax, ay] = self.axis;
        [self.center[0] + u * ax - v * ay, self.center[1] + u * ay + v * ax]
    }

    /// How many fingertips and how many other finger joints lie inside.
    pub fn count(&self, hand: &Hand) -> (usize, usize) {
        let inside = |tip: bool| (1..21).filter(|&i| is_tip(i) == tip && self.contains(hand[i])).count();
        (inside(true), inside(false))
    }
}

pub fn is_tip(i: usize) -> bool {
    i > 0 && i.is_multiple_of(4)
}

pub const TIPS_NEEDED: usize = 1;
pub const JOINTS_NEEDED: usize = 3;

/// Whether a hand lies on the face. One fingertip is enough; when the tips are hidden (chin on
/// the fist, finger in the mouth) three knuckles count too.
// ponytail: 2D only, a hand held between face and camera counts as touching; the dwell time
// absorbs brief passes. A depth cue (hand size vs face size) is the next step if that annoys.
pub fn on_face(face: &Face, hand: &Hand, scale: f32) -> bool {
    Zone::new(face, scale).is_some_and(|z| {
        let (tips, joints) = z.count(hand);
        tips >= TIPS_NEEDED || joints >= JOINTS_NEEDED
    })
}

#[derive(Debug, PartialEq)]
pub enum Event {
    /// The hand has stayed long enough; the number counts up while it stays there.
    Alarm(usize),
    Clear,
}

/// Turns "touching" observations into alarms.
pub struct Alarm {
    pub dwell_s: f64,
    run: Option<Run>,
}

struct Run {
    since: f64,
    last_hit: f64,
    level: usize,
    fired: f64,
}

/// Detection drop-outs shorter than this do not end a touch.
const GAP_S: f64 = 0.6;
const REPEAT_S: f64 = 3.0;

impl Alarm {
    pub fn new(dwell_s: f64) -> Alarm {
        Alarm { dwell_s, run: None }
    }

    pub fn update(&mut self, now: f64, touching: bool) -> Option<Event> {
        let Some(run) = &mut self.run else {
            if touching {
                self.run = Some(Run { since: now, last_hit: now, level: 0, fired: now });
                if self.dwell_s <= 0.0 {
                    return self.update(now, true);
                }
            }
            return None;
        };
        if !touching {
            return if now - run.last_hit > GAP_S { self.clear() } else { None };
        }
        run.last_hit = now;
        let due = if run.level == 0 {
            now - run.since >= self.dwell_s
        } else {
            now - run.fired >= REPEAT_S
        };
        due.then(|| {
            run.level += 1;
            run.fired = now;
            Event::Alarm(run.level)
        })
    }

    /// How long the current touch has lasted, and whether it has raised the alarm.
    pub fn held(&self, now: f64) -> Option<(f64, bool)> {
        self.run.as_ref().map(|r| (now - r.since, r.level > 0))
    }

    /// Seconds from the first to the latest look that saw the current touch.
    pub fn lasted(&self) -> Option<f64> {
        self.run.as_ref().map(|r| r.last_hit - r.since)
    }

    /// Forget the current touch (paused, camera lost).
    pub fn clear(&mut self) -> Option<Event> {
        self.run.take().filter(|r| r.level > 0).map(|_| Event::Clear)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face() -> Face {
        Face { bbox: [100.0, 80.0, 100.0, 130.0], eyes: [[128.0, 130.0], [172.0, 130.0]], score: 0.9 }
    }

    #[test]
    fn fingertip_on_cheek_touches_and_hand_beside_does_not() {
        let mut hand = [[400.0, 400.0]; 21];
        assert!(!on_face(&face(), &hand, 1.0));
        hand[8] = [180.0, 160.0];
        assert!(on_face(&face(), &hand, 1.0));
        assert!(!on_face(&face(), &hand, 0.3));
    }

    #[test]
    fn outline_is_the_border_of_the_zone_on_a_tilted_head() {
        let tilted = Face { eyes: [[128.0, 110.0], [165.0, 140.0]], ..face() };
        let z = Zone::new(&tilted, 1.0).unwrap();
        for i in 0..12 {
            let p = z.outline(i as f32 * 0.5);
            let at = |k: f32| [0, 1].map(|a| z.center[a] + (p[a] - z.center[a]) * k);
            assert!(z.contains(at(0.98)) && !z.contains(at(1.02)));
        }
    }

    #[test]
    fn hidden_tips_need_three_knuckles() {
        let mut hand = [[400.0, 400.0]; 21];
        hand[5] = [150.0, 170.0];
        hand[6] = [152.0, 172.0];
        assert!(!on_face(&face(), &hand, 1.0));
        hand[9] = [154.0, 174.0];
        assert!(on_face(&face(), &hand, 1.0));
    }

    #[test]
    fn alarm_waits_repeats_and_clears() {
        let mut a = Alarm::new(1.0);
        assert_eq!(a.update(0.0, true), None);
        assert_eq!(a.update(0.5, false), None); // short drop-out is forgiven
        assert_eq!(a.update(1.0, true), Some(Event::Alarm(1)));
        assert_eq!(a.update(2.0, true), None);
        assert_eq!(a.update(4.0, true), Some(Event::Alarm(2)));
        assert_eq!(a.update(4.5, false), None);
        assert_eq!(a.update(4.7, false), Some(Event::Clear));
    }

    #[test]
    fn a_quick_scratch_is_silent() {
        let mut a = Alarm::new(1.0);
        a.update(0.0, true);
        assert_eq!(a.update(0.8, false), None);
        assert_eq!(a.update(1.2, true), None);
    }
}
