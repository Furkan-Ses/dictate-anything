//! Draws the recording indicator, pixel by pixel. No image, font or icon file is involved.
//!
//! The idea: a few threads of light grow out of a text caret and carry your voice from the middle
//! outwards. There is no box around them: a soft shadow follows every thread, so they read on any
//! background. When you stop, the threads pull taut, a bead of light runs along them in writing
//! direction, and they draw back into the caret.

/// What the indicator tells the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Hidden,
    /// Recording while the key is held.
    Listening,
    /// Recording hands-free: both ends of the threads are pinned by a bead.
    HandsFree,
    /// The recording ended, the last words are on their way.
    Working,
    Done,
    Failed,
}

/// Window size in logical pixels. The rest around the threads is room for their light and shadow.
pub const WIDTH: f32 = 232.0;
pub const HEIGHT: f32 = 84.0;

const CARET: (f32, f32) = (3.0, 24.0);
const CENTER_Y: f32 = 38.0;
/// From the middle to where the threads end.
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
/// Half the width of a thread.
const CORE: f32 = 0.78;

/// Spatial frequency, speed, phase, height, brightness and position between ember and amber.
struct Thread {
    freq: f32,
    speed: f32,
    phase: f32,
    height: f32,
    light: f32,
    warmth: f32,
}

