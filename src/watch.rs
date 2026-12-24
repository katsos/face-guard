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
    pub parts: Parts,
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
            parts: Parts::FEATURES,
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

        let touching = face.is_some_and(|k| {
            let area = Area::new(&k, self.zone_scale, self.parts);
            hands.iter().any(|h| area.touched(h))
        });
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

/// The parts of the face that are watched. The whole face stands alone; the others combine.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Parts {
    pub eyes: bool,
    pub nose: bool,
    pub mouth: bool,
    pub face: bool,
}

impl Parts {
    pub const FACE: Parts = Parts { eyes: false, nose: false, mouth: false, face: true };
    pub const FEATURES: Parts = Parts { eyes: true, nose: true, mouth: true, face: false };

    pub fn names(self) -> Vec<&'static str> {
        let all = [(self.eyes, "eyes"), (self.nose, "nose"), (self.mouth, "mouth"), (self.face, "face")];
        all.into_iter().filter(|p| p.0).map(|p| p.1).collect()
    }

    /// Reads names joined by "+".
    pub fn parse(text: &str) -> Option<Parts> {
        let mut parts = Parts::default();
        for name in text.split('+') {
            *match name {
                "eyes" => &mut parts.eyes,
                "nose" => &mut parts.nose,
                "mouth" => &mut parts.mouth,
                "face" => &mut parts.face,
                _ => return None,
            } = true;
        }
        Some(parts)
    }
}

/// An ellipse on the face, turned with the head.
pub struct Zone {
    pub name: &'static str,
    center: Pt,
    /// Unit vector from the left eye to the right one.
    axis: Pt,
    radii: Pt,
}

impl Zone {
    pub fn contains(&self, p: Pt) -> bool {
        let (x, y) = (p[0] - self.center[0], p[1] - self.center[1]);
        let [ax, ay] = self.axis;
        ((x * ax + y * ay) / self.radii[0]).powi(2) + ((y * ax - x * ay) / self.radii[1]).powi(2) <= 1.0
    }

    pub fn has_tip(&self, hand: &Hand) -> bool {
        (1..21).any(|i| is_tip(i) && self.contains(hand[i]))
    }

    /// The point on the outline at angle `t`, for drawing.
    pub fn outline(&self, t: f32) -> Pt {
        let (u, v) = (t.cos() * self.radii[0], t.sin() * self.radii[1]);
        let [ax, ay] = self.axis;
        [self.center[0] + u * ax - v * ay, self.center[1] + u * ay + v * ax]
    }
}

pub fn is_tip(i: usize) -> bool {
    i > 0 && i.is_multiple_of(4)
}

pub const JOINTS_NEEDED: usize = 3;

/// Where a hand must not be. Everything is measured in eye distances, so it follows the head.
pub struct Area {
    pub zones: Vec<Zone>,
    pub whole_face: bool,
}

