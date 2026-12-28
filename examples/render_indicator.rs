//! Writes the indicator animation as raw premultiplied RGBA frames at 60 per second.
//! docs/indicator.webp is made with it:
//! `cargo run --release --example render_indicator -- 2 | python3 docs/make_indicator.py`
use std::io::Write;

use dictate_anything::overlay::render::{Animator, Status};

fn main() {
    let scale = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(2.0);
    let script = [
        (Status::Listening, 3.2),
        (Status::HandsFree, 2.6),
        (Status::Working, 1.3),
        (Status::Done, 1.4),
    ];
    let mut out = std::io::stdout().lock();
    let mut animator = Animator::new(std::env::args().any(|a| a == "--reduced-motion"));
    let mut t = 0.0f32;
    for (status, seconds) in script {
        animator.set_status(status);
        for _ in 0..(seconds * 60.0) as usize {
            t += 1.0 / 60.0;
            // Syllables: quick bursts inside slower phrases.
            let voice = (t * 11.0).sin().max(0.0) * (0.55 + 0.45 * (t * 2.3).sin()) + 0.06;
            animator.advance(1.0 / 60.0, voice);
            let frame = animator.render(scale);
            if out.write_all(&frame.rgba).is_err() {
                return;
            }
        }
    }
}
