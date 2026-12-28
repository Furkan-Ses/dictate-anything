//! Draws the recording indicator, pixel by pixel. No image, font or icon file is involved.
//!
//! The idea: a ribbon of many hair-thin lines grows out of a text caret and carries your voice from
//! the middle outwards. All lines share one wave and differ only a little from their neighbors, so
//! the ribbon folds and opens like silk. When you stop, it pulls taut into a single line, a gleam
//! runs along it in writing direction, and it draws back into the caret.

/// What the indicator tells the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Hidden,
    /// Recording while the key is held.
    Listening,
    /// Recording hands-free: both ends of the ribbon are pinned by a bead.
    HandsFree,
    /// The recording ended, the last words are on their way.
    Working,
    Done,
    Failed,
}

/// Window size in logical pixels. The rest around the ribbon is room for its movement and shade.
pub const WIDTH: f32 = 232.0;
pub const HEIGHT: f32 = 84.0;

const CARET: (f32, f32) = (3.0, 24.0);
const CENTER_Y: f32 = 38.0;
/// From the middle to where the ribbon ends.
const REACH: f32 = 76.0;
const HISTORY: usize = 32;
const HISTORY_STEP: f32 = 1.0 / 80.0;

type Rgb = [f32; 3];
const INK: Rgb = [0.062, 0.055, 0.060];
const IVORY: Rgb = [1.0, 0.957, 0.902];
const EMBER: Rgb = [1.0, 0.365, 0.235];
const AMBER: Rgb = [1.0, 0.722, 0.32];
const ROSE: Rgb = [0.965, 0.32, 0.482];
const ICE: Rgb = [0.380, 0.690, 1.0];
const RED: Rgb = [1.0, 0.267, 0.251];

const LINES: usize = 22;
/// Darkness of the shade behind the ribbon.
const SHADE: f32 = 0.11;
/// Half the width of a line, in logical pixels.
const HAIR: f32 = 0.36;
/// How far the ribbon swings to either side at full voice.
const SWING: f32 = 24.0;

#[derive(Debug, Clone, Copy, Default)]
struct Spring {
    value: f32,
    velocity: f32,
}

impl Spring {
    /// `omega` is the speed, `zeta` the damping (1 settles without overshoot).
    fn step(&mut self, target: f32, omega: f32, zeta: f32, dt: f32) {
        self.velocity +=
            (omega * omega * (target - self.value) - 2.0 * zeta * omega * self.velocity) * dt;
        self.value += self.velocity * dt;
    }
}

/// Turns status changes and voice levels into motion. Independent of any window system, so a
/// status can change at any moment, even in the middle of another animation.
#[derive(Debug, Default)]
pub struct Animator {
    status: Status,
    since: f32,
    time: f32,
    reduced_motion: bool,
    opacity: Spring,
    caret: Spring,
    open: Spring,
    taut: Spring,
    pins: Spring,
    cold: Spring,
    failure: Spring,
    level: f32,
    history: [f32; HISTORY],
    history_clock: f32,
}

impl Animator {
    pub fn new(reduced_motion: bool) -> Self {
        Self {
            reduced_motion,
            ..Self::default()
        }
    }

    pub fn set_status(&mut self, status: Status) {
        if status == self.status {
            return;
        }
        let recording = |s| matches!(s, Status::Listening | Status::HandsFree);
        if recording(status) && !recording(self.status) {
            self.history = [0.0; HISTORY];
            self.level = 0.0;
        }
        self.status = status;
        self.since = 0.0;
    }

    /// True once nothing is left on screen and no more frames are needed.
    pub fn is_idle(&self) -> bool {
        self.target_opacity() == 0.0 && self.opacity.value < 0.004
    }

    fn target_opacity(&self) -> f32 {
        match self.status {
            Status::Hidden => 0.0,
            Status::Done if self.since > 0.52 => 0.0,
            Status::Failed if self.since > 1.7 => 0.0,
            _ => 1.0,
        }
    }