const THREADS: [Thread; 5] = [
    Thread {
        freq: 5.2,
        speed: 4.1,
        phase: 0.0,
        height: 1.00,
        light: 1.00,
        warmth: 0.55,
    },
    Thread {
        freq: 6.9,
        speed: -3.3,
        phase: 1.9,
        height: 0.82,
        light: 0.62,
        warmth: 0.05,
    },
    Thread {
        freq: 4.1,
        speed: 2.6,
        phase: 4.2,
        height: 0.92,
        light: 0.52,
        warmth: 1.00,
    },
    Thread {
        freq: 8.8,
        speed: 5.0,
        phase: 2.7,
        height: 0.52,
        light: 0.40,
        warmth: 0.30,
    },
    Thread {
        freq: 3.3,
        speed: -1.9,
        phase: 5.4,
        height: 0.66,
        light: 0.34,
        warmth: 0.80,
    },
];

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
        // Stays cold while the threads draw back, or they would look like recording again.
        let cold = matches!(self.status, Status::Working | Status::Done);
        self.cold.step(on(cold), 20.0, 1.0, dt);
        self.failure
            .step(on(self.status == Status::Failed), 13.0, 0.6, dt);
    }

    /// Loudness that left the middle a moment ago and has now reached distance `u` (0 to 1).
    fn level_at(&self, u: f32) -> f32 {
        let pos = (u.abs() * 0.34 / HISTORY_STEP).min((HISTORY - 2) as f32);
        let i = pos as usize;
        self.history[i] + (self.history[i + 1] - self.history[i]) * pos.fract()
    }

    /// Height of a thread above the middle line, in logical pixels.
    fn thread_y(&self, thread: &Thread, u: f32) -> f32 {
        let pinned = (1.0 - u * u).max(0.0);
        let calm = if self.reduced_motion { 0.45 } else { 1.0 };
        let breath = 0.075 + 0.025 * (self.time * 1.7 + thread.phase).sin();
        let voice = self.level_at(u).powf(0.8);
        let swing = pinned.powf(0.95) * (breath + voice) * (1.0 - self.taut.value) * calm;
        // With reduced motion the threads answer the voice but do not flow.
        let t = if self.reduced_motion { 0.0 } else { self.time };
        let wave = (u * thread.freq + t * thread.speed + thread.phase).sin() * 0.72
            + (u * thread.freq * 2.3 - t * thread.speed * 1.6 + thread.phase * 1.7).sin() * 0.28;
        // A broken thread hangs down from its two pinned ends.
        let torn = self.failure.value.max(0.0);
        let hang = torn * 7.5 * smooth(1.0, 0.1, u.abs()) * (1.0 + 0.12 * (thread.phase).sin());
        -wave * swing * thread.height * 16.5 + hang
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
        // The threads leave the caret sideways while it dissolves into them.
        let inside = smooth(0.10, 0.45, open);
        let caret = 1.0 - smooth(0.10, 0.52, open);
        let edge = open * (REACH + 26.0);
        let caret_half = (CARET.0 / 2.0, caret_h / 2.0);
        let reach = REACH;
        let gap = self.failure.value.max(0.0) * 0.17;
        let bead = self.bead();
        let px = 1.0 / scale;
        // Pale blue vanishes on white where the warm colors do not: more shade, less glow.
        let cold = self.cold.value.clamp(0.0, 1.0);

        struct Column {
            y: [f32; THREADS.len()],
            slope: [f32; THREADS.len()],
            color: [Rgb; THREADS.len()],
            /// Distance sideways to where the threads end, 0 where they run through.
            past_end: f32,
            /// Threads that lie on each other at the ends would add up to a blob of light.
            spread: f32,
            bead: f32,
        }
        let columns: Vec<Column> = (0..w)
            .map(|i| {
                let x = (i as f32 + 0.5) * px - cx;
                let u = x / reach;
                let into_gap = if gap > 0.002 { gap - u.abs() } else { 0.0 };
                let mut col = Column {
                    y: [0.0; THREADS.len()],
                    slope: [1.0; THREADS.len()],
                    color: [IVORY; THREADS.len()],
                    past_end: (u.abs() - 1.0).max(into_gap).max(0.0) * reach,
                    spread: 0.30 + 0.70 * (1.0 - u * u).clamp(0.0, 1.0),
                    bead: bead.map_or(0.0, |b| {
                        let behind = b - u;
                        if behind >= 0.0 {
                            (-behind * 3.4).exp()
                        } else {
                            (behind * 26.0).exp()
                        }
                    }),
                };
                if inside > 0.0 {
                    let uc = u.clamp(-1.0, 1.0);
                    let uc = uc.abs().max(gap).copysign(uc);
                    for (k, thread) in THREADS.iter().enumerate() {
                        let y = self.thread_y(thread, uc);
                        let dy = (self.thread_y(thread, (uc + 0.01).min(1.0)) - y) / (0.01 * reach);
                        col.y[k] = y;
                        col.slope[k] = 1.0 / (1.0 + dy * dy).sqrt();
                        let warm = mix(
                            mix(ROSE, EMBER, smooth(-1.0, -0.1, uc + thread.warmth * 0.5)),
                            AMBER,
                            smooth(-0.3, 1.1, uc + thread.warmth * 0.8 - 0.4),
                        );
                        let c = mix(warm, ICE, cold);
                        col.color[k] = mix(c, RED, self.failure.value.clamp(0.0, 1.0));
                    }
                }
                col
            })
            .collect();

        for j in 0..h {
            let y = (j as f32 + 0.5) * px - CENTER_Y;
            for (i, col) in columns.iter().enumerate() {
                let x = (i as f32 + 0.5) * px - cx;
                let mut p = Pixel::default();

                let d = capsule_distance(x, y, caret_half, caret_half.0);
                p.over(INK, caret * 0.55 * (-(d.max(0.0) / 2.6).powi(2)).exp());

                let clip = inside * smooth(edge, edge - 16.0, x.abs());
                if clip > 0.0 && col.past_end < 20.0 {
                    let dist: [f32; THREADS.len()] = std::array::from_fn(|k| {
                        ((y - col.y[k]).abs() * col.slope[k]).hypot(col.past_end)
                    });
                    // When taut the threads lie on each other: only one may stay bright.
                    let share = |k: usize| match k {
                        0 => 1.0,
                        _ => col.spread * (1.0 - 0.75 * self.taut.value),
                    };
                    // On a dark page the light is enough. On a white one each thread needs a deep
                    // shade of its own color around it, and a faint shadow below.
                    for (k, thread) in THREADS.iter().enumerate() {
                        let deep = col.color[k].map(|c| (0.55 - 0.23 * cold) * c * c);
                        let weight = clip * share(k) * (0.35 + 0.65 * thread.light);
                        let below = ((y - 4.0 - col.y[k]) * col.slope[k]).hypot(col.past_end);
                        p.over(INK, 0.10 * weight * (-(below / 5.0).powi(2)).exp());
                        p.over(
                            deep,
                            (0.78 + 0.18 * cold) * weight * (-(dist[k] / 1.9).powi(2)).exp(),
                        );
                    }
                    for (k, thread) in THREADS.iter().enumerate() {
                        let dist = dist[k];
                        if dist > 15.0 {
                            continue;
                        }
                        let light = thread.light * clip;
                        let core = smooth(CORE + px * 0.5, CORE - px * 0.5, dist);
                        let near = (-dist * dist / 5.2).exp();
                        let far = (-dist / 4.6).exp() * smooth(15.0, 9.0, dist);
                        let share = share(k);
                        let dim = 1.0 - 0.50 * cold;
                        p.add(
                            col.color[k],
                            light * share * dim * ((0.42 - 0.12 * cold) * near + 0.105 * far),
                        );
                        let heart = mix(col.color[k], IVORY, if k == 0 { 0.72 } else { 0.25 });
                        p.over(heart, core * light * share * dim);
                        if k == 0 && col.bead > 0.004 {
                            let b = col.bead * clip;
                            p.add(ICE, b * (0.75 * near + 0.24 * far));
                            p.over(IVORY, (core * 1.2).min(1.0) * b);
                        }
                    }
                }
                if self.pins.value > 0.01 && clip > 0.0 {
                    let r = 2.5 * self.pins.value.max(0.0);
                    let to_pin = (x.abs() - reach).hypot(y);
                    p.add(AMBER, 0.42 * clip * (-(to_pin / 4.2).powi(2)).exp());
                    p.over(IVORY, ((r - to_pin) * scale + 0.5).clamp(0.0, 1.0) * clip);
                }
                p.over(IVORY, caret * (0.5 - d * scale).clamp(0.0, 1.0));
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

#[derive(Default)]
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

    /// Adds light without covering what is behind it.
    fn add(&mut self, c: Rgb, amount: f32) {
        for (dst, src) in self.rgb.iter_mut().zip(c) {
            *dst += src * amount;
        }
    }

    fn write(&self, out: &mut [u8], opacity: f32) {
        let rgb = self.rgb.map(|c| c.min(1.0));
        let a = rgb.iter().fold(self.a.min(1.0), |a, c| a.max(*c));
        for (dst, v) in out.iter_mut().zip([rgb[0], rgb[1], rgb[2], a]) {
            *dst = (v * opacity * 255.0 + 0.5) as u8;
        }
    }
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
            assert_eq!(f.rgba[aside + 3], 0, "threads are left");
        }
    }

    #[test]
    fn a_louder_voice_moves_the_threads_further() {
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
