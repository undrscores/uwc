//! Back and forward through the views you had, like a browser's pages (`view-back`, `view-forward`): each monitor
//! remembers the tags and the view it showed whenever that had been still for a while (`view-history-ms`) before
//! something moved it. The overview does not count.

use std::time::{Duration, Instant};

use crate::{
    canvas::Viewport,
    state::{Monitor, Uwc},
};

const MAX: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry {
    tagset: u32,
    view: Viewport,
}

impl Entry {
    /// So little different that going from one to the other would look like nothing happened.
    fn same(&self, o: &Entry, (w, h): (f64, f64)) -> bool {
        let (a, b) = (self.view.screen_to_canvas((w / 2.0, h / 2.0)), o.view.screen_to_canvas((w / 2.0, h / 2.0)));
        let zoom = self.view.zoom;
        self.tagset == o.tagset
            && (a.0 - b.0).abs() * zoom < w * 0.05
            && (a.1 - b.1).abs() * zoom < h * 0.05
            && (zoom / o.view.zoom).ln().abs() < 0.05
    }
}

#[derive(Default)]
pub struct History {
    back: Vec<Entry>,
    forward: Vec<Entry>,
    /// The view now, since when, and whether going through the history led here (then it counts at once).
    now: Option<(Entry, Instant, bool)>,
}

impl History {
    /// The view is `entry` at `time`.
    fn note(&mut self, entry: Entry, time: Instant, rest: Duration, screen: (f64, f64)) {
        match self.now {
            Some((e, ..)) if e == entry => {}
            Some((e, since, led_here)) => {
                if led_here || time.duration_since(since) >= rest {
                    if self.back.last().is_none_or(|b| !b.same(&e, screen)) {
                        self.back.push(e);
                    }
                    if self.back.len() > MAX {
                        self.back.remove(0);
                    }
                    self.forward.clear();
                }
                self.now = Some((entry, time, false));
            }
            None => self.now = Some((entry, time, false)),
        }
    }

    /// The view to go to, one step back or forward; the one now is remembered on the other side.
    fn step(&mut self, back: bool, time: Instant, screen: (f64, f64)) -> Option<Entry> {
        let (now, ..) = self.now?;
        let (from, to) = if back { (&mut self.back, &mut self.forward) } else { (&mut self.forward, &mut self.back) };
        // Skip what looks the same as here.
        while from.last().is_some_and(|e| e.same(&now, screen)) {
            from.pop();
        }
        let e = from.pop()?;
        to.push(now);
        self.now = Some((e, time, true));
        Some(e)
    }
}

impl Monitor {
    fn history_entry(&self, tagset: u32) -> Entry {
        Entry { tagset, view: self.overview.unwrap_or(self.target_viewport(tagset)) }
    }
}

impl Uwc {
    /// Called once per turn of the event loop: notice that the views changed.
    pub fn history_note(&mut self) {
        let (now, tagset) = (Instant::now(), self.tagset);
        let rest = Duration::from_millis(self.config.view_history_ms as u64);
        for m in &mut self.monitors {
            let entry = m.history_entry(tagset);
            m.history.note(entry, now, rest, (m.size.w as f64, m.size.h as f64));
        }
    }

    /// Go to the view before (or after) this one; false when there is none.
    pub fn view_history(&mut self, back: bool) -> bool {
        self.history_note();
        let screen = self.screen_size();
        let Some(m) = self.monitors.get_mut(self.cur) else { return false };
        let Some(e) = m.history.step(back, Instant::now(), screen) else { return false };
        self.set_tagset(e.tagset);
        self.with_viewport_eased(|v, _| *v = e.view);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_that_rested_can_be_gone_back_to() {
        let (start, rest, screen) = (Instant::now(), Duration::from_millis(500), (1000.0, 600.0));
        let e = |tagset: u32, x: f64| Entry { tagset, view: Viewport { x, y: 0.0, zoom: 1.0 } };
        let t = |ms: u64| start + Duration::from_millis(ms);
        let mut h = History::default();
        h.note(e(1, 0.0), t(0), rest, screen);
        // A pan in steps: only the view it began at counts, not the ones passed on the way.
        for (n, x) in [100.0, 200.0, 900.0].into_iter().enumerate() {
            h.note(e(1, x), t(1000 + 20 * n as u64), rest, screen);
        }
        h.note(e(2, 900.0), t(3000), rest, screen);
        assert_eq!(h.back, [e(1, 0.0), e(1, 900.0)]);
        assert_eq!(h.step(true, t(3010), screen), Some(e(1, 900.0)));
        assert_eq!(h.step(true, t(3020), screen), Some(e(1, 0.0)));
        assert_eq!(h.step(true, t(3030), screen), None);
        assert_eq!(h.step(false, t(3040), screen), Some(e(1, 900.0)));
        // Moving on from here forgets the way forward, and here counts although it was not still for long.
        h.note(e(1, 5000.0), t(3050), rest, screen);
        assert_eq!((h.back.last(), h.forward.len()), (Some(&e(1, 900.0)), 0));
        // A nudge is no step of its own.
        h.note(e(1, 5010.0), t(9000), rest, screen);
        h.note(e(1, 5000.0), t(9900), rest, screen);
        assert_eq!(h.step(true, t(9910), screen), Some(e(1, 900.0)));
        for n in 0..200 {
            h.note(e(1, n as f64 * 1000.0), t(10_000 + n * 1000), rest, screen);
        }
        assert_eq!(h.back.len(), MAX);
    }
}
