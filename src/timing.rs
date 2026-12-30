//! What uwc's own work costs (`uwc msg timing`): for tests/speed.py, and to look at on a real machine.

use std::time::{Duration, Instant};

use serde::Serialize;

#[derive(Default)]
pub struct Timing {
    /// Putting together what a monitor shows, before any of it is drawn.
    pub scene: Took,
    /// Having that drawn. (With a GPU: only telling it what to do.)
    pub draw: Took,
    /// From handing a finished picture to the card until the monitor shows it. (Not nested or headless: the time comes
    /// from the card.)
    pub shown: Took,
    /// Pictures that came too late while things moved: the monitor showed the one before it once more.
    pub missed: u32,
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
}

impl Paced {
    /// A picture that uwc began with at `began` goes to the monitor, which takes one every `period`.
    pub fn queue(&mut self, began: Instant, now: Instant, period: Duration) {
        // (What was only wanted later has nothing to be late for.)
        let at_once = self.last.is_some_and(|(_, at)| began.duration_since(at) < period / 2);
        self.queued = Some((now, at_once));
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
        // More than a few is no lateness: the count started over.
        Some((now.duration_since(at), if missed > 100 { 0 } else { missed }))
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
        assert_eq!(p.shown(start, 9), None, "nothing was under way");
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
