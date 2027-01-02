//! Control socket. Same shape as uwm's: text command lines in, JSON lines out
//! (`{"ok":true}`, `{"error":"..."}`, or an `{"event":...}` snapshot), so a shell written for
//! uwm's `state`/`subscribe` can follow uwc too.

use std::{
    ffi::OsStr,
    io::{ErrorKind, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    panic::{catch_unwind, resume_unwind, AssertUnwindSafe},
    path::PathBuf,
    time::{Duration, Instant},
};

use serde_json::Value;
use smithay::reexports::calloop::{
    generic::Generic,
    timer::{TimeoutAction, Timer},
    Interest, LoopHandle, Mode, PostAction,
};

use crate::{
    canvas::{Viewport, TAGCOUNT},
    config::Action,
    protocol as P,
    state::Uwc,
};

const MAX_LINE: usize = 511;
/// What waits for a client that reads nothing: some twenty of the longest answers. With more it is gone.
const MAX_UNSENT: usize = 4 << 20;

struct Conn {
    id: u32,
    out: UnixStream,
    subscribed: bool,
    /// What did not fit into the socket. While there is any, an event source waits until more does.
    unsent: Vec<u8>,
}

impl Conn {
    /// Writes as much as fits. `Err`: nobody is there.
    fn write(&mut self) -> std::io::Result<()> {
        let mut done = 0;
        let result = loop {
            if done == self.unsent.len() {
                break Ok(());
            }
            match self.out.write(&self.unsent[done..]) {
                Ok(0) => break Err(ErrorKind::WriteZero.into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break Ok(()),
                Err(e) if e.kind() == ErrorKind::Interrupted => (),
                Err(e) => break Err(e),
            }
        };
        self.unsent.drain(..done);
        result
    }
}

pub struct Ipc {
    pub path: PathBuf,
    conns: Vec<Conn>,
    next: u32,
    /// Something a subscriber would see changed (this turn of the event loop).
    pub dirty: bool,
    /// Only the pointer moved.
    pub pointer: bool,
    news: News,
}

/// What the subscribers were told, and still have to be.
#[derive(Debug, Default)]
struct News {
    /// When they last got a snapshot.
    sent: Option<Instant>,
    /// They are to get one, not before the gap is over.
    due: bool,
    /// A timer will see to it.
    armed: bool,
    /// The last one.
    last: Option<Value>,
}

/// A snapshot lists every window, so while something moves (a thousand times a second with some mice) subscribers get
/// one per frame or so instead of one per event. The first change is told at once, and the last one always is.
const GAP: Duration = Duration::from_millis(15);
/// For the pointer alone.
const POINTER_GAP: Duration = Duration::from_millis(100);

impl Drop for Ipc {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Where the control socket lives: `$XDG_RUNTIME_DIR` (which logind makes private), else a directory
/// of our own under the temp dir, created for the owner alone and refused if it is anyone else's
/// (a shared /tmp is where another user could plant a socket or a symlink).
pub fn socket_dir() -> anyhow::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR") {
        return Ok(PathBuf::from(d));
    }
    // Safety-free uid lookup: the owner of our own /proc entry.
    let uid = std::fs::metadata("/proc/self")?.uid();
    let dir = std::env::temp_dir().join(format!("uwc-{uid}"));
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    let meta = std::fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.permissions().mode() & 0o077 != 0 {
        anyhow::bail!(
            "{} exists but is not a private directory of yours: set XDG_RUNTIME_DIR (a login through logind does) or remove it",
            dir.display()
        );
    }
    Ok(dir)
}

impl Ipc {
    pub fn new(handle: &LoopHandle<'static, Uwc>, wayland_display: &OsStr) -> anyhow::Result<Ipc> {
        let dir = socket_dir()?;
        let path = dir.join(format!("uwc-{}.sock", wayland_display.to_string_lossy()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        // The control socket can move and close windows and change options: only its owner may connect.
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        listener.set_nonblocking(true)?;
        handle
            .insert_source(Generic::new(listener, Interest::READ, Mode::Level), |_, listener, state| {
                // Safety: the listener is not dropped while we use it.
                let listener = unsafe { listener.get_mut() };
                loop {
                    match listener.accept() {
                        Ok((stream, _)) => state.ipc_accept(stream),
                        Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                        Err(e) => {
                            tracing::warn!("ipc accept: {e}");
                            break;
                        }
                    }
                }
                Ok(PostAction::Continue)
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(Ipc { path, conns: Vec::new(), next: 1, dirty: false, pointer: false, news: News::default() })
    }
}

impl Uwc {
    fn ipc_accept(&mut self, stream: UnixStream) {
        if stream.set_nonblocking(true).is_err() {
            return;
        }
        let Ok(out) = stream.try_clone() else { return };
        let id = self.ipc.next;
        self.ipc.next += 1;
        self.ipc.conns.push(Conn { id, out, subscribed: false, unsent: Vec::new() });

        let mut buf: Vec<u8> = Vec::new();
        let res = self.loop_handle.insert_source(
            Generic::new(stream, Interest::READ, Mode::Level),
            move |_, stream, state| {
                // Safety: the stream is not dropped while we use it.
                let stream = unsafe { stream.get_mut() };
                // One piece in a turn: whoever sends without end does not keep uwc from its other work.
                let mut chunk = [0u8; 1024];
                match stream.read(&mut chunk) {
                    Ok(0) => {
                        state.ipc_drop(id);
                        return Ok(PostAction::Remove);
                    }
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                    Err(_) => {
                        state.ipc_drop(id);
                        return Ok(PostAction::Remove);
                    }
                }
                while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                    let line: Vec<u8> = buf.drain(..=nl).collect();
                    let line = String::from_utf8_lossy(&line[..line.len() - 1]).trim().to_string();
                    if line.is_empty() {
                        continue;
                    }
                    state.ipc_line(id, &line);
                    // It may have been dropped: nobody waits for the rest.
                    if !state.ipc.conns.iter().any(|c| c.id == id) {
                        return Ok(PostAction::Remove);
                    }
                }
                if buf.len() > MAX_LINE {
                    state.ipc_drop(id);
                    return Ok(PostAction::Remove);
                }
                Ok(PostAction::Continue)
            },
        );
        if res.is_err() {
            self.ipc_drop(id);
        }
    }

    fn ipc_drop(&mut self, id: u32) {
        if self.picking == Some(id) {
            self.picking = None;
            self.damage();
        }
        self.picking_button.take_if(|p| p.0 == id);
        self.ipc.conns.retain(|c| {
            if c.id == id {
                // (The event sources have it open too, and see by this that it is over.)
                let _ = c.out.shutdown(std::net::Shutdown::Both);
            }
            c.id != id
        });
    }

    /// Write one JSON line to a client. One that is busy gets it later; one that never reads is dropped.
    fn ipc_send(&mut self, id: u32, v: &Value) {
        let mut line = v.to_string();
        line.push('\n');
        let Some(c) = self.ipc.conns.iter_mut().find(|c| c.id == id) else { return };
        let waited = !c.unsent.is_empty();
        c.unsent.extend_from_slice(line.as_bytes());
        if (!waited && c.write().is_err()) || c.unsent.len() > MAX_UNSENT {
            return self.ipc_drop(id);
        }
        if waited || c.unsent.is_empty() {
            return;
        }
        // (Another file descriptor: the one that is read from is in the loop already.)
        let Ok(out) = c.out.try_clone() else { return self.ipc_drop(id) };
        let source = Generic::new(out, Interest::WRITE, Mode::Level);
        let more = self.loop_handle.insert_source(source, move |_, _, state| {
            let Some(c) = state.ipc.conns.iter_mut().find(|c| c.id == id) else { return Ok(PostAction::Remove) };
            match c.write() {
                Ok(()) if !c.unsent.is_empty() => return Ok(PostAction::Continue),
                Ok(()) => (),
                Err(_) => state.ipc_drop(id),
            }
            Ok(PostAction::Remove)
        });
        if more.is_err() {
            self.ipc_drop(id);
        }
    }

    pub fn ipc_error(&mut self, id: u32, why: &str) {
        self.ipc_send(id, &serde_json::to_value(P::Error { error: why.into() }).unwrap());
    }

    /// The answer to something a client had to wait for.
    pub fn ipc_event(&mut self, id: u32, e: P::Event) {
        self.ipc_send(id, &serde_json::to_value(e).expect("events serialize"));
    }

    /// Send the snapshot to subscribers if anything changed since the last turn.
    pub fn ipc_flush(&mut self) {
        let news = &mut self.ipc.news;
        news.due |= std::mem::take(&mut self.ipc.dirty);
        if !news.due && !self.ipc.pointer {
            return;
        }
        let gap = if news.due { GAP } else { POINTER_GAP };
        let left = news.sent.map_or(Duration::ZERO, |t| gap.saturating_sub(t.elapsed()));
        if !left.is_zero() {
            // The pointer may have armed a longer one; a second timer costs nothing then.
            if news.due || !news.armed {
                news.armed = true;
                // The timer only wakes the loop, which ends in here again.
                let _ = self.loop_handle.insert_source(Timer::from_duration(left), |_, _, state| {
                    state.ipc.news.armed = false;
                    TimeoutAction::Drop
                });
            }
            return;
        }
        (news.due, self.ipc.pointer) = (false, false);
        let ids: Vec<u32> = self.ipc.conns.iter().filter(|c| c.subscribed).map(|c| c.id).collect();
        if ids.is_empty() {
            return;
        }
        self.ipc.news.sent = Some(Instant::now());
        let snap = self.ipc_state();
        // (A film draws sixty times a second and changes nothing that is told here. A bar that draws because it is
        // told would even keep itself going.)
        if self.ipc.news.last.as_ref() == Some(&snap) {
            return;
        }
        for id in ids {
            self.ipc_send(id, &snap);
        }
        self.ipc.news.last = Some(snap);
    }

    pub fn ipc_state(&self) -> Value {
        serde_json::to_value(self.snapshot()).expect("the snapshot serializes")
    }

    /// A window as clients of the socket get to see it.
    pub fn window_info(&self, c: &crate::client::Client) -> P::Window {
        let mut r = c.rect();
        // A pinned window's canvas position is wherever its screen spot is over the canvas now.
        if let Some(p) = c.pin {
            r.loc = self.target_viewport_of(c.pin_mon).screen_to_canvas((p.x, p.y)).into();
        }
        let name = self.monitors.get(self.mon_of(c)).map(|m| m.output.name()).unwrap_or_default();
        P::Window {
            id: c.id,
            title: c.title(),
            app_id: c.app_id(),
            monitor: name,
            tags: c.tags,
            focused: self.focus == Some(c.id),
            floating: self.client_index(c.id).is_none_or(|i| self.tile_region(i).is_none()),
            fullscreen: c.fullscreen,
            windowed_fullscreen: c.windowed,
            maximized: c.maximized.is_some(),
            above: c.above,
            widget: c.widget,
            urgent: c.urgent,
            // The client's own size (what `resize` sets); the footprint is that times `scale`.
            rect: P::Rect {
                x: r.loc.x.round() as i64,
                y: r.loc.y.round() as i64,
                width: c.size().w as i64,
                height: c.size().h as i64,
            },
            pinned: c.pin.is_some(),
            minimized: c.minimized != 0,
            swallowed_by: c.swallowed_by,
            tab: self.tabs.saved(c.id).filter(|_| !self.tabs.with(c.id).is_empty()),
            scale: c.scale,
            icon: c.icon_path.as_ref().map(|p| p.display().to_string()),
            icon_name: c.icon_name.clone(),
        }
    }

    /// `minimap`: what an overview strip needs, in canvas px — per tag the bounds of its windows
    /// and the windows themselves (id for the preview, rect, icon), and per monitor each tag's view.
    fn ipc_minimap(&self) -> Value {
        use serde_json::json;
        let rj = |r: &smithay::utils::Rectangle<f64, smithay::utils::Logical>| json!({"x": r.loc.x.round() as i64, "y": r.loc.y.round() as i64, "width": r.size.w.round() as i64, "height": r.size.h.round() as i64});
        let ts = self.tagset();
        let tags: Vec<Value> = (0..TAGCOUNT)
            .map(|i| {
                let wins: Vec<&crate::client::Client> = {
                    let there = |c: &&crate::client::Client| c.mapped && !self.tabs.is_behind(c.id);
                    self.clients.iter().filter(there).filter(|c| c.tags & (1 << i) != 0).collect()
                };
                let bounds = wins.iter().map(|c| c.rect()).reduce(|a, b| {
                    let loc = (a.loc.x.min(b.loc.x), a.loc.y.min(b.loc.y)).into();
                    let end =
                        ((a.loc.x + a.size.w).max(b.loc.x + b.size.w), (a.loc.y + a.size.h).max(b.loc.y + b.size.h));
                    smithay::utils::Rectangle::new(loc, ((end.0 - loc.x).max(0.0), (end.1 - loc.y).max(0.0)).into())
                });
                json!({
                    "n": i + 1,
                    "active": ts & (1 << i) != 0,
                    "occupied": !wins.is_empty(),
                    "bounds": bounds.as_ref().map(rj),
                    "windows": wins.iter().map(|c| json!({
                        "id": c.id,
                        "title": c.title(),
                        "app_id": c.app_id(),
                        "rect": rj(&c.rect()),
                        "focused": self.focus == Some(c.id),
                        "minimized": c.minimized != 0,
                        "fullscreen": c.fullscreen,
                        "maximized": c.maximized.is_some(),
                        "pinned": c.pin.is_some(),
                        "icon": c.icon_path.as_ref().map(|p| p.display().to_string()),
                        "icon_name": c.icon_name,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let monitors: Vec<Value> = self
            .monitors
            .iter()
            .map(|m| {
                json!({
                    "name": m.output.name(),
                    "rect": {"x": m.origin.x as i64, "y": m.origin.y as i64, "width": m.size.w as i64, "height": m.size.h as i64},
                    "views": (0..TAGCOUNT).map(|i| {
                        let v = m.view_of(i);
                        json!({"tag": i + 1, "x": v.x.round() as i64, "y": v.y.round() as i64, "zoom": v.zoom})
                    }).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({"tags": tags, "monitors": monitors})
    }

    fn snapshot(&self) -> P::Event {
        let view = |v: &Viewport| P::View { x: v.x.round() as i64, y: v.y.round() as i64, zoom: v.zoom };
        let ts = self.tagset();
        let (mut occ, mut urg) = (0u32, 0u32);
        for c in &self.clients {
            // (A pinned window is on every tag, which makes none of them a used one.)
            if !c.widget && c.pin.is_none() {
                occ |= c.tags;
            }
            if c.urgent {
                urg |= c.tags;
            }
        }
        let monitors = self
            .monitors
            .iter()
            .enumerate()
            .map(|(mi, m)| {
                let wa = self.work_area_of(mi);
                P::Monitor {
                    name: m.output.name(),
                    id: self.config.monitors.id_of(&m.output.name()).map(str::to_string),
                    focused: mi == self.cur,
                    layout: "><>",
                    rect: P::Rect {
                        x: m.origin.x as i64,
                        y: m.origin.y as i64,
                        width: m.size.w as i64,
                        height: m.size.h as i64,
                    },
                    scale: m.output.current_scale().fractional_scale(),
                    powered: m.powered,
                    vrr: self.vrr_of(&m.output.name()).word(),
                    vrr_active: m.vrr,
                    hdr: m.hdr.on.map(|l| P::Hdr { white: l.white, peak: l.peak }),
                    hdr_capable: self.hdr_capable(&m.output.name()),
                    icc: m.icc.file().filter(|_| m.hdr.on.is_none()).map(str::to_string),
                    tearing: m.tearing,
                    direct: m.direct.now,
                    mirrors: {
                        let its = self.away.mirrors.iter().filter(|(_, of)| *of == m.output.name());
                        its.map(|(o, _)| o.name()).collect()
                    },
                    white_point: self.white_point(&m.output.name()),
                    modes: {
                        let (cur, pref) = (m.output.current_mode(), m.output.preferred_mode());
                        m.output
                            .modes()
                            .into_iter()
                            .map(|o| P::Mode {
                                width: o.size.w as i64,
                                height: o.size.h as i64,
                                refresh: o.refresh as f64 / 1000.0,
                                current: Some(o) == cur,
                                preferred: Some(o) == pref,
                            })
                            .collect()
                    },
                    viewport: view(&m.target_viewport(ts)),
                    view_moving: m.target.is_some() || self.coast.fling.is_some_and(|f| f.mon == mi),
                    animating: self.anim_running(),
                    work_area: P::Rect { x: wa.0 as i64, y: wa.1 as i64, width: wa.2 as i64, height: wa.3 as i64 },
                    layers: self.layer_info(),
                    tags: (0..TAGCOUNT)
                        .map(|i| P::Tag {
                            n: i + 1,
                            name: self.config.tag_looks[i].name.clone(),
                            active: ts & (1 << i) != 0,
                            occupied: occ & (1 << i) != 0,
                            urgent: urg & (1 << i) != 0,
                            viewport: view(&m.view_of(i)),
                            bookmarks: m.bookmarks[i]
                                .iter()
                                .enumerate()
                                .filter_map(|(n, b)| b.as_ref().map(|v| P::Bookmark { n: n + 1, view: view(v) }))
                                .collect(),
                            tiling: self.tiling.tags[i].state.layout.map(|l| P::Tiling {
                                layout: l.name(),
                                ratio: self.tile_opts(crate::tiling::Region::Tag(i)).ratio,
                                masters: self.tile_opts(crate::tiling::Region::Tag(i)).masters,
                                area: {
                                    let a = self.tiling.tags[i].area;
                                    P::Rect {
                                        x: a.loc.x as i64,
                                        y: a.loc.y as i64,
                                        width: a.size.w as i64,
                                        height: a.size.h as i64,
                                    }
                                },
                            }),
                        })
                        .collect(),
                }
            })
            .collect();
        let windows = self.clients.iter().filter(|c| c.mapped).map(|c| self.window_info(c)).collect();
        // The monitor the pointer is on, the way bars pick theirs.
        let selmon = self.monitors.get(self.cur).map(|m| m.output.name()).unwrap_or_default();
        P::Event::State {
            protocol: P::PROTOCOL,
            zones: self.zones().into_iter().map(|(zone, saved)| P::Zone { zone, saved }).collect(),
            selmon,
            config_error: self.config_file.error.clone(),
            notice: self.notice_now(),
            config_rev: self.config_file.rev,
            shader_errors: self.shaders.errors.clone(),
            version: crate::version(),
            backend: self.backend.name(),
            x11_display: self.x11.display.clone(),
            keyboard_focus: self.keyboard_focus(),
            keyboard_layout: P::KeyboardLayout {
                index: self.kb.layout.0,
                name: self.kb.layout.1.clone(),
                count: self.kb.layout.2,
                caps_lock: self.kb.locks.caps_lock,
                num_lock: self.kb.locks.num_lock,
            },
            hints: self.hints_active(),
            key_mode: self.keys.mode.clone(),
            mod_held: self.mod_held(&self.keyboard().modifier_state()),
            switcher: self.switcher.as_ref().map(|s| P::Switcher { windows: s.ids.clone(), selected: s.ids[s.at] }),
            idle_inhibited: self.idle.inhibited,
            shortcuts_inhibited: self.shortcuts_inhibited(),
            watched: self.captures.watchers.told.clone(),
            monitors,
            cursor: P::Cursor {
                x: self.cursor.x.round() as i64,
                y: self.cursor.y.round() as i64,
                shape: self.cursor_shape(),
                hidden: self.cursor_hidden(),
                under: self.under_name(self.cursor),
            },
            windows,
        }
    }

    /// Where the seat's keyboard really is.
    fn keyboard_focus(&self) -> Option<P::KeyboardFocus> {
        let f = self.keyboard().current_focus()?.surface;
        if let Some(i) = self.client_by_surface(&f) {
            return Some(P::KeyboardFocus::Window(self.clients[i].id));
        }
        if let Some(o) = self.output() {
            let map = smithay::desktop::layer_map_for_output(&o);
            if let Some(l) = map.layer_for_surface(&f, smithay::desktop::WindowSurfaceType::TOPLEVEL) {
                return Some(P::KeyboardFocus::Layer(l.namespace().to_string()));
            }
        }
        Some(P::KeyboardFocus::Other(true))
    }

    fn ipc_line(&mut self, id: u32, line: &str) {
        self.touched = true;
        let request = P::Request::parse(line);
        if request == Ok(P::Request::PickWindow) {
            // The answer comes with the click.
            if let Err(e) = self.pick_begin(id) {
                self.ipc_error(id, &e);
            }
            return;
        }
        if let Ok(P::Request::PickButton(Some(w))) = request {
            // (So does this one.)
            if let Err(e) = self.pick_button_begin(id, w) {
                self.ipc_error(id, &e);
            }
            return;
        }
        if request == Ok(P::Request::Wait) {
            return;
        }
        // Whoever asked waits for an answer, also when a bug gets in the way (`serve` in main.rs deals with that).
        let answer = AssertUnwindSafe(|| request.and_then(|r| self.ipc_exec(id, r)));
        let answer = catch_unwind(answer).unwrap_or_else(|bug| {
            self.ipc_error(id, "uwc ran into a bug doing this; its log says more");
            resume_unwind(bug)
        });
        let reply = match answer {
            Ok(Some(v)) => v,
            Ok(None) => serde_json::to_value(P::Ok { ok: true }).unwrap(),
            Err(error) => serde_json::to_value(P::Error { error }).unwrap(),
        };
        self.ipc_send(id, &reply);
    }

    fn event(e: P::Event) -> Result<Option<Value>, String> {
        Ok(Some(serde_json::to_value(e).expect("events serialize")))
    }

    fn ipc_exec(&mut self, id: u32, req: P::Request) -> Result<Option<Value>, String> {
        use P::Request as R;
        let window = |s: &Uwc, w: u32| s.client_index(w).ok_or_else(|| format!("no window {w}"));
        if let Some(w) = req.window() {
            window(self, w)?;
            // What is done to a window behind others in its frame is done to the frame, and shows it.
            if !matches!(req, R::GetWindow(_) | R::Close(_) | R::Urgent(..) | R::TabInto(..)) {
                self.tab_show(w);
            }
        }
        match req {
            R::State => return Ok(Some(self.ipc_state())),
            R::Minimap => return Ok(Some(self.ipc_minimap())),
            R::Dpms(name, on) => self.ipc_dpms(name.as_deref(), on)?,
            R::Mode(name, w, h, hz) => self.output_set(&name, Some((w, h, hz)), None, None, None)?,
            R::Scale(name, s) => self.output_set(&name, None, Some(s), None, None)?,
            R::Position(name, x, y) => self.output_set(&name, None, None, Some((x, y)), None)?,
            R::Mirror(name, of) => self.set_mirror(&name, of.as_deref())?,
            R::Hdr(name, on) => self.set_hdr(&name, on)?,
            R::HdrWhite(name, light) => self.set_hdr_white(&name, light)?,
            R::Vrr(name, vrr) => self.output_set(&name, None, None, None, Some(vrr))?,
            R::Subscribe => {
                if let Some(c) = self.ipc.conns.iter_mut().find(|c| c.id == id) {
                    c.subscribed = true;
                }
                // (It is told how it is now, which the others may not have been yet.)
                self.ipc.news.last = None;
                return Ok(Some(self.ipc_state()));
            }
            R::Get(None) => return Self::event(P::Event::Options { options: crate::describe::values(&self.config) }),
            R::Get(Some(name)) => {
                let value = crate::describe::values(&self.config).remove(&name).ok_or_else(|| {
                    let options = crate::describe::values(&self.config);
                    format!(
                        "unknown option `{name}`{}",
                        crate::completions::did_you_mean(&name, options.keys().map(String::as_str))
                    )
                })?;
                return Self::event(P::Event::Option { name, value });
            }
            R::Set(line) => self.ipc_set(&line)?,
            R::Rule(line) => self.ipc_rule(&line)?,
            R::PickButton(_) => drop(self.picking_button.take_if(|p| p.0 == id)),
            R::PickWindow | R::Wait => unreachable!("ipc_line does it"),
            R::Describe => {
                let config = self.config_file.path.clone();
                let options = crate::describe::all(&self.config, &crate::config::Config::under(config.as_deref()));
                return Self::event(P::Event::Described { config, options });
            }
            R::Inputs => return Self::event(P::Event::Inputs { inputs: self.backend.inputs() }),
            R::Shortcuts => {
                return Self::event(P::Event::Shortcuts { shortcuts: self.shortcut_list() });
            }
            R::Binds => {
                let binds = self.config.bind_lines.clone();
                let under = crate::config::Config::without_its_binds(self.config_file.path.as_deref()).bind_lines;
                let (lines, mod_key) = (crate::bindlist::all_lines(&binds), self.config.mod_key.name());
                return Self::event(P::Event::Binds { lines, binds, under, mod_key });
            }
            R::Timing => {
                let t = &mut self.timing;
                return Self::event(P::Event::Timing {
                    scene: t.scene.take(),
                    draw: t.draw.take(),
                    turn: t.turn.take(),
                    shown: t.shown.take(),
                    missed: std::mem::take(&mut t.missed),
                });
            }
            R::Rules => {
                return Self::event(P::Event::Rules {
                    file: self.config.rules.len(),
                    ipc: self.config_file.ipc_rules.len(),
                })
            }
            R::GetWindow(w) => {
                // A window's decoration as its rules make it right now.
                let i = window(self, w)?;
                let options = crate::options::json(crate::options::DECO, &self.deco_for(&self.clients[i]));
                return Self::event(P::Event::WindowOptions { id: w, options });
            }
            R::Bookmark { save: true, n } => self.bookmark_save(n),
            R::Bookmark { save: false, n } => {
                if !self.bookmark_goto(n) {
                    return Err(format!("bookmark {} is not set on this tag", n + 1));
                }
            }
            R::BookmarkSet { tag, n, view } => {
                let (mut v, zoom) = (Viewport::default(), if self.config.zoom { view.zoom } else { 1.0 });
                v.set_zoom_at(zoom, (0.0, 0.0));
                v.go_to((view.x, view.y));
                if let Some(m) = self.monitors.get_mut(self.cur) {
                    m.bookmarks[tag][n] = Some(v);
                    self.ipc.dirty = true;
                }
            }
            R::Fit(w, group) => {
                self.focus_client(Some(w));
                self.fit_window(w, group);
            }
            R::Zone(z) => match z {
                P::ZoneCmd::Save(name) => self.zone_save(&name)?,
                P::ZoneCmd::Goto(name) => self.zone_goto(&name)?,
                P::ZoneCmd::Remove(name) => self.zone_remove(&name)?,
                P::ZoneCmd::Set(zone) => self.zone_set(zone)?,
            },
            R::Pan(dx, dy) => self.pan_canvas(dx, dy),
            R::Layout(n) => {
                if n.is_some_and(|n| n >= self.kb.layout.2) {
                    return Err(format!("there are {} layouts (0 to {})", self.kb.layout.2, self.kb.layout.2 - 1));
                }
                self.set_layout(n);
            }
            R::Crash => {
                if std::env::var_os("UWC_DEBUG_PANIC").is_none() {
                    return Err("crash is only available with UWC_DEBUG_PANIC=1 in uwc's environment".into());
                }
                panic!("uwc msg crash");
            }
            R::Jump(q) => drop(self.jump_to(&q)?),
            R::Fling(vx, vy) => {
                self.coast.vel = (vx, vy);
                self.coast.sampled = Instant::now();
                self.pan_release();
            }
            R::SwipeBegin(n) => self.gesture_swipe_begin(n, 0),
            R::SwipeUpdate(dx, dy) => self.gesture_swipe_update(dx, dy, 0),
            R::SwipeEnd(cancelled) => self.gesture_swipe_end(cancelled, 0),
            R::PinchBegin(n) => self.gesture_pinch_begin(n, 0),
            R::PinchUpdate(dx, dy, scale) => self.gesture_pinch_update(dx, dy, scale, 0.0, 0),
            R::PinchEnd(cancelled) => self.gesture_pinch_end(cancelled, 0),
            // These can click and type into any program, which the control socket is otherwise not able to.
            R::Pen(_) | R::Touch(..) | R::Key(..) | R::Switch(..) if std::env::var_os("UWC_DEBUG_INPUT").is_none() => {
                return Err("only available with UWC_DEBUG_INPUT=1 in uwc's environment".into());
            }
            R::Key(code, down) => self.ipc_key(code, down),
            R::Switch(which, on) => self.switched(which, on),
            R::Pen(cmd) => cmd.run(self),
            R::Touch(finger, P::TouchCmd::Down(x, y)) => self.touch_down(finger, (x, y).into(), 0),
            R::Touch(finger, P::TouchCmd::Move(x, y)) => self.touch_motion(finger, (x, y).into(), 0),
            R::Touch(finger, P::TouchCmd::Up) => self.touch_up(finger, 0),
            R::PanTo(_, _, Some(z)) if !self.config.zoom && z != 1.0 => {
                return Err("zooming is off (the option `zoom`)".into())
            }
            R::PanTo(x, y, zoom) => self.with_viewport_eased(|v, _| {
                zoom.into_iter().for_each(|z| v.set_zoom_at(z, (0.0, 0.0)));
                v.go_to((x, y));
            }),
            R::Zoom(z, _) if !self.config.zoom && z != 1.0 => return Err("zooming is off (the option `zoom`)".into()),
            R::Zoom(z, at) => {
                let (sw, sh) = self.screen_size();
                let at = at.unwrap_or((sw / 2.0, sh / 2.0));
                self.with_viewport_eased(|v, _| v.set_zoom_at(z, at));
            }
            R::View(t) => self.set_tagset(1 << t),
            R::ToggleView(t) => {
                let ts = self.tagset() ^ (1 << t);
                self.set_tagset(ts);
            }
            R::Focus(w) => self.go_to(w),
            R::Summon(w) => self.summon(w),
            R::TagPicture(tag, file) => self.set_tag_picture(tag, file),
            R::Send(w, tag) => self.send_window(w, tag),
            R::Close(w) => self.close_client(w),
            R::Move(w, x, y) => {
                self.release_from_tiling(w);
                self.move_client_eased(w, x, y);
            }
            R::Resize(w, cw, ch) => {
                self.release_from_tiling(w);
                self.resize_client(w, cw, ch);
            }
            R::Tile(P::TileCmd::Set(l)) => self.tile_set(Some(l)),
            R::Tile(P::TileCmd::Once(l)) => self.tile_once(l),
            R::Tile(P::TileCmd::Off) => self.tile_set(None),
            R::Tile(P::TileCmd::Cycle) => self.tile_cycle(&[]),
            R::Tile(P::TileCmd::Ratio(r)) => self.tile_set_ratio(r),
            R::Tile(P::TileCmd::Masters(n)) => self.tile_set_masters(n),
            R::TabInto(w, other) => self.tab_into(w, other)?,
            R::TabOut(w) => self.tab_out(w, None)?,
            R::Float(w, on) => self.set_floating(w, on),
            R::Pin(w, on) => {
                let i = window(self, w)?;
                if on && self.clients[i].fullscreen {
                    return Err("a fullscreen window cannot be pinned".into());
                }
                self.set_pinned(w, on);
            }
            R::Above(w, on) => self.set_above(w, on),
            R::Minimize(w, on) => self.set_minimized(w, on),
            R::Fullscreen(w, on) => self.set_fullscreen(w, on),
            R::WindowedFullscreen(w) => self.set_windowed_fullscreen(w, true),
            R::Urgent(w, on) => self.set_urgent(w, on),
            R::Maximize(w, on) => {
                let i = window(self, w)?;
                if on && self.clients[i].fixed_size() {
                    return Err("its program allows one size only".into());
                }
                self.set_maximized(w, on);
            }
            R::WindowScale(w, s) => {
                let i = window(self, w)?;
                if self.clients[i].fullscreen {
                    return Err("a fullscreen window has no scale of its own".into());
                }
                self.set_window_scale(w, s, None);
            }
            R::Session { save: true } => self.session_save(true).map_err(|e| format!("{e:#}"))?,
            R::Session { save: false } => self.session_forget(),
            R::Overview => self.toggle_overview(),
            R::History { back } => {
                if !self.view_history(back) {
                    return Err(format!("no view to go {} to", if back { "back" } else { "forward" }));
                }
            }
            R::Home => self.with_viewport_eased(|v, _| *v = Default::default()),
            R::Action(action) => self.ipc_action(&action)?,
            R::Reload => self.reload_config()?,
            R::Quit => self.loop_signal.stop(),
        }
        Ok(None)
    }

    fn ipc_dpms(&mut self, name: Option<&str>, on: bool) -> Result<(), String> {
        let which: Vec<usize> =
            (0..self.monitors.len()).filter(|m| name.is_none_or(|n| self.monitors[*m].output.name() == n)).collect();
        if let (Some(n), []) = (name, which.as_slice()) {
            return Err(format!("no output `{n}`"));
        }
        for m in which {
            self.set_powered(m, on);
        }
        Ok(())
    }

    /// Like a reload for whoever follows config_rev, without reading the file again.
    fn ipc_set(&mut self, line: &str) -> Result<(), String> {
        self.config = self.config.set_line(line).map_err(|e| format!("{e:#}"))?;
        self.shaders.programs.clear();
        self.shaders.errors.clear();
        self.pictures_refresh();
        self.config_file.rev += 1;
        self.pointer_look.theme.configure(&self.config.cursor_theme, self.config.cursor_size);
        self.deco_commit.increment();
        self.retile_all();
        self.zoom_option();
        self.damage();
        Ok(())
    }

    /// The line is itself KDL: `rule { match app-id="mpv"; opacity 0.9 }`, or `rule clear`.
    fn ipc_rule(&mut self, line: &str) -> Result<(), String> {
        let nodes = crate::kdl::parse(line)?;
        let [n] = nodes.as_slice() else { return Err("expected one rule".into()) };
        if n.arg_str(0) == Some("clear") && n.kids.is_empty() {
            self.config_file.ipc_rules.clear();
        } else if n.args.is_empty() {
            let r = crate::rules::Rule::parse(n, &self.config.vars).map_err(|e| format!("{e:#}"))?;
            // (The same one again, from a shell that was started again: once is enough, and the last one counts.)
            self.config_file.ipc_rules.retain(|old| *old != r);
            self.config_file.ipc_rules.push(r);
        } else {
            return Err("expected `rule { ... }` or `rule clear`".into());
        }
        self.deco_commit.increment();
        self.damage();
        Ok(())
    }

    fn ipc_key(&mut self, code: u32, down: bool) {
        use smithay::backend::input::KeyState;
        if down {
            self.user_active();
        }
        let state = if down { KeyState::Pressed } else { KeyState::Released };
        // xkb codes are evdev's plus 8.
        self.key((code + 8).into(), state, self.start_time.elapsed().as_millis() as u32);
    }

    fn ipc_action(&mut self, action: &Action) -> Result<(), String> {
        match action {
            Action::NextLayout | Action::PowerOffMonitors => {}
            _ if self.is_locked() => return Err("the screen is locked".into()),
            Action::EnterMode(m) if self.config.mode(m).is_none() => return Err(format!("no mode `{m}`")),
            _ => {}
        }
        self.run_action(action);
        Ok(())
    }
}
