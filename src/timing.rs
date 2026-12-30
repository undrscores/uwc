//! What uwc's own work costs (`uwc msg timing`): for tests/speed.py, and to look at on a real machine.

use std::time::{Duration, Instant};

use serde::Serialize;

#[derive(Default)]
pub struct Timing {
    /// Putting together what a monitor shows, before any of it is drawn.
    pub scene: Took,
    /// Having that drawn. (With a GPU: only telling it what to do.)
    pub draw: Took,
    /// Handing a finished picture to the card. (Not nested or headless.)
    pub queue: Took,
    /// From handing a finished picture to the card until the monitor shows it. (Not nested or headless: the time comes
    /// from the card.)
    pub shown: Took,
    /// Pictures that came too late while things moved: the monitor showed the one before it once more.
    pub missed: u32,
    /// What every turn of the event loop ends with: scales, lists for other programs, IPC.
    pub turn: Took,
    /// When a slow frame was last written to the log.
    told: Option<Instant>,
}

/// A frame that takes uwc longer than this can be seen, on any monitor.
const SLOW: Duration = Duration::from_millis(20);

impl Timing {
    /// A frame for `output` began at `began`, had its scene at `scene` and was drawn at `drawn`: write it to the log
    /// if it took so long that everything stood still, to find out later what it was. At most once a second, since
    /// without a video card all may be slow. Whether it did.
    pub fn slow(&mut self, output: &str, direct: bool, [began, scene, drawn, now]: [Instant; 4]) -> bool {
        if now - began < SLOW || self.told.is_some_and(|told| now - told < Duration::from_secs(1)) {
            return false;
        }
        self.told = Some(now);
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        tracing::warn!(
            "a slow frame on {output}{}: {:.1} ms to put it together, {:.1} to draw, {:.1} to hand it to the card",
            if direct { " (straight from a program)" } else { "" },
            ms(scene - began),
            ms(drawn - scene),
            ms(now - drawn),
        );
        true
    }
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
        self.add(start.elapsed());
    }

    pub fn add(&mut self, took: Duration) {
        let us = took.as_secs_f64() * 1e6;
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

/// One monitor's frames, to count those it missed.
#[derive(Default)]
pub struct Paced {
    /// The last one that was shown: its number, and when uwc heard of it.
    last: Option<(u32, Instant)>,
    /// When the one under way was handed over, and whether it was wanted right after the last one.
    queued: Option<(Instant, bool)>,
    /// How long the monitor shows one.
    period: Duration,
}

impl Paced {
    /// A picture that uwc began with at `began` goes to the monitor, which takes one every `period`.
    pub fn queue(&mut self, began: Instant, now: Instant, period: Duration) {
        // (What was only wanted later has nothing to be late for.)
        let at_once = self.last.is_some_and(|(_, at)| began.duration_since(at) < period / 2);
        self.queued = Some((now, at_once));
        self.period = period;
    }

    /// It is on the monitor since frame number `seq`: how long that took, and how many frames went by without it.
    pub fn shown(&mut self, now: Instant, seq: u32) -> Option<(Duration, u32)> {
        let (at, at_once) = self.queued.take()?;
        let last = self.last.replace((seq, now));
        // (A driver without numbers says 0.)
        let missed = match last {
            Some((before, _)) if at_once && seq != 0 && before != 0 => seq.wrapping_sub(before).saturating_sub(1),
            _ => 0,
        };
        // More than there was time for is no lateness: the count started over.
        let time = last.map_or(Duration::ZERO, |(_, before)| now.duration_since(before));
        let possible = time.as_secs_f64() / self.period.as_secs_f64().max(1e-4) + 2.0;
        Some((now.duration_since(at), if f64::from(missed) > possible { 0 } else { missed }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_frames_are_counted_only_while_things_move() {
        let (start, ms) = (Instant::now(), Duration::from_millis);
        let mut p = Paced::default();
        let mut frame = |began: u64, queued: u64, shown: u64, seq: u32| {
            p.queue(start + ms(began), start + ms(queued), ms(10));
            p.shown(start + ms(shown), seq).unwrap()
        };
        assert_eq!(frame(0, 0, 8, 100), (ms(8), 0));
        assert_eq!(frame(9, 9, 18, 101), (ms(9), 0));
        assert_eq!(frame(19, 27, 38, 103), (ms(11), 1), "drawn too long");
        assert_eq!(frame(46, 47, 58, 105), (ms(11), 0), "wanted too late for the next one");
        assert_eq!(frame(500, 500, 508, 150), (ms(8), 0), "nothing happened in between");
        assert_eq!(frame(509, 509, 518, 3).1, 0, "the count started over");
        assert_eq!(frame(519, 3100, 3108, 262), (ms(8), 258), "stood still for long");
        assert_eq!(p.shown(start, 9), None, "nothing was under way");
    }

    #[test]
    fn slow_frames_are_told_once_a_second() {
        let (start, mut t) = (Instant::now(), Timing::default());
        let mut frame = |at: u64, took: u64| {
            let at = start + Duration::from_millis(at);
            t.slow("DP-1", false, [at, at, at, at + Duration::from_millis(took)])
        };
        assert!(!frame(0, 3), "fast enough");
        assert!(frame(10, 500));
        assert!(!frame(600, 500), "the log would be full of it");
        assert!(frame(2000, 30));
    }

    #[test]
    fn counts_and_starts_over() {
        let mut t = Took::default();
        t.since(Instant::now());
        t.since(Instant::now() - Duration::from_millis(3));
        let took = t.take();
        assert_eq!(took.count, 2);
        assert!(took.max_us >= 3000.0 && took.mean_us >= 1500.0 && took.mean_us <= took.max_us);
        assert_eq!(t.take().count, 0);
    }
}
