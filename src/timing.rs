//! What uwc's own work costs (`uwc msg timing`): for tests/speed.py, and to look at on a real machine.

use std::time::Instant;

use serde::Serialize;

#[derive(Default)]
pub struct Timing {
    /// Putting together what a monitor shows, before any of it is drawn.
    pub scene: Took,
    /// Having that drawn. (With a GPU: only telling it what to do.)
    pub draw: Took,
    /// What every turn of the event loop ends with: scales, lists for other programs, IPC.
    pub turn: Took,
}

/// How often something was done since `take`, and how long it took.
#[derive(Default, Serialize)]
pub struct Took {
    count: u32,
    mean_us: f64,
    max_us: f64,
    #[serde(skip)]
    total_us: f64,
}

impl Took {
    pub fn since(&mut self, start: Instant) {
        let us = start.elapsed().as_secs_f64() * 1e6;
        self.count += 1;
        self.total_us += us;
        self.max_us = self.max_us.max(us);
    }

    /// What was measured until now; it starts over.
    pub fn take(&mut self) -> Took {
        let mut took = std::mem::take(self);
        let rounded = |us: f64| (us * 10.0).round() / 10.0;
        took.mean_us = rounded(took.total_us / f64::from(took.count.max(1)));
        took.max_us = rounded(took.max_us);
        took
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_and_starts_over() {
        let mut t = Took::default();
        t.since(Instant::now());
        t.since(Instant::now() - std::time::Duration::from_millis(3));
        let took = t.take();
        assert_eq!(took.count, 2);
        assert!(took.max_us >= 3000.0 && took.mean_us >= 1500.0 && took.mean_us <= took.max_us);
        assert_eq!(t.take().count, 0);
    }
}
