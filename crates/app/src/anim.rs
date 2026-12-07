//! Time based tweens. A tween only says where a value is right now; the window
//! runs a timer while any of them is moving and none otherwise.

use std::time::Instant;

#[derive(Clone, Copy)]
pub struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    seconds: f32,
}

/// Ease in, ease out (cubic).
fn ease(t: f32) -> f32 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

impl Tween {
    pub fn at(value: f32) -> Tween {
        Tween { from: value, to: value, start: Instant::now(), seconds: 0.0 }
    }

    fn progress(&self) -> f32 {
        if self.seconds <= 0.0 {
            1.0
        } else {
            (self.start.elapsed().as_secs_f32() / self.seconds).min(1.0)
        }
    }

    pub fn value(&self) -> f32 {
        self.from + (self.to - self.from) * ease(self.progress())
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    /// Starts moving from wherever the value is now. Same target: no change.
    pub fn go(&mut self, to: f32, seconds: f32) {
        if to != self.to {
            *self = Tween { from: self.value(), to, start: Instant::now(), seconds };
        }
    }

    pub fn jump(&mut self, to: f32) {
        *self = Tween::at(to);
    }

    pub fn moving(&self) -> bool {
        self.progress() < 1.0
    }
}
