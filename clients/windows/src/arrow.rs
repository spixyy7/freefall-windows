//! The arrow that shows where the agent acts: the Drop of the macOS app
//! (`app/Sources/FreefallClient/UI`: Flight, BuddyViews, Theme), with its
//! shape, colours, arc, trail and ripple. It waits at the user's pointer while
//! the agent thinks, flies to the place of the next action before that action
//! happens, and stays there. Everything here is arithmetic on times and
//! points, and a small painter into a buffer; the window is `win/arrow.rs`.

use freefall_client_core::plan::PlannedEvent;

pub type Point = [f64; 2];

/// The Drop's box at 100 %: 28 units, its tip at (3, 3), the middle of its
/// round end at (16, 16).
const TIP: f64 = 3.0;
const MIDDLE: f64 = 16.0;
const RADIUS: f64 = 9.0;
/// From the pointer to where the tip waits.
const REST: Point = [24.0, 20.0];
/// What the glow needs around the box.
const GLOW: f64 = 24.0;

type Rgb = [f64; 3];

const WHITE: Rgb = [1.0, 1.0, 1.0];
const INK: Rgb = [0.082, 0.09, 0.11];

/// The colours of one arrow, made from the one the user chose.
#[derive(Debug, Clone, PartialEq)]
pub struct Paint {
    main: Rgb,
    light: Rgb,
    deep: Rgb,
    /// The line around it: white, unless it is nearly white itself.
    rim: Rgb,
    /// The check mark: what can be seen on it.
    mark: Rgb,
}

impl Paint {
    pub fn new(color: [u8; 3]) -> Paint {
        let main = color.map(|c| c as f64 / 255.0);
        let linear = |c: f64| {
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let light = 0.2126 * linear(main[0]) + 0.7152 * linear(main[1]) + 0.0722 * linear(main[2]);
        // The dark mark from where it has more contrast than a white one, with
        // a lean towards white, which the colours of the original have.
        let mark = if light > 0.42 { INK } else { WHITE };
        Paint {
            main,
            light: mix(main, WHITE, 0.26),
            deep: mix(main, [0.0; 3], 0.12),
            rim: if light > 0.78 { mix(main, INK, 0.72) } else { WHITE },
            mark,
        }
    }
}

const TRAIL_DOTS: usize = 24;
const TRAIL_STEP_S: f64 = 0.007;
const RIPPLE_S: f64 = 0.6;
const FADE_IN_S: f64 = 0.16;
const FADE_OUT_S: f64 = 0.3;
/// How long the arrow stays, with a check mark, after the last word.
const DONE_S: f64 = 0.9;
const SHIMMER_S: f64 = 1.1;
/// An arrow that rests this long after an action shimmers: the agent thinks.
const THINKS_AFTER_S: f64 = 0.6;

fn ease(u: f64) -> f64 {
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
    }
}

fn distance(a: Point, b: Point) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// A flight from one point to another, arcing over it (up the screen).
#[derive(Debug, Clone, PartialEq)]
struct Flight {
    from: Point,
    over: Point,
    to: Point,
    start: f64,
    seconds: f64,
}

impl Flight {
    fn new(from: Point, to: Point, scale: f64, now: f64) -> Flight {
        let d = distance(from, to).max(0.001);
        let mut n = [-(to[1] - from[1]) / d, (to[0] - from[0]) / d];
        if n[1] > 0.0 || (n[1] == 0.0 && n[0] > 0.0) {
            n = [-n[0], -n[1]];
        }
        let lift = (d * 0.22).min(110.0 * scale);
        Flight {
            from,
            over: [
                (from[0] + to[0]) / 2.0 + n[0] * lift,
                (from[1] + to[1]) / 2.0 + n[1] * lift,
            ],
            to,
            start: now,
            // Quicker than on macOS: every action waits for it.
            seconds: (d / scale / 1900.0).clamp(0.26, 0.6),
        }
    }

    fn part(&self, now: f64) -> f64 {
        ((now - self.start) / self.seconds).clamp(0.0, 1.0)
    }

