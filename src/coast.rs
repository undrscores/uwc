//! The view glides on after a pan that was let go while moving (`pan-momentum-ms`).

use std::time::Instant;

use crate::state::Uwc;

pub struct Coast {
    pub fling: Option<Fling>,
    /// The recent speed of a pan gesture (screen px/s) and when it was last sampled.
    pub vel: (f64, f64),
    pub sampled: Instant,
}

impl Default for Coast {
    fn default() -> Self {
        Coast { fling: None, vel: (0.0, 0.0), sampled: Instant::now() }
    }
}

/// A touchpad or touch pan that was let go while moving: the view keeps gliding, slowing down
/// (`pan-momentum-ms`). Screen px per second, on monitor `mon`.
#[derive(Debug, Clone, Copy)]
pub struct Fling {
    pub mon: usize,
    pub vx: f64,
    pub vy: f64,
}

impl Uwc {
    /// A pan gesture moved the view by `(dx, dy)` screen px: remember how fast.
    pub fn pan_sample(&mut self, dx: f64, dy: f64) {
        let now = Instant::now();
        let dt = now.duration_since(self.coast.sampled).as_secs_f64().clamp(0.001, 0.1);
        self.coast.sampled = now;
        let (ix, iy) = (dx / dt, dy / dt);
        self.coast.vel = (self.coast.vel.0 * 0.6 + ix * 0.4, self.coast.vel.1 * 0.6 + iy * 0.4);
    }

    /// A pan gesture ended: if the fingers were still moving, the view carries on.
    pub fn pan_release(&mut self) {
        let (vx, vy) = std::mem::take(&mut self.coast.vel);
        let fresh = self.coast.sampled.elapsed().as_secs_f64() < 0.08;
        if self.config.pan_momentum_ms > 0.0 && fresh && vx.hypot(vy) > 150.0 {
            if !self.anim_running() {
                self.begin_anim();
            }
            self.coast.fling = Some(Fling { mon: self.cur, vx, vy });
            self.damage();
        }
    }

    /// The view glides on after a fling, losing speed by the same fraction per time.
    pub fn step_fling(&mut self, dt: f64) -> bool {
        let Some(mut f) = self.coast.fling else { return false };
        let tau = (self.config.pan_momentum_ms / 1000.0 / 4.0).max(1e-3);
        let k = (-dt / tau).exp();
        f.vx *= k;
        f.vy *= k;
        if f.vx.hypot(f.vy) < 8.0 || f.mon >= self.monitors.len() {
            self.coast.fling = None;
            return false;
        }
        let tagset = self.tagset;
        // (Without zoom it goes on: see `with_viewport_on`.)
        if self.config.zoom {
            self.monitors[f.mon].overview = None;
        }
        self.monitors[f.mon].viewport_mut(tagset).pan_screen(f.vx * dt, f.vy * dt);
        self.coast.fling = Some(f);
        self.refresh_pointer();
        self.damage();
        true
    }
}
