//! Session restore: the canvas comes back the way you left it.
//!
//! Saved to `$XDG_STATE_HOME/uwc/session.json` (else `~/.local/state/uwc/session.json`) on quit and,
//! when something changed, every few seconds (so a crash loses little): the tags in view, every
//! tag's viewport and bookmarks, and every window's layout by app-id and title (canvas position or
//! pinned screen spot, size, tags, own scale, minimized, fullscreen, floated out of a layout, the windows it shares a frame with), and every
//! tag's tiling layout with the order of its windows.
//!
//! Views come back at startup. A window gets its saved layout when its app opens again: the first
//! saved entry with the same app-id and title, else the same app-id; each entry is used once. The
//! remembered layout wins over a rule's `open { }` (it is where you last put the window). Entries no
//! window has claimed are kept in later saves, so an app you did not start this time still
//! remembers its place. That goes for tiling too: a remembered window has a stand-in in its tag's order until
//! its app opens, so tiles come back where they were whatever order the apps start in.
//! `session-restore false` turns all of it off.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    canvas::{Viewport, TAGCOUNT},
    rules::Open,
    state::Uwc,
};

/// What is remembered of an earlier session.
#[derive(Default)]
pub struct Remembered {
    /// Windows no window has claimed yet.
    pub pool: Vec<SavedWindow>,
    /// The text last written.
    written: Option<String>,
}

