//! Deadline based frame limiter: sleep on a high resolution waitable timer for
//! most of the interval, then spin on QueryPerformanceCounter for the rest. The
//! spin is only as long as the timer on this machine has recently been late.

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimerEx, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE, TIMER_ALL_ACCESS,
};

/// Bounds of the spin before a deadline, and the safety margin added to the
/// observed lateness of the timer.
const SPIN_MIN_MICROS: i64 = 200;
const SPIN_MAX_MICROS: i64 = 2000;
const MARGIN_MICROS: i64 = 100;

pub struct Limiter {
    freq: i64,
    timer: HANDLE,
    deadline: i64,
    fps_milli: u32,
    /// Current spin length in counter ticks.
    spin: i64,
}

// The timer handle is only used while the limiter is exclusively borrowed.
unsafe impl Send for Limiter {}

pub fn now() -> i64 {
    let mut t = 0;
    unsafe { QueryPerformanceCounter(&mut t) };
    t
}

impl Limiter {
    pub fn new() -> Limiter {
        let mut freq = 0;
        unsafe { QueryPerformanceFrequency(&mut freq) };
        let timer = unsafe {
            CreateWaitableTimerExW(
                std::ptr::null(),
                std::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        let freq = freq.max(1);
        let spin = freq / 1000;
        Limiter { freq, timer, deadline: 0, fps_milli: 0, spin }
    }

    pub fn frequency(&self) -> i64 {
        self.freq
    }

    /// Grows the spin at once after a late wake-up, shrinks it slowly.
    fn adapt(&mut self, lateness: i64) {
        let micros = |us: i64| self.freq * us / 1_000_000;
        let wanted = (lateness + micros(MARGIN_MICROS))
            .clamp(micros(SPIN_MIN_MICROS), micros(SPIN_MAX_MICROS));
        if wanted > self.spin {
            self.spin = wanted;
        } else {
            self.spin -= (self.spin - wanted) / 64;
        }
    }

    /// Blocks until the next frame is due. `fps_milli` is the target in 1/1000 FPS.
    pub fn wait(&mut self, fps_milli: u32) {
        if fps_milli == 0 {
            self.fps_milli = 0;
            return;
        }
        let period = (self.freq as i128 * 1000 / fps_milli as i128) as i64;
        let mut t = now();
        if fps_milli != self.fps_milli {
            self.fps_milli = fps_milli;
            self.deadline = t;
        }
        if t >= self.deadline {
            // Late (or first frame): restart the schedule from here instead of
            // letting the following frames rush to catch up.
            self.deadline = t + period;
            return;
        }

        let sleep = self.deadline - t - self.spin;
        if sleep > 0 && !self.timer.is_null() {
            // Negative due time = relative, in 100 ns units.
            let due = -(sleep as i128 * 10_000_000 / self.freq as i128) as i64;
            let wake = t + sleep;
            let slept = unsafe {
                SetWaitableTimerEx(self.timer, &due, 0, None, std::ptr::null(), std::ptr::null(), 0)
                    != 0
                    && WaitForSingleObject(self.timer, INFINITE) == 0
            };
            if slept {
                self.adapt((now() - wake).max(0));
            }
        }
        loop {
            t = now();
            if t >= self.deadline {
                break;
            }
            std::hint::spin_loop();
        }
        // Advance from the ideal time, not from `t`, so rounding never drifts.
        self.deadline += period;
    }
}