impl Area {
    pub fn new(face: &Face, scale: f32, parts: Parts) -> Area {
        let mut area = Area { zones: vec![], whole_face: parts.face };
        let [l, r] = face.eyes;
        let (dx, dy) = (r[0] - l[0], r[1] - l[1]);
        let unit = dx.hypot(dy);
        // In profile the eyes nearly coincide; the box width keeps the zones face-sized.
        let size = unit.max(face.bbox[2] * 0.35);
        if unit < 1.0 || size < 6.0 {
            return area;
        }
        let axis = [dx / unit, dy / unit];
        let middle = |a: Pt, b: Pt| [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
        let mut add = |name, at: Pt, down: f32, across: f32, along: f32| {
            let center = [at[0] - axis[1] * down * size, at[1] + axis[0] * down * size];
            area.zones.push(Zone { name, center, axis, radii: [across * scale * size, along * scale * size] });
        };
        if parts.face {
            add("face", middle(l, r), 0.5, 1.4, 1.6);
        } else {
            // Big enough for the detector's error (about 0.1, at times 0.3 under a hand), small
            // enough to leave out the chin, cheeks and temples, where a resting head is held.
            let [a, b] = face.mouth;
            let lips = (a[0] - b[0]).hypot(a[1] - b[1]) / size / 2.0;
            if parts.eyes {
                add("eye", l, 0.0, 0.42, 0.34);
                add("eye", r, 0.0, 0.42, 0.34);
            }
            if parts.nose {
                add("nose", face.nose, -0.1, 0.36, 0.42);
            }
            if parts.mouth {
                // Reaches further up than down: fingers under the lower lip mostly hold the chin.
                add("mouth", middle(a, b), -0.06, lips.min(0.5) + 0.2, 0.3);
            }
        }
        area
    }

    pub fn contains(&self, p: Pt) -> bool {
        self.zones.iter().any(|z| z.contains(p))
    }

    /// Whether this landmark of a hand can count: any finger joint on the whole face, but only
    /// fingertips on eyes, nose and mouth, as knuckles there are mostly a head being held.
    pub fn counts(&self, i: usize) -> bool {
        is_tip(i) || (self.whole_face && i > 0)
    }

    /// How many fingertips and how many other finger joints lie inside.
    pub fn count(&self, hand: &Hand) -> (usize, usize) {
        let inside = |tip: bool| (1..21).filter(|&i| is_tip(i) == tip && self.contains(hand[i])).count();
        (inside(true), if self.whole_face { inside(false) } else { 0 })
    }

    /// Whether a hand touches. One fingertip is enough; on the whole face three knuckles count
    /// too, for when the tips are hidden (chin on the fist).
    // ponytail: 2D only, a hand held between face and camera counts as touching; the dwell time
    // absorbs brief passes. A depth cue (hand size vs face size) is the next step if that annoys.
    pub fn touched(&self, hand: &Hand) -> bool {
        let (tips, joints) = self.count(hand);
        tips > 0 || joints >= JOINTS_NEEDED
    }

    /// What the fingertips are on.
    pub fn part(&self, hand: &Hand) -> Option<&'static str> {
        let tips = (1..21).filter(|&i| is_tip(i)).map(|i| hand[i]);
        tips.flat_map(|p| self.zones.iter().find(|z| z.contains(p))).map(|z| z.name).next()
    }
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
        Face { bbox: [100.0, 80.0, 100.0, 130.0], eyes: [[128.0, 130.0], [172.0, 130.0]],
            nose: [150.0, 155.0], mouth: [[134.0, 178.0], [166.0, 178.0]], score: 0.9 }
    }

    fn away() -> Hand {
        [[400.0, 400.0]; 21]
    }

    #[test]
    fn only_fingertips_on_eyes_nose_and_mouth_touch() {
        let area = Area::new(&face(), 1.0, Parts::FEATURES);
        let with_tip = |p: Pt| {
            let mut hand = away();
            hand[8] = p;
            (area.touched(&hand), area.part(&hand))
        };
        for (p, name) in [([130.0, 128.0], "eye"), ([172.0, 134.0], "eye"), ([152.0, 158.0], "nose"), ([145.0, 184.0], "mouth")] {
            assert_eq!(with_tip(p), (true, Some(name)));
        }
        // Cheek, temple, forehead, chin.
        for p in [[190.0, 165.0], [203.0, 125.0], [150.0, 95.0], [150.0, 212.0]] {
            assert_eq!(with_tip(p), (false, None), "{p:?}");
        }
        // A fist under the nose: knuckles only.
        let mut fist = away();
        (5..8).for_each(|i| fist[i] = [150.0, 178.0]);
        assert!(!area.touched(&fist));
    }

    #[test]
    fn only_the_chosen_parts_count() {
        let on = |p: Pt| {
            let mut hand = away();
            hand[8] = p;
            hand
        };
        let (eye, nose, mouth) = (on([130.0, 128.0]), on([152.0, 158.0]), on([145.0, 184.0]));
        for (parts, expected) in [
            ("eyes", [true, false, false]),
            ("nose", [false, true, false]),
            ("mouth", [false, false, true]),
            ("eyes+mouth", [true, false, true]),
        ] {
            let parts = Parts::parse(parts).unwrap();
            let area = Area::new(&face(), 1.0, parts);
            assert_eq!([&eye, &nose, &mouth].map(|h| area.touched(h)), expected, "{parts:?}");
            assert_eq!(Parts::parse(&parts.names().join("+")), Some(parts));
        }
        assert_eq!(Parts::parse(""), None);
    }

    #[test]
    fn whole_face_includes_the_cheek_and_follows_the_scale() {
        let mut hand = away();
        assert!(!Area::new(&face(), 1.0, Parts::FACE).touched(&hand));
        hand[8] = [180.0, 160.0];
        assert!(Area::new(&face(), 1.0, Parts::FACE).touched(&hand));
        assert!(!Area::new(&face(), 0.3, Parts::FACE).touched(&hand));
    }

    #[test]
    fn outlines_are_the_borders_of_the_zones_on_a_tilted_head() {
        let tilted = Face { eyes: [[128.0, 110.0], [165.0, 140.0]], ..face() };
        for z in [Parts::FACE, Parts::FEATURES].into_iter().flat_map(|p| Area::new(&tilted, 1.0, p).zones) {
            for i in 0..12 {
                let p = z.outline(i as f32 * 0.5);
                let at = |k: f32| [0, 1].map(|a| z.center[a] + (p[a] - z.center[a]) * k);
                assert!(z.contains(at(0.98)) && !z.contains(at(1.02)));
            }
        }
    }

    #[test]
    fn hidden_tips_need_three_knuckles_on_the_whole_face() {
        let area = Area::new(&face(), 1.0, Parts::FACE);
        let mut hand = away();
        hand[5] = [150.0, 170.0];
        hand[6] = [152.0, 172.0];
        assert!(!area.touched(&hand));
        hand[9] = [154.0, 174.0];
        assert!(area.touched(&hand));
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