    fn over(&self, now: f64) -> bool {
        now >= self.start + self.seconds
    }

    fn point(&self, e: f64) -> Point {
        let (a, b, c) = ((1.0 - e) * (1.0 - e), 2.0 * (1.0 - e) * e, e * e);
        [0, 1].map(|i| a * self.from[i] + b * self.over[i] + c * self.to[i])
    }

    /// Where the tip is, how far it leans into the flight (degrees) and its size.
    fn pose(&self, now: f64) -> (Point, f64, f64) {
        let u = self.part(now);
        let e = ease(u);
        let way =
            [0, 1].map(|i| 2.0 * (1.0 - e) * (self.over[i] - self.from[i]) + 2.0 * e * (self.to[i] - self.over[i]));
        // At rest the tip points up and to the left, at -135 degrees.
        let mut lean = way[1].atan2(way[0]).to_degrees() + 135.0;
        if lean > 180.0 {
            lean -= 360.0;
        }
        let w = (std::f64::consts::PI * u).sin();
        (self.point(e), (lean * w).clamp(-40.0, 40.0), 1.0 + 0.12 * w)
    }

    /// Behind the Drop's round end, which is `middle` right of and below its tip.
    fn trail(&self, now: f64, middle: f64) -> Vec<Dot> {
        (1..=TRAIL_DOTS)
            .map(|i| (i, now - (i - 1) as f64 * TRAIL_STEP_S))
            .take_while(|(_, t)| *t > self.start)
            .map(|(i, t)| {
                let k = (i - 1) as f64 / (TRAIL_DOTS - 1) as f64;
                Dot {
                    at: self.point(ease(self.part(t))).map(|v| v + middle),
                    size: 9.0 - 7.5 * k,
                    alpha: 0.5 * (1.0 - k),
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Dot {
    pub at: Point,
    /// Diameter at 100 %.
    pub size: f64,
    pub alpha: f64,
}

/// One picture of the arrow. Points are physical pixels on the screen.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Scene {
    pub tip: Point,
    pub lean: f64,
    pub size: f64,
    pub alpha: f64,
    pub trail: Vec<Dot>,
    /// Where a ring spreads, and how far it is (0 to 1).
    pub ripple: Option<(Point, f64)>,
    /// How far the band of light is (0 to 1).
    pub shimmer: Option<f64>,
    /// How much of the check mark shows (0 to 1).
    pub check: f64,
}

/// The way of the pointer while a button is down: each point with the seconds
/// since the first event.
pub fn drag_path(events: &[PlannedEvent]) -> Vec<(f64, Point)> {
    let (mut at, mut down, mut t) = (None, false, 0.0);
    let mut out = Vec::new();
    for e in events {
        match e {
            PlannedEvent::MouseDown { .. } => {
                down = true;
                out.extend(at.map(|p| (t, p)));
            }
            PlannedEvent::MouseUp { .. } => down = false,
            PlannedEvent::MouseMove { x, y } => {
                at = Some([*x, *y]);
                if down {
                    out.push((t, [*x, *y]));
                }
            }
            PlannedEvent::Sleep { ms } => t += *ms as f64 / 1000.0,
            _ => {}
        }
    }
    if out.len() > 1 { out } else { Vec::new() }
}

/// What the arrow does over time. Times are seconds of one clock.
#[derive(Debug, Default)]
pub struct Stage {
    tip: Point,
    /// There is an arrow on the screen since then.
    since: Option<f64>,
    busy: bool,
    /// It has gone to an action of this request, so it no longer waits at the pointer.
    parked: bool,
    flight: Option<Flight>,
    drag: Option<(Vec<(f64, Point)>, f64)>,
    ripple: Option<(Point, f64)>,
    speed: Point,
    last: f64,
    acted: f64,
    /// When the request was over, and whether it ends with a check mark.
    rested: Option<f64>,
    done: bool,
    /// Windows' "Animation effects" are off.
    pub still: bool,
}

impl Stage {
    fn appear(&mut self, pointer: Point, scale: f64, now: f64) {
        if self.since.is_none() {
            self.tip = [0, 1].map(|i| pointer[i] + REST[i] * scale);
            self.since = Some(now);
            self.speed = [0.0; 2];
            self.last = now;
        }
        self.rested = None;
    }

    /// The agent begins to work on a request.
    pub fn busy(&mut self, pointer: Point, scale: f64, now: f64) {
        self.appear(pointer, scale, now);
        self.busy = true;
        self.parked = false;
        self.acted = now;
    }

    /// The agent acts at `to` next. Answers how many seconds until the arrow is there.
    pub fn go(&mut self, to: Point, pointer: Point, scale: f64, now: f64) -> f64 {
        self.appear(pointer, scale, now);
        self.parked = true;
        self.drag = None;
        let d = distance(self.tip, to);
        if self.still || d < 3.0 * scale {
            self.tip = to;
            self.flight = None;
            self.ripple = Some((to, now));
            self.acted = now;
            return if d < 3.0 * scale { 0.0 } else { 0.15 };
        }
        let flight = Flight::new(self.tip, to, scale, now);
        let seconds = flight.seconds;
        self.acted = now + seconds;
        self.flight = Some(flight);
        // The eye needs a moment between the landing and what it causes.
        seconds + 0.05
    }

    /// The agent drags along `path` from now on.
    pub fn drag(&mut self, path: Vec<(f64, Point)>, now: f64) {
        if self.since.is_some() && !path.is_empty() {
            self.flight = None;
            self.acted = now + path[path.len() - 1].0;
            self.drag = Some((path, now));
        }
    }

    /// The request is over. Only one that was `done` gets a check mark.
    pub fn rest(&mut self, done: bool, now: f64) {
        self.busy = false;
        self.done = done && self.parked;
        if self.since.is_some() && self.rested.is_none() {
            self.rested = Some(now);
        }
    }

    /// Whether anything is on the screen.
    pub fn shown(&self) -> bool {
        self.since.is_some()
    }

    /// The picture for this moment, with the user's pointer where it is. None
    /// when there is nothing to show.
    pub fn at(&mut self, pointer: Point, scale: f64, now: f64) -> Option<Scene> {
        let since = self.since?;
        let dt = (now - self.last).clamp(0.0, 0.05);
        self.last = now;
        let gone = self.rested.map(|t| now - t - if self.done { DONE_S } else { 0.0 });
        if gone.is_some_and(|t| t >= FADE_OUT_S) {
            *self = Stage {
                still: self.still,
                ..Stage::default()
            };
            return None;
        }
        let mut s = Scene {
            size: 1.0,
            alpha: ((now - since) / FADE_IN_S)
                .clamp(0.0, 1.0)
                .min(1.0 - gone.unwrap_or(0.0).max(0.0) / FADE_OUT_S),
            ..Scene::default()
        };
        if let Some((path, start)) = &self.drag {
            let t = now - start;
            let next = path.iter().position(|(at, _)| *at > t);
            self.tip = match next {
                Some(0) => path[0].1,
                Some(i) => {
                    let ((t0, a), (t1, b)) = (path[i - 1], path[i]);
                    let k = (t - t0) / (t1 - t0);
                    [0, 1].map(|i| a[i] + (b[i] - a[i]) * k)
                }
                None => path[path.len() - 1].1,
            };
            if next.is_none() {
                self.ripple = Some((self.tip, now));
                self.drag = None;
            }
        } else if let Some(f) = &self.flight {
            (self.tip, s.lean, s.size) = f.pose(now);
            s.trail = f.trail(now, (MIDDLE - TIP) * scale);
            if f.over(now) {
                (self.tip, s.lean, s.size) = (f.to, 0.0, 1.0);
                s.trail.clear();
                self.ripple = Some((f.to, now));
                self.flight = None;
            }
        } else if !self.parked && self.rested.is_none() {
            let home = [0, 1].map(|i| pointer[i] + REST[i] * scale);
            if self.still {
                self.tip = home;
            } else {
                let (k, damp) = (120.0, 2.0 * 120f64.sqrt() * 0.72);
                for (i, home) in home.into_iter().enumerate() {
                    self.speed[i] += (k * (home - self.tip[i]) - damp * self.speed[i]) * dt;
                    self.tip[i] += self.speed[i] * dt;
                }
            }
        }
        if let Some((at, t)) = self.ripple {
            let k = (now - t) / RIPPLE_S;
            if k < 1.0 {
                s.ripple = Some((at, k));
            } else {
                self.ripple = None;
            }
        }
        let thinks = self.busy && self.flight.is_none() && self.drag.is_none();
        if thinks && !self.still && now - self.acted > if self.parked { THINKS_AFTER_S } else { 0.0 } {
            s.shimmer = Some((now - self.acted).rem_euclid(SHIMMER_S) / SHIMMER_S);
        }
        if let Some(t) = self.rested.filter(|_| self.done) {
            s.check = ((now - t) / 0.18).clamp(0.0, 1.0);
        }
        s.tip = self.tip;
        Some(s)
    }
}

/// A picture with premultiplied alpha, blue first, as a layered window takes it.
pub struct Canvas {
    /// The screen position of its top left pixel.
    pub origin: [i32; 2],
    pub size: [i32; 2],
    pub pixels: Vec<u32>,
}

impl Canvas {
    /// `color` over what is there; `alpha` from 0 to 1.
    fn over(&mut self, x: i32, y: i32, color: Rgb, alpha: f64) {
        if alpha <= 0.002 {
            return;
        }
        let px = &mut self.pixels[(y * self.size[0] + x) as usize];
        let old = px.to_le_bytes();
        let part = |new: f64, old: u8| (new * alpha * 255.0 + old as f64 * (1.0 - alpha) + 0.5) as u8;
        *px = u32::from_le_bytes([
            part(color[2], old[0]),
            part(color[1], old[1]),
            part(color[0], old[2]),
            part(1.0, old[3]),
        ]);
    }

    /// The trail, as one band that gets thinner and fainter: where two pieces
    /// meet, the stronger one counts, so the joints do not show.
    fn ribbon(&mut self, dots: &[Dot], color: Rgb, scale: f64) {
        if dots.len() < 2 {
            return;
        }
        let [w, h] = self.size.map(|v| v as usize);
        let mut alpha = vec![0f32; w * h];
        for two in dots.windows(2) {
            let (a, b) = (&two[0], &two[1]);
            let from = [0, 1].map(|i| a.at[i] - self.origin[i] as f64);
            let way = [0, 1].map(|i| b.at[i] - a.at[i]);
            let long = (way[0] * way[0] + way[1] * way[1]).max(1e-6);
            let reach = a.size.max(b.size) * scale / 2.0 + 1.0;
            let span = |i: usize, most: usize| {
                let (p, q) = (from[i], from[i] + way[i]);
                let low = (p.min(q) - reach).floor().clamp(0.0, most as f64) as usize;
                low..(p.max(q) + reach).ceil().clamp(0.0, most as f64) as usize
            };
            for y in span(1, h) {
                for x in span(0, w) {
                    let p = [x as f64 + 0.5 - from[0], y as f64 + 0.5 - from[1]];
                    let k = ((p[0] * way[0] + p[1] * way[1]) / long).clamp(0.0, 1.0);
                    let off = (p[0] - way[0] * k).hypot(p[1] - way[1] * k);
                    let r = (a.size + (b.size - a.size) * k) * scale / 2.0;
                    let strong = (a.alpha + (b.alpha - a.alpha) * k) * (r + 0.5 - off).clamp(0.0, 1.0);
                    let here = &mut alpha[y * w + x];
                    *here = here.max(strong as f32);
                }
            }
        }
        for (i, a) in alpha.into_iter().enumerate().filter(|(_, a)| *a > 0.0) {
            self.over((i % w) as i32, (i / w) as i32, color, a as f64);
        }
    }

    /// Run `f` on the middle of every pixel within `reach` of `at`.
    fn around(&mut self, at: Point, reach: f64, f: impl Fn(Point) -> Option<(Rgb, f64)>) {
        let local = [0, 1].map(|i| at[i] - self.origin[i] as f64);
        let size = self.size;
        let from = |i: usize| ((local[i] - reach).floor() as i32).clamp(0, size[i]);
        let to = |i: usize| ((local[i] + reach).ceil() as i32).clamp(0, size[i]);
        for y in from(1)..to(1) {
            for x in from(0)..to(0) {
                let p = [
                    (x + self.origin[0]) as f64 + 0.5 - at[0],
                    (y + self.origin[1]) as f64 + 0.5 - at[1],
                ];
                if let Some((color, alpha)) = f(p) {
                    self.over(x, y, color, alpha);
                }
            }
        }
    }
}

/// How far a point of the Drop's box is outside its edge (inside is negative):
/// a circle, and the two lines from the tip that touch it.
fn edge(p: Point) -> f64 {
    let (x, y) = (p[0] - MIDDLE, p[1] - MIDDLE);
    let root = std::f64::consts::FRAC_1_SQRT_2;
    let (along, side) = (-(x + y) * root, ((x - y) * root).abs());
    let h = (MIDDLE - TIP) / root;
    let b = RADIUS / h;
    let a = (1.0 - b * b).sqrt();
    let k = -b * side + a * along;
    if k < 0.0 {
        side.hypot(along) - RADIUS
    } else if k > a * h {
        side.hypot(along - h)
    } else {
        side * a + along * b - RADIUS
    }
}

fn mix(a: Rgb, b: Rgb, k: f64) -> Rgb {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * k)
}

/// How far a point is from the check mark's two strokes.
fn check_edge(p: Point) -> f64 {
    let line = |a: Point, b: Point| {
        let (ab, ap) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
        let k = ((ap[0] * ab[0] + ap[1] * ab[1]) / (ab[0] * ab[0] + ab[1] * ab[1])).clamp(0.0, 1.0);
        (ap[0] - ab[0] * k).hypot(ap[1] - ab[1] * k)
    };
    line([12.7, 16.3], [15.1, 18.7]).min(line([15.1, 18.7], [19.4, 13.5]))
}

/// Draw a scene at `scale` (1 is 100 %).
pub fn paint(s: &Scene, with: &Paint, scale: f64) -> Canvas {
    let middle = [0, 1].map(|i| s.tip[i] + (MIDDLE - TIP) * scale);
    let reach = (MIDDLE - TIP + 8.0 + GLOW) * scale * s.size;
    let mut low = middle.map(|v| v - reach);
    let mut high = middle.map(|v| v + reach);
    let mut hold = |at: Point, r: f64| {
        for i in 0..2 {
            low[i] = low[i].min(at[i] - r);
            high[i] = high[i].max(at[i] + r);
        }
    };
    for d in &s.trail {
        hold(d.at, d.size * scale);
    }
    if let Some((at, _)) = s.ripple {
        hold(at, 24.0 * scale);
    }
    let origin = low.map(|v| v.floor() as i32);
    let size = [0, 1].map(|i| high[i].ceil() as i32 - origin[i]);
    let mut c = Canvas {
        origin,
        size,
        pixels: vec![0; (size[0] * size[1]) as usize],
    };
    c.ribbon(&s.trail, with.main, scale);
    if let Some((at, k)) = s.ripple {
        let r = 13.0 * (0.4 + 1.2 * k) * scale;
        c.around(at, r + 2.0 * scale + 1.0, |p| {
            let off = (p[0].hypot(p[1]) - r).abs();
            Some((with.main, 0.7 * (1.0 - k) * (scale + 0.5 - off).clamp(0.0, 1.0)))
        });
    }
    let (sin, cos) = (-s.lean).to_radians().sin_cos();
    let unit = scale * s.size;
    // One pixel of the screen, in the Drop's units, is what its edges blend over.
    let cover = |d: f64| (0.5 - d * unit).clamp(0.0, 1.0);
    c.around(middle, reach, |p| {
        let q = [p[0] / unit, p[1] / unit];
        let l = [q[0] * cos - q[1] * sin + MIDDLE, q[0] * sin + q[1] * cos + MIDDLE];
        let d = edge(l);
        // The glow under it, 6 units lower.
        let glow = 0.55 / (1.0 + (edge([l[0], l[1] - 6.0]) * 0.34).exp());
        let inside = cover(d);
        if inside <= 0.0 && glow < 0.004 && d > 2.0 {
            return None;
        }
        let k = ((l[0] + l[1] - 2.0 * TIP) / 44.0).clamp(0.0, 1.0);
        let mut body = if k < 0.5 {
            mix(with.light, with.main, k * 2.0)
        } else {
            mix(with.main, with.deep, k * 2.0 - 1.0)
        };
        if let Some(phase) = s.shimmer {
            let u = (l[0] - 14.0) * 0.906 + (l[1] - 14.0) * 0.423 - (-24.0 + 48.0 * phase);
            // On an arrow that is nearly white, light could not be seen.
            let shine = if with.rim == WHITE {
                WHITE
            } else {
                mix(with.main, INK, 0.45)
            };
            body = mix(body, shine, 0.75 * (1.0 - u.abs() / 6.0).max(0.0));
        }
        let root = std::f64::consts::FRAC_1_SQRT_2;
        let (ex, ey) = (l[0] - 12.5, l[1] - 12.5);
        let light = (((ex - ey) * root / 4.5).hypot((ex + ey) * root / 3.0) - 1.0) * 3.0;
        body = mix(body, WHITE, 0.35 * cover(light));
        body = mix(body, with.mark, s.check * cover(check_edge(l) - 1.05));
        let rim = 0.95 * cover(d.abs() - 0.8);
        // Rim over body over glow, as one colour.
        let under = inside + glow * (1.0 - inside);
        let alpha = rim + under * (1.0 - rim);
        let flat = if under > 0.0 {
            mix(with.main, body, inside / under)
        } else {
            body
        };
        Some((mix(flat, with.rim, if alpha > 0.0 { rim / alpha } else { 0.0 }), alpha))
    });
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::lines::Button;

    const MOUSE: Point = [100.0, 100.0];
    const ORANGE: [u8; 3] = [0xFF, 0x72, 0x46];

    #[test]
    fn the_check_mark_can_be_seen_on_every_colour() {
        let light = |c: Rgb| 0.2126 * c[0].powf(2.2) + 0.7152 * c[1].powf(2.2) + 0.0722 * c[2].powf(2.2);
        for color in 0..4096u32 {
            let rgb = [color >> 8, color >> 4 & 15, color & 15].map(|c| (c * 17) as u8);
            let p = Paint::new(rgb);
            let (a, b) = (light(p.main) + 0.05, light(p.mark) + 0.05);
            assert!(a.max(b) / a.min(b) > 2.1, "{rgb:?}");
        }
        assert_eq!(Paint::new(ORANGE).mark, WHITE);
        assert_eq!((Paint::new([255; 3]).mark, Paint::new([0; 3]).mark), (INK, WHITE));
        assert!(Paint::new([255; 3]).rim != WHITE && Paint::new([0; 3]).rim == WHITE);
    }

    #[test]
    fn it_waits_at_the_pointer_goes_first_and_the_action_follows() {
        let mut s = Stage::default();
        assert!(s.at(MOUSE, 1.0, 0.0).is_none(), "nothing before a request");
        s.busy(MOUSE, 1.0, 1.0);
        assert_eq!(s.at(MOUSE, 1.0, 1.0).unwrap().tip, [124.0, 120.0]);
        let wait = s.go([900.0, 500.0], MOUSE, 1.0, 2.0);
        assert!((0.3..0.7).contains(&wait), "{wait}");
        let half = s.at(MOUSE, 1.0, 2.0 + wait / 2.0).unwrap();
        assert!(!half.trail.is_empty() && half.lean != 0.0 && half.size > 1.0);
        let there = s.at(MOUSE, 1.0, 2.0 + wait).unwrap();
        assert_eq!((there.tip, there.lean, there.size), ([900.0, 500.0], 0.0, 1.0));
        assert!(there.ripple.is_some() && there.trail.is_empty());
        // The pointer moves on; the arrow stays where the agent works.
        assert_eq!(s.at([5.0, 5.0], 1.0, 9.0).unwrap().tip, [900.0, 500.0]);
        assert!(s.at(MOUSE, 1.0, 9.0).unwrap().shimmer.is_some(), "it thinks");
        s.rest(true, 10.0);
        assert!(s.at(MOUSE, 1.0, 10.5).unwrap().check == 1.0);
        assert!(s.at(MOUSE, 1.0, 11.5).is_none() && !s.shown());
    }

    #[test]
    fn it_follows_the_pointer_until_it_acts_and_leaves_at_once_when_it_did_not() {
        let mut s = Stage::default();
        s.busy(MOUSE, 1.0, 0.0);
        for i in 1..200 {
            s.at([700.0, 300.0], 1.0, i as f64 / 60.0);
        }
        let tip = s.at([700.0, 300.0], 1.0, 3.4).unwrap().tip;
        assert!(distance(tip, [724.0, 320.0]) < 1.0, "{tip:?}");
        s.rest(true, 4.0);
        let leaving = s.at(MOUSE, 1.0, 4.1).unwrap();
        assert!(leaving.alpha < 1.0 && leaving.check == 0.0);
        assert!(s.at(MOUSE, 1.0, 4.4).is_none());
    }

    #[test]
    fn a_stopped_request_gets_no_check_mark() {
        let mut s = Stage::default();
        s.busy(MOUSE, 1.0, 0.0);
        s.go([400.0, 400.0], MOUSE, 1.0, 0.0);
        s.rest(false, 2.0);
        let leaving = s.at(MOUSE, 1.0, 2.1).unwrap();
        assert!(leaving.check == 0.0 && leaving.alpha < 1.0);
        assert!(s.at(MOUSE, 1.0, 2.4).is_none());
    }

    #[test]
    fn the_same_place_again_needs_no_flight_and_still_mode_has_none() {
        let mut s = Stage::default();
        s.go([400.0, 400.0], MOUSE, 1.0, 0.0);
        s.at(MOUSE, 1.0, 2.0);
        assert_eq!(s.go([401.0, 400.0], MOUSE, 1.0, 3.0), 0.0);
        assert!(s.at(MOUSE, 1.0, 3.0).unwrap().ripple.is_some());
        let mut s = Stage {
            still: true,
            ..Stage::default()
        };
        assert!(s.go([400.0, 400.0], MOUSE, 1.0, 0.0) < 0.2);
        assert_eq!(s.at(MOUSE, 1.0, 0.0).unwrap().tip, [400.0, 400.0]);
    }

    #[test]
    fn it_goes_along_with_a_drag() {
        let events = [
            PlannedEvent::MouseMove { x: 10.0, y: 10.0 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::Sleep { ms: 100 },
            PlannedEvent::MouseMove { x: 110.0, y: 10.0 },
            PlannedEvent::MouseUp { button: Button::Left },
        ];
        let path = drag_path(&events);
        assert_eq!(path, [(0.0, [10.0, 10.0]), (0.1, [110.0, 10.0])]);
        assert!(drag_path(&events[..2]).is_empty(), "a press alone is no drag");
        let mut s = Stage::default();
        s.go([10.0, 10.0], [10.0, 10.0], 1.0, 0.0);
        s.at(MOUSE, 1.0, 1.0);
        s.drag(path, 1.0);
        let on = s.at(MOUSE, 1.0, 1.05).unwrap().tip;
        assert!((on[0] - 60.0).abs() < 0.01, "{on:?}");
        assert_eq!(s.at(MOUSE, 1.0, 1.2).unwrap().tip, [110.0, 10.0]);
    }

    #[test]
    fn the_tip_is_where_it_points_and_the_rest_is_see_through() {
        for scale in [1.0, 1.25, 2.0] {
            let scene = Scene {
                tip: [500.0, 300.0],
                size: 1.0,
                alpha: 1.0,
                ..Scene::default()
            };
            let c = paint(&scene, &Paint::new(ORANGE), scale);
            let alpha = |x: f64, y: f64| {
                let (x, y) = (x as i32 - c.origin[0], y as i32 - c.origin[1]);
                c.pixels[(y * c.size[0] + x) as usize] >> 24
            };
            assert!(alpha(500.0, 300.0) > 60, "the tip");
            assert!(alpha(500.0 - 4.0 * scale, 300.0 - 4.0 * scale) < 12, "before the tip");
            assert!(alpha(500.0 + 13.0 * scale, 300.0 + 13.0 * scale) > 250, "its middle");
            assert_eq!(c.pixels[0], 0, "a corner");
            assert!(
                c.pixels.iter().all(|p| {
                    let [b, g, r, a] = p.to_le_bytes();
                    b <= a && g <= a && r <= a
                }),
                "premultiplied"
            );
        }
    }

    /// `cargo test -p freefall-windows arrow_picture -- --ignored` writes
    /// target/arrow.ppm: every state in several colours, on dark and on light.
    #[test]
    #[ignore]
    fn arrow_picture() {
        let colors = [
            ORANGE,
            [0xF4, 0xF4, 0xF6],
            [0x2B, 0x2E, 0x36],
            [0x4C, 0x8D, 0xFF],
            [0xFF, 0xD2, 0x3F],
            [0xE8, 0x4A, 0x8A],
        ];
        let (w, row, scale) = (1500usize, 150usize, 2.0);
        let h = row * colors.len() * 2;
        let mut out: Vec<[u8; 3]> = (0..w * h)
            .map(|i| if i / w < h / 2 { [22, 23, 28] } else { [250, 250, 251] })
            .collect();
        let base = Scene {
            size: 1.0,
            alpha: 1.0,
            ..Scene::default()
        };
        let flight = Flight::new([980.0, 110.0], [1400.0, 50.0], scale, 0.0);
        for (n, color) in colors.iter().chain(&colors).enumerate() {
            let at = |x: f64| [x, 40.0];
            let t = flight.seconds * 0.55;
            let (tip, lean, size) = flight.pose(t);
            let scenes = [
                Scene {
                    tip: at(60.0),
                    ..base.clone()
                },
                Scene {
                    tip: at(220.0),
                    shimmer: Some(0.45),
                    ..base.clone()
                },
                Scene {
                    tip: at(380.0),
                    shimmer: Some(0.6),
                    ..base.clone()
                },
                Scene {
                    tip: at(540.0),
                    ripple: Some((at(540.0), 0.35)),
                    ..base.clone()
                },
                Scene {
                    tip: at(700.0),
                    check: 1.0,
                    ..base.clone()
                },
                Scene {
                    tip,
                    lean,
                    size,
                    trail: flight.trail(t, (MIDDLE - TIP) * scale),
                    ..base.clone()
                },
            ];
            for s in scenes {
                let c = paint(&s, &Paint::new(*color), scale);
                for (i, px) in c.pixels.iter().enumerate() {
                    let x = c.origin[0] + i as i32 % c.size[0];
                    let y = c.origin[1] + i as i32 / c.size[0];
                    if x < 0 || y < 0 || x >= w as i32 || y >= row as i32 {
                        continue;
                    }
                    let [b, g, r, a] = px.to_le_bytes();
                    let to = &mut out[(n * row + y as usize) * w + x as usize];
                    for (to, new) in to.iter_mut().zip([r, g, b]) {
                        *to = new + (*to as u32 * (255 - a as u32) / 255) as u8;
                    }
                }
            }
        }
        let mut file = format!("P6 {w} {h} 255\n").into_bytes();
        file.extend(out.iter().flatten());
        std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/../target/arrow.ppm"), file).unwrap();
    }
}