    /// Advances the animation. `level` is the microphone loudness from 0 to 1.
    pub fn advance(&mut self, dt: f32, level: f32) {
        if !dt.is_finite() {
            return;
        }
        let level = if level.is_finite() {
            level.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut left = dt.clamp(0.0, 0.1);
        // Small fixed steps keep the springs stable when a frame arrives late.
        while left > 0.0 {
            let step = left.min(1.0 / 240.0);
            self.substep(step, level);
            left -= step;
        }
    }

    fn substep(&mut self, dt: f32, level: f32) {
        self.time += dt;
        self.since += dt;
        let recording = matches!(self.status, Status::Listening | Status::HandsFree);

        let heard = if recording { level } else { 0.0 };
        let follow = if heard > self.level { 26.0 } else { 7.0 };
        self.level += (heard - self.level) * (1.0 - (-follow * dt).exp());
        self.history_clock += dt;
        while self.history_clock >= HISTORY_STEP {
            self.history_clock -= HISTORY_STEP;
            self.history.rotate_right(1);
            self.history[0] = self.level;
        }

        let leaving = self.target_opacity() == 0.0;
        self.opacity.step(
            self.target_opacity(),
            if leaving { 26.0 } else { 48.0 },
            1.0,
            dt,
        );
        self.opacity.value = self.opacity.value.clamp(0.0, 1.0);
        self.caret
            .step(if leaving { 0.0 } else { 1.0 }, 34.0, 1.0, dt);

        let wants_open = match self.status {
            Status::Done | Status::Hidden => 0.0,
            // The caret is seen for a moment before it opens.
            _ if self.open.value < 0.05 && self.caret.value < 0.72 => 0.0,
            _ => 1.0,
        };
        if self.reduced_motion {
            // No growing and shrinking, but a finished text still ends as a caret.
            self.open.value = if self.status == Status::Done {
                0.0
            } else {
                1.0
            };
        } else if wants_open == 1.0 {
            self.open.step(1.0, 21.0, 0.74, dt);
        } else {
            self.open.step(0.0, 27.0, 1.0, dt);
        }

        let on = |yes: bool| if yes { 1.0 } else { 0.0 };
        self.taut.step(on(!recording), 24.0, 1.0, dt);
        self.pins
            .step(on(self.status == Status::HandsFree), 20.0, 0.62, dt);
        // Stays cold while the ribbon draws back, or they would look like recording again.
        let cold = matches!(self.status, Status::Working | Status::Done);
        self.cold.step(on(cold), 20.0, 1.0, dt);
        self.failure
            .step(on(self.status == Status::Failed), 13.0, 0.6, dt);
    }

    /// Loudness that left the middle a moment ago and has now reached distance `u` (0 to 1).
    fn level_at(&self, u: f32) -> f32 {
        // Averaged over a few moments, or a sudden syllable would show as a corner in the lines.
        let at = |back: f32| {
            // Rounded in the middle, where both halves meet, or a loud syllable shows as a corner.
            let away = u.hypot(0.12) - 0.12;
            let pos = (away * 0.34 / HISTORY_STEP + back).min((HISTORY - 2) as f32);
            let i = pos as usize;
            self.history[i] + (self.history[i + 1] - self.history[i]) * pos.fract()
        };
        (at(0.0) + 2.0 * at(1.5) + 2.0 * at(3.0) + at(4.5)) / 6.0
    }

    /// Height of the lines above the middle line at distance `u` (-1 to 1), in logical pixels.
    fn lines_at(&self, u: f32) -> [f32; LINES] {
        let pinned = (1.0 - u * u).max(0.0);
        let calm = if self.reduced_motion { 0.45 } else { 1.0 };
        // With reduced motion the ribbon answers the voice but does not flow.
        let t = if self.reduced_motion { 0.0 } else { self.time };
        let breath = 0.13 + 0.03 * (self.time * 1.7).sin();
        let voice = self.level_at(u).powf(0.8);
        let swing =
            SWING * pinned.powf(1.25) * (breath + voice).min(1.1) * (1.0 - self.taut.value) * calm;
        // Two waves running against each other, and a twist that opens and closes the ribbon.
        let main = u * 4.6 - t * 3.4;
        let cross = u * 7.4 + t * 2.3;
        let twist = 1.15 + 0.75 * (u * 2.6 + t * 1.1).sin();
        // A broken ribbon hangs down from its two pinned ends.
        let hang = self.failure.value.max(0.0) * smooth(1.0, 0.1, u.abs());
        std::array::from_fn(|k| {
            let s = across(k);
            let wave = 0.74 * (main + s * twist).sin() + 0.26 * (cross - s * 1.7).sin();
            -swing * wave * (0.80 + 0.20 * s) + hang * (7.5 + 2.2 * s)
        })
    }

    /// Draws the current moment as premultiplied RGBA, `WIDTH` by `HEIGHT` logical pixels.
    pub fn render(&self, scale: f32) -> Frame {
        let scale = if scale.is_finite() {
            scale.clamp(0.5, 16.0)
        } else {
            1.0
        };
        let (w, h) = frame_size(scale);
        let mut frame = Frame {
            width: w,
            height: h,
            rgba: vec![0; w * h * 4],
        };
        let opacity = self.opacity.value.clamp(0.0, 1.0);
        if opacity < 0.004 {
            return frame;
        }

        let open = self.open.value.max(0.0);
        let caret_h = CARET.1 * (0.35 + 0.65 * self.caret.value.clamp(0.0, 1.2));
        let shake = if self.reduced_motion || self.status != Status::Failed {
            0.0
        } else {
            4.5 * (self.since * 46.0).sin() * (-self.since * 9.0).exp()
        };
        let cx = WIDTH / 2.0 + shake;
        // The ribbon leaves the caret sideways while the caret dissolves into it.
        let inside = smooth(0.10, 0.45, open);
        let caret = 1.0 - smooth(0.10, 0.52, open);
        let edge = open * (REACH + 26.0);
        let caret_half = (CARET.0 / 2.0, caret_h / 2.0);
        let gap = self.failure.value.max(0.0) * 0.17;
        let bead = self.bead();
        let cold = self.cold.value.clamp(0.0, 1.0);
        let failed = self.failure.value.clamp(0.0, 1.0);
        let taut = self.taut.value.clamp(0.0, 1.0);
        let px = 1.0 / scale;

        let mut column = vec![Pixel::default(); h];
        for i in 0..w {
            column.fill(Pixel::default());
            let x = (i as f32 + 0.5) * px - cx;
            let u = x / REACH;
            let rows = |from: f32, to: f32| {
                let row = |y: f32| (((y + CENTER_Y) * scale).max(0.0) as usize).min(h);
                row(from)..row(to + px)
            };
            let y_of = |j: usize| (j as f32 + 0.5) * px - CENTER_Y;

            // Soft ends instead of cut ones, also at a break.
            let mut clip = inside * smooth(edge, edge - 16.0, x.abs()) * smooth(1.0, 0.86, u.abs());
            if gap > 0.002 {
                clip *= smooth(gap, gap + 0.10, u.abs());
            }
            if clip > 0.002 {
                let uc = u.clamp(-1.0, 1.0);
                let ys = self.lines_at(uc);
                let next = self.lines_at(uc + 0.01);
                let (top, bottom) = ys
                    .iter()
                    .fold((f32::MAX, f32::MIN), |(a, b), y| (a.min(*y), b.max(*y)));
                // One soft shade behind the whole ribbon lifts it off any background.
                for j in rows(top - 12.0, bottom + 12.0) {
                    let y = y_of(j);
                    let out = (top - y).max(y - bottom).max(0.0);
                    column[j].over(INK, SHADE * clip * (-(out / 5.0).powi(2)).exp());
                }
                let gleam = bead.map_or(0.0, |b| {
                    let behind = b - u;
                    if behind >= 0.0 {
                        (-behind * 3.4).exp()
                    } else {
                        (behind * 13.0).exp()
                    }
                });
                // The gleam is a swelling of the line, which shows on white as well as on black.
                let hair = HAIR + taut * (0.24 + 0.75 * gleam);
                // A line thinner than a pixel is drawn one pixel wide and fainter.
                let half = hair.max(px * 0.5);
                let thin = hair / half;
                for k in 0..LINES {
                    let s = across(k);
                    let slope = (next[k] - ys[k]) / (0.01 * REACH);
                    let flat = 1.0 / (1.0 + slope * slope).sqrt();
                    let warm = mix(
                        mix(ROSE, EMBER, smooth(-1.0, 0.1, s + 0.5 * uc)),
                        AMBER,
                        smooth(-0.1, 1.2, s + 0.5 * uc),
                    );
                    let color = mix(mix(warm, ICE, cold), RED, failed);
                    let color = mix(color, IVORY, 0.45 * gleam);
                    // The edges of the ribbon are a little clearer than its inside.
                    let light = 0.58 + 0.34 * s * s;
                    // Pulled taut the lines lie on each other and add up by themselves.
                    let alpha = clip * thin * light * (1.0 - 0.45 * taut * (1.0 - gleam));
                    let tall = (half + px) / flat;
                    for j in rows(ys[k] - tall, ys[k] + tall) {
                        let d = (y_of(j) - ys[k]).abs() * flat;
                        column[j].over(color, alpha * smooth(half + px * 0.5, half - px * 0.5, d));
                    }
                }
                if gleam > 0.01 {
                    for j in rows(-9.0, 9.0) {
                        let d = y_of(j);
                        column[j].over(ICE, 0.42 * gleam * clip * (-(d / 3.2).powi(2)).exp());
                    }
                }
            }

            if self.pins.value > 0.01 {
                let r = 1.9 * self.pins.value.max(0.0);
                let aside = x.abs() - REACH;
                if aside.abs() < 9.0 {
                    let shown = inside * smooth(edge, edge - 16.0, x.abs());
                    for j in rows(-9.0, 9.0) {
                        let d = aside.hypot(y_of(j));
                        column[j].over(INK, 0.30 * shown * (-(d / 3.6).powi(2)).exp());
                        column[j].over(AMBER, ((r - d) * scale + 0.5).clamp(0.0, 1.0) * shown);
                    }
                }
            }
            if caret > 0.0 && x.abs() < 10.0 {
                for j in rows(-caret_half.1 - 9.0, caret_half.1 + 9.0) {
                    let d = capsule_distance(x, y_of(j), caret_half, caret_half.0);
                    column[j].over(INK, caret * 0.55 * (-(d.max(0.0) / 2.6).powi(2)).exp());
                    column[j].over(IVORY, caret * (0.5 - d * scale).clamp(0.0, 1.0));
                }
            }
            for (j, p) in column.iter().enumerate() {
                p.write(&mut frame.rgba[(j * w + i) * 4..][..4], opacity);
            }
        }
        frame
    }

    /// Position of the running light while the last words are awaited, -1 to 1 and a bit beyond.
    fn bead(&self) -> Option<f32> {
        if self.status != Status::Working {
            return None;
        }
        if self.reduced_motion {
            return Some(0.0);
        }
        let t = (self.since / 0.95).fract();
        Some(-1.25 + 2.9 * t * t * (3.0 - 2.0 * t))
    }
}

pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// Premultiplied, row by row from the top left.
    pub rgba: Vec<u8>,
}