const VERSION: u32 = 1;
/// Unclaimed entries kept at most (oldest dropped).
const MAX_WINDOWS: usize = 200;
/// Stand-ins are numbered from here, far from window ids.
const STAND_INS: u32 = 0x8000_0000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub app_id: String,
    pub title: String,
    /// Canvas px of the top-left corner, or screen px when pinned.
    pub x: f64,
    pub y: f64,
    pub width: i32,
    pub height: i32,
    pub tags: u32,
    pub pinned: bool,
    pub scale: f64,
    pub minimized: bool,
    pub fullscreen: bool,
    /// The monitor a pinned spot is on, and the one a fullscreen window covers.
    #[serde(default)]
    pub pin_mon: usize,
    #[serde(default)]
    pub fs_mon: usize,
    /// Kept out of the tiling layouts. Absent in sessions written before it was saved (a rule decides then).
    #[serde(default)]
    pub floating: Option<bool>,
    #[serde(default)]
    pub above: bool,
    /// Maximized: what it goes back to (`x` to `height` above are its maximized ones).
    #[serde(default)]
    pub maximized: Option<SavedBefore>,
    /// In a frame with others (tabs.rs).
    #[serde(default)]
    pub tab: Option<crate::tabs::SavedTab>,
    /// Stands for the window in a tiling order (`TileState::order`) until its app opens.
    #[serde(skip)]
    pub stand_in: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedBefore {
    pub x: f64,
    pub y: f64,
    /// Width and height; without them the client picks, around `x`,`y`.
    pub size: Option<(i32, i32)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SavedView {
    pub x: f64,
    pub y: f64,
    pub zoom: f64,
}

impl From<Viewport> for SavedView {
    fn from(v: Viewport) -> Self {
        SavedView { x: v.x, y: v.y, zoom: v.zoom }
    }
}

impl From<SavedView> for Viewport {
    fn from(v: SavedView) -> Self {
        let (x, y) = crate::canvas::on_canvas((v.x, v.y));
        Viewport { x, y, zoom: v.zoom.clamp(crate::canvas::ZOOM_MIN, crate::canvas::ZOOM_MAX) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedMonitor {
    pub name: String,
    pub viewports: Vec<SavedView>,
    pub bookmarks: Vec<Vec<Option<SavedView>>>,
}

/// One tag's tiling (tiling.rs): the layout, its split, the canvas rect it works in and its windows in order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedTiling {
    pub layout: String,
    #[serde(default)]
    pub ratio: Option<f64>,
    #[serde(default)]
    pub masters: Option<usize>,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// The windows in layout order, first = master, as indices into `Session::windows`.
    #[serde(default)]
    pub order: Vec<usize>,
    /// The row layout: the windows with a width of their own, by the same indices.
    #[serde(default)]
    pub widths: Vec<(usize, f64)>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub version: u32,
    pub tagset: u32,
    /// Per-monitor views. Sessions written before it existed have top-level `viewports` and
    /// `bookmarks` instead, which load onto the first monitor.
    #[serde(default)]
    pub monitors: Vec<SavedMonitor>,
    #[serde(default)]
    pub viewports: Vec<SavedView>,
    #[serde(default)]
    pub bookmarks: Vec<Vec<Option<SavedView>>>,
    /// Per tag, `None` when nothing is tiled there. Absent in sessions written before it existed.
    #[serde(default)]
    pub tiling: Vec<Option<SavedTiling>>,
    /// The zones saved while running (zones.rs).
    #[serde(default)]
    pub zones: Vec<crate::zones::Zone>,
    pub windows: Vec<SavedWindow>,
}

pub fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(base.join("uwc/session.json"))
}

/// The entry for a window that is opening, taken out of `pool`: same app-id and title, else same app-id.
pub fn take(pool: &mut Vec<SavedWindow>, app_id: &str, title: &str) -> Option<SavedWindow> {
    if app_id.is_empty() {
        return None;
    }
    let i = pool
        .iter()
        .position(|w| w.app_id == app_id && w.title == title)
        .or_else(|| pool.iter().position(|w| w.app_id == app_id))?;
    Some(pool.remove(i))
}

impl SavedWindow {
    /// What restoring this entry does to a window that is opening.
    pub fn apply(&self, open: &mut Open) {
        open.position = Some((self.x, self.y));
        open.size = Some((self.width, self.height));
        open.tags = Some(self.tags).filter(|t| *t != 0);
        open.pinned = self.pinned;
        open.scale = Some(self.scale);
        open.minimized = self.minimized;
        open.fullscreen = self.fullscreen;
        open.maximized = Some(self.maximized.is_some());
        open.before =
            self.maximized.map(|b| crate::maximize::Maximized::new((b.x, b.y).into(), b.size.map(Into::into)));
        open.pin_mon = self.pin_mon;
        open.fs_mon = self.fs_mon;
        open.float = self.floating.unwrap_or(open.float);
        open.above = self.above;
        open.tab = self.tab;
    }
}

impl Uwc {
    /// The session as it is now: views, and the windows that are open plus the entries no window claimed.
    pub fn session_snapshot(&self) -> Session {
        // Each window with what it goes by in a tiling order: its id, or its stand-in.
        let mut windows: Vec<(u32, SavedWindow)> = self
            .clients
            .iter()
            // A window that hid itself (unmapped but it was here) keeps its place in the session.
            .filter(|c| (c.mapped || c.ever_mapped) && !c.app_id().is_empty())
            .map(|c| {
                let (x, y) = match c.pin {
                    Some(p) => (p.x, p.y),
                    None => (c.canvas.x, c.canvas.y),
                };
                // A fullscreen window is saved with the size it goes back to.
                let size = if c.fullscreen { c.prev_size.unwrap_or(c.size()) } else { c.size() };
                let w = SavedWindow {
                    app_id: c.app_id(),
                    title: c.title(),
                    x,
                    y,
                    width: size.w,
                    height: size.h,
                    tags: c.tags,
                    pinned: c.pin.is_some(),
                    scale: c.scale,
                    minimized: c.minimized != 0 && c.swallowed_by.is_none(),
                    fullscreen: c.fullscreen,
                    pin_mon: c.pin_mon,
                    fs_mon: c.fs_mon,
                    floating: Some(c.floating),
                    above: c.above,
                    maximized: c.maximized.as_ref().map(|m| SavedBefore {
                        x: m.at.x,
                        y: m.at.y,
                        size: m.size.map(|s| (s.w, s.h)),
                    }),
                    tab: self.tabs.saved(c.id),
                    stand_in: 0,
                };
                (c.id, w)
            })
            .collect();
        windows.extend(self.session.pool.iter().map(|w| (w.stand_in, w.clone())));
        windows.truncate(MAX_WINDOWS);
        let place = |id: &u32| windows.iter().position(|(w, _)| w == id);
        Session {
            version: VERSION,
            tagset: self.tagset,
            monitors: self
                .monitors
                .iter()
                .map(|m| SavedMonitor {
                    name: m.output.name(),
                    viewports: (0..TAGCOUNT).map(|i| m.view_of(i).into()).collect(),
                    bookmarks: m.bookmarks.iter().map(|b| b.iter().map(|v| v.map(Into::into)).collect()).collect(),
                })
                .collect(),
            viewports: Vec::new(),
            bookmarks: Vec::new(),
            tiling: self
                .tiling
                .tags
                .iter()
                .map(|t| {
                    t.state.layout.map(|l| SavedTiling {
                        layout: l.name().to_string(),
                        ratio: t.state.ratio,
                        masters: t.state.masters,
                        x: t.area.loc.x,
                        y: t.area.loc.y,
                        w: t.area.size.w,
                        h: t.area.size.h,
                        order: t.state.order.iter().filter_map(place).collect(),
                        widths: t.state.widths.iter().filter_map(|(id, w)| Some((place(id)?, *w))).collect(),
                    })
                })
                .collect(),
            zones: self.zones_saved().to_vec(),
            windows: windows.into_iter().map(|(_, w)| w).collect(),
        }
    }

    /// Write the session if it changed since the last write (or `force`).
    pub fn session_save(&mut self, force: bool) -> anyhow::Result<()> {
        if !self.config.session_restore {
            return Ok(());
        }
        let Some(path) = path() else { return Ok(()) };
        let text = serde_json::to_string_pretty(&self.session_snapshot())?;
        if !force && self.session.written.as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Write then rename, so a crash mid-write cannot leave half a file. The file lists window titles
        // (document names, page titles): readable by its owner only.
        let tmp = path.with_extension("json.tmp");
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let _ = std::fs::remove_file(&tmp);
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
            f.write_all(text.as_bytes())?;
        }
        std::fs::rename(&tmp, &path)?;
        self.session.written = Some(text);
        Ok(())
    }

    /// At startup: put the views back and keep the window entries for when their apps open.
    pub fn session_load(&mut self) {
        if !self.config.session_restore {
            return;
        }
        let Some(path) = path() else { return };
        let Ok(text) = std::fs::read_to_string(&path) else { return };
        let s: Session = match serde_json::from_str(&text) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("ignoring {}: {e}", path.display());
                return;
            }
        };
        if s.version != VERSION {
            return;
        }
        // Old sessions name no monitors: their views load onto the first one.
        let saved: Vec<SavedMonitor> = if s.monitors.is_empty() {
            vec![SavedMonitor { name: String::new(), viewports: s.viewports.clone(), bookmarks: s.bookmarks.clone() }]
        } else {
            s.monitors.clone()
        };
        for m in &mut self.monitors {
            let sm = saved.iter().find(|sm| sm.name == m.output.name()).or_else(|| saved.first());
            let Some(sm) = sm else { continue };
            for (i, v) in sm.viewports.iter().take(TAGCOUNT).enumerate() {
                m.vp[i] = (*v).into();
            }
            for (i, bs) in sm.bookmarks.iter().take(TAGCOUNT).enumerate() {
                for (n, b) in bs.iter().take(9).enumerate() {
                    m.bookmarks[i][n] = b.map(Into::into);
                }
            }
        }
        if s.tagset & crate::canvas::ALLTAGS != 0 {
            self.tagset = s.tagset & crate::canvas::ALLTAGS;
        }
        self.zoom_option();
        // A tag that had windows then had them in the layout it has below, or in none.
        let used = s.windows.iter().fold(0, |tags, w| tags | w.tags);
        for (tag, t) in self.tiling.tags.iter_mut().enumerate() {
            t.begun = used & (1 << tag) != 0;
        }
        for (tag, saved) in s.tiling.iter().take(TAGCOUNT).enumerate() {
            let Some(st) = saved else { continue };
            let Some(layout) = crate::layout::Layout::parse(&st.layout) else { continue };
            let t = &mut self.tiling.tags[tag];
            t.state.layout = Some(layout);
            t.begun = true;
            t.state.ratio = st.ratio.map(|r| r.clamp(crate::tiling::MIN_RATIO, crate::tiling::MAX_RATIO));
            t.state.masters = st.masters.map(|n| n.clamp(1, crate::tiling::MAX_MASTERS));
            t.area = smithay::utils::Rectangle::new((st.x, st.y).into(), (st.w.max(1), st.h.max(1)).into());
            // Each window once, whatever the file says.
            let mut seen = std::collections::HashSet::new();
            let order = st.order.iter().filter(|&&w| w < s.windows.len() && seen.insert(w));
            t.state.order = order.map(|&w| STAND_INS + w as u32).collect();
            let widths = st.widths.iter().filter(|(w, _)| *w < s.windows.len());
            let share = |w: f64| w.clamp(crate::tiling::MIN_RATIO, 1.0);
            t.state.widths = widths.map(|&(w, s)| (STAND_INS + w as u32, share(s))).collect();
        }
        tracing::info!("session: {} remembered windows from {}", s.windows.len(), path.display());
        self.zones_load(s.zones);
        self.session.pool = s.windows;
        for (i, w) in self.session.pool.iter_mut().enumerate() {
            w.stand_in = STAND_INS + i as u32;
        }
        self.session.written = Some(text);
        self.damage();
    }

    /// The remembered entry for window `i`, which is opening: used up, and its place in the tiling orders is the
    /// window's now.
    pub fn session_claim(&mut self, i: usize) -> Option<SavedWindow> {
        let c = &self.clients[i];
        let saved = take(&mut self.session.pool, &c.app_id(), &c.title())?;
        let id = c.id;
        for t in &mut self.tiling.tags {
            t.state.rename(saved.stand_in, id);
        }
        Some(saved)
    }

    /// Forget everything remembered (IPC `session forget`).
    pub fn session_forget(&mut self) {
        self.session.pool.clear();
        self.session.written = None;
        if let Some(p) = path() {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(app: &str, title: &str) -> SavedWindow {
        SavedWindow {
            app_id: app.into(),
            title: title.into(),
            x: 1.0,
            y: 2.0,
            width: 300,
            height: 200,
            tags: 1,
            pinned: false,
            scale: 1.0,
            minimized: false,
            fullscreen: false,
            pin_mon: 0,
            fs_mon: 0,
            maximized: None,
            floating: Some(false),
            above: false,
            tab: None,
            stand_in: 0,
        }
    }

    #[test]
    fn matching_prefers_the_title_and_uses_each_entry_once() {
        let mut pool = vec![w("foot", "build"), w("foot", "shell"), w("mpv", "film")];
        assert_eq!(take(&mut pool, "foot", "shell").unwrap().title, "shell");
        // No title match: the first with the app-id.
        assert_eq!(take(&mut pool, "foot", "something else").unwrap().title, "build");
        assert!(take(&mut pool, "foot", "shell").is_none(), "used up");
        assert!(take(&mut pool, "", "film").is_none(), "no app-id, no match");
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn round_trips_through_json() {
        let s = Session {
            version: VERSION,
            tagset: 0b101,
            monitors: vec![SavedMonitor {
                name: "DP-1".into(),
                viewports: vec![SavedView { x: 1.0, y: 2.0, zoom: 0.5 }],
                bookmarks: vec![vec![None, Some(SavedView { x: 3.0, y: 4.0, zoom: 2.0 })]],
            }],
            viewports: Vec::new(),
            bookmarks: Vec::new(),
            tiling: vec![
                None,
                Some(SavedTiling {
                    layout: "dwindle".into(),
                    ratio: Some(0.6),
                    masters: None,
                    x: -10,
                    y: 20,
                    w: 1920,
                    h: 1080,
                    order: vec![0],
                    widths: vec![(0, 0.75)],
                }),
            ],
            zones: vec![crate::zones::Zone::new("mail", 2, (0.0, 0.5), (800.0, 600.0)).unwrap()],
            windows: vec![w("foot", "a")],
        };
        let back: Session = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn a_v1_session_loads_onto_the_first_monitor() {
        let old = "{\"version\":1,\"tagset\":1,\"viewports\":[{\"x\":1.0,\"y\":2.0,\"zoom\":0.5}],\"bookmarks\":[[null]],\"windows\":[]}";
        let s: Session = serde_json::from_str(old).unwrap();
        assert!(s.monitors.is_empty());
        assert_eq!(s.viewports.len(), 1);
        assert!(s.tiling.is_empty(), "sessions from before tiling was saved load with no layouts");
        // And one from before the window order and floats were.
        let old = "{\"version\":1,\"tagset\":1,\"tiling\":[{\"layout\":\"dwindle\",\"x\":0,\"y\":0,\"w\":9,\"h\":9}],\"windows\":[{\"app_id\":\"foot\",\"title\":\"\",\"x\":0.0,\"y\":0.0,\"width\":9,\"height\":9,\"tags\":1,\"pinned\":false,\"scale\":1.0,\"minimized\":false,\"fullscreen\":false}]}";
        let s: Session = serde_json::from_str(old).unwrap();
        assert!(s.tiling[0].as_ref().unwrap().order.is_empty());
        let mut open = Open { float: true, ..Open::default() };
        s.windows[0].apply(&mut open);
        assert!(open.float, "a rule still decides then");
    }
}