pub fn frame_size(scale: f32) -> (usize, usize) {
    let scale = if scale.is_finite() {
        scale.clamp(0.5, 16.0)
    } else {
        1.0
    };
    (
        (WIDTH * scale).round() as usize,
        (HEIGHT * scale).round() as usize,
    )
}

#[derive(Default, Clone, Copy)]
struct Pixel {
    rgb: Rgb,
    a: f32,
}

impl Pixel {
    fn over(&mut self, c: Rgb, a: f32) {
        for (dst, src) in self.rgb.iter_mut().zip(c) {
            *dst = *dst * (1.0 - a) + src * a;
        }
        self.a = self.a * (1.0 - a) + a;
    }

    fn write(&self, out: &mut [u8], opacity: f32) {
        let [r, g, b] = self.rgb;
        for (dst, v) in out.iter_mut().zip([r, g, b, self.a]) {
            *dst = (v * opacity * 255.0 + 0.5) as u8;
        }
    }
}

/// Where line `k` lies across the ribbon, -1 to 1.
fn across(k: usize) -> f32 {
    2.0 * k as f32 / (LINES - 1) as f32 - 1.0
}

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

/// 0 at `from`, 1 at `to`, eased in between; `from` may be the larger one.
fn smooth(from: f32, to: f32, x: f32) -> f32 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn capsule_distance(x: f32, y: f32, half: (f32, f32), radius: f32) -> f32 {
    let qx = x.abs() - half.0 + radius;
    let qy = y.abs() - half.1 + radius;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(a: &mut Animator, seconds: f32, level: f32) {
        for _ in 0..(seconds * 60.0) as usize {
            a.advance(1.0 / 60.0, level);
        }
    }

    fn lit_rows(f: &Frame) -> usize {
        (0..f.height)
            .filter(|j| {
                let i = (j * f.width + f.width / 2) * 4;
                f.rgba[i] > 90
            })
            .count()
    }

    #[test]
    fn hidden_draws_nothing_and_needs_no_frames() {
        let mut a = Animator::new(false);
        assert!(a.is_idle());
        assert!(a.render(1.0).rgba.iter().all(|b| *b == 0));
        a.set_status(Status::Listening);
        run(&mut a, 0.5, 0.5);
        assert!(!a.is_idle());
        a.set_status(Status::Done);
        run(&mut a, 1.5, 0.0);
        assert!(a.is_idle(), "the indicator must leave by itself");
    }

    #[test]
    fn a_finished_text_ends_as_a_caret_with_reduced_motion_too() {
        for reduced_motion in [false, true] {
            let mut a = Animator::new(reduced_motion);
            a.set_status(Status::Working);
            run(&mut a, 1.0, 0.0);
            a.set_status(Status::Done);
            run(&mut a, 0.45, 0.0);
            let f = a.render(1.0);
            let aside = (CENTER_Y as usize * f.width + f.width / 2 + 40) * 4;
            assert!(lit_rows(&f) > 15, "no caret");
            assert_eq!(f.rgba[aside + 3], 0, "the ribbon is left");
        }
    }

    #[test]
    fn a_louder_voice_opens_the_ribbon_further() {
        let widest = |level| {
            let mut a = Animator::new(false);
            a.set_status(Status::Listening);
            run(&mut a, 1.0, level);
            (0..30)
                .map(|_| {
                    a.advance(1.0 / 30.0, level);
                    lit_rows(&a.render(1.0))
                })
                .max()
                .unwrap()
        };
        assert!(widest(0.9) > widest(0.0) + 3);
    }

    #[test]
    fn colors_never_exceed_alpha_in_any_state() {
        let mut a = Animator::new(false);
        for status in [
            Status::Listening,
            Status::HandsFree,
            Status::Working,
            Status::Failed,
            Status::Done,
            Status::Listening,
            Status::Hidden,
        ] {
            a.set_status(status);
            for _ in 0..12 {
                a.advance(0.033, 1.0);
                let f = a.render(1.5);
                assert!(
                    f.rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|p| p[..3].iter().all(|c| *c <= p[3]))
                );
            }
        }
    }

    #[test]
    fn non_finite_scale_and_level_do_not_break_rendering() {
        let mut a = Animator::new(false);
        a.set_status(Status::Listening);
        a.advance(f32::NAN, f32::NAN);
        a.advance(0.05, f32::INFINITY);
        let f = a.render(f32::NAN);
        assert_eq!((f.width, f.height), frame_size(1.0));
        assert_eq!(f.rgba.len(), f.width * f.height * 4);
    }
}
