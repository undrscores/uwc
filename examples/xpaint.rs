//! A tiny X11 client for tests/nested.py: a window of one color that Xwayland shows in uwc.
//!
//!     xpaint "title" 300 200 ff3366 [DIRECTION]
//!
//! With a DIRECTION (of _NET_WM_MOVERESIZE: 0 = top left ... 7 = left), pressing a button on it asks the window
//! manager to resize it from there. A key press turns it green. It opens at 100, 100 as if the user asked for that
//! (`-geometry`), unless XPAINT_FREE is set. It reads commands from stdin:
//!
//!     maximize | unmaximize         ask for it, as an app's own button does
//!     menu X Y W H COLOR            an override-redirect window, like an X menu, at that point of the screen
//!     menu-at DX DY W H COLOR       one at that distance from the window, as toolkits compute it
//!                                   (a press on a menu leaves a white square there)
//!     close                         take the menu away
//!     where                         say in the title where the window is on the screen, as far as X knows
//!     title TITLE | urgent          change the title; ask for attention
//!     hotkey CODE                   grab that key everywhere, as a call does for push-to-talk: the title says
//!                                   whether it is `down` or `up`
//!     aim | hold                    hold the pointer in the window as a game does (`aim`: not shown, and put back in the
//!                                   middle, for looking around with it); the title says how far the mouse has moved
//!     let-go                        and no longer

use std::io::BufRead;

use x11rb::{
    connection::Connection,
    protocol::{
        xfixes::ConnectionExt as _,
        xinput::{ConnectionExt as _, EventMask as XiMask, XIEventMask},
        xproto::{
            AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt, CreateGCAux, CreateWindowAux,
            EventMask, GrabMode, ModMask, PropMode, Rectangle, Window, WindowClass,
        },
        Event,
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
    CURRENT_TIME,
};

struct App {
    conn: RustConnection,
    root: Window,
    win: Window,
}

impl App {
    fn atom(&self, name: &str) -> u32 {
        self.conn.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom
    }

    /// Where the window is on the screen, as X has it.
    fn place(&self) -> (i16, i16) {
        let at = self.conn.translate_coordinates(self.win, self.root, 0, 0).unwrap().reply().unwrap();
        (at.dst_x, at.dst_y)
    }

    fn title(&self, title: &str) {
        let (name, kind) = (AtomEnum::WM_NAME, AtomEnum::STRING);
        self.conn.change_property8(PropMode::REPLACE, self.win, name, kind, title.as_bytes()).unwrap();
        self.conn.flush().unwrap();
    }

    fn window(&self, x: i16, y: i16, w: u16, h: u16, color: &str, menu: bool) -> Window {
        let id = self.conn.generate_id().unwrap();
        // The server fills it with the color again whenever it is resized.
        let aux = CreateWindowAux::new()
            .background_pixel(u32::from_str_radix(color, 16).unwrap_or(0xff3366))
            .override_redirect(u32::from(menu))
            .event_mask(EventMask::BUTTON_PRESS | EventMask::KEY_PRESS);
        let class = WindowClass::INPUT_OUTPUT;
        self.conn.create_window(0, id, self.root, x, y, w, h, 0, class, 0, &aux).unwrap();
        id
    }

    /// A request to the window manager.
    fn ask(&self, kind: &str, data: [u32; 5]) {
        let event = ClientMessageEvent::new(32, self.win, self.atom(kind), data);
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        self.conn.send_event(false, self.root, mask, event).unwrap();
        self.conn.flush().unwrap();
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let num = |i: usize, d: u16| a.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (conn, screen) = x11rb::connect(None).expect("DISPLAY");
    let root = conn.setup().roots[screen].root;
    let mut app = App { conn, root, win: 0 };
    app.win = app.window(100, 100, num(2, 300), num(3, 200), a.get(4).map_or("ff3366", |s| s), false);
    let title = a.get(1).map_or("X", |s| s);
    let (name, class) = (AtomEnum::WM_NAME, AtomEnum::WM_CLASS);
    app.conn.change_property8(PropMode::REPLACE, app.win, name, AtomEnum::STRING, title.as_bytes()).unwrap();
    app.conn.change_property8(PropMode::REPLACE, app.win, class, AtomEnum::STRING, b"xpaint\0xpaint\0").unwrap();
    if std::env::var_os("XPAINT_FREE").is_none() {
        // USPosition, and nothing else.
        let (hints, kind) = (AtomEnum::WM_NORMAL_HINTS, AtomEnum::WM_SIZE_HINTS);
        let data: Vec<u32> = (0..18).map(|i| u32::from(i == 0)).collect();
        app.conn.change_property32(PropMode::REPLACE, app.win, hints, kind, &data).unwrap();
    }
    app.conn.map_window(app.win).unwrap();
    app.conn.flush().unwrap();

    std::thread::scope(|s| {
        s.spawn(|| {
            let mut menu = None;
            for line in std::io::stdin().lock().lines().map_while(Result::ok) {
                let w: Vec<&str> = line.split_whitespace().collect();
                match w[..] {
                    [cmd @ ("maximize" | "unmaximize")] => {
                        let (v, h) =
                            (app.atom("_NET_WM_STATE_MAXIMIZED_VERT"), app.atom("_NET_WM_STATE_MAXIMIZED_HORZ"));
                        app.ask("_NET_WM_STATE", [u32::from(cmd == "maximize"), v, h, 1, 0]);
                    }
                    ["title", title] => app.title(title),
                    ["where"] => {
                        let (x, y) = app.place();
                        app.title(&format!("at {x},{y}"));
                    }
                    ["hotkey", code] => {
                        let (code, mode) = (code.parse::<u8>().unwrap(), GrabMode::ASYNC);
                        app.conn.grab_key(false, app.root, ModMask::ANY, code, mode, mode).unwrap();
                        app.conn.flush().unwrap();
                    }
                    [how @ ("aim" | "hold")] => {
                        app.conn.xinput_xi_query_version(2, 2).unwrap().reply().unwrap();
                        app.conn.xfixes_query_version(5, 0).unwrap().reply().unwrap();
                        // (Of the master pointers, as Wine.)
                        let raw = XiMask { deviceid: 1, mask: vec![XIEventMask::RAW_MOTION] };
                        app.conn.xinput_xi_select_events(app.root, &[raw]).unwrap();
                        if how == "aim" {
                            app.conn.xfixes_hide_cursor(app.win).unwrap();
                        }
                        let (mode, what) = (GrabMode::ASYNC, EventMask::POINTER_MOTION);
                        let held = app.conn.grab_pointer(true, app.win, what, mode, mode, app.win, 0u32, CURRENT_TIME);
                        let held = held.unwrap().reply().unwrap().status;
                        if how == "aim" {
                            app.conn.warp_pointer(0u32, app.win, 0, 0, 0, 0, 150, 100).unwrap();
                        }
                        app.title(&format!("{how} {held:?}"));
                    }
                    ["let-go"] => {
                        app.conn.ungrab_pointer(CURRENT_TIME).unwrap();
                        app.conn.xfixes_show_cursor(app.win).unwrap();
                        app.conn.flush().unwrap();
                    }
                    // WM_HINTS with just the bit for urgency.
                    ["urgent"] => {
                        let (hints, data) = (AtomEnum::WM_HINTS, [256, 0, 0, 0, 0, 0, 0, 0, 0]);
                        app.conn.change_property32(PropMode::REPLACE, app.win, hints, hints, &data).unwrap();
                        app.conn.flush().unwrap();
                    }
                    [kind @ ("menu" | "menu-at"), x, y, w, h, color] => {
                        let from = if kind == "menu" { (0, 0) } else { app.place() };
                        let id = app.window(
                            from.0 + x.parse::<i16>().unwrap(),
                            from.1 + y.parse::<i16>().unwrap(),
                            w.parse().unwrap(),
                            h.parse().unwrap(),
                            color,
                            true,
                        );
                        app.conn.map_window(id).unwrap();
                        app.conn.flush().unwrap();
                        menu = Some(id);
                    }
                    ["close"] => {
                        if let Some(id) = menu.take() {
                            app.conn.destroy_window(id).unwrap();
                            app.conn.flush().unwrap();
                        }
                    }
                    _ => eprintln!("xpaint: `{line}`?"),
                }
            }
        });
        let (mut moved, mut last) = ((0.0, 0.0), 0);
        while let Ok(event) = app.conn.wait_for_event() {
            match (event, a.get(5).and_then(|s| s.parse().ok())) {
                (Event::ButtonPress(e), _) if e.event != app.win => {
                    let gc = app.conn.generate_id().unwrap();
                    app.conn.create_gc(gc, e.event, &CreateGCAux::new().foreground(0xffffff)).unwrap();
                    let at = Rectangle { x: e.event_x - 5, y: e.event_y - 5, width: 10, height: 10 };
                    app.conn.poly_fill_rectangle(e.event, gc, &[at]).unwrap();
                    app.conn.flush().unwrap();
                }
                (Event::ButtonPress(e), Some(direction)) => {
                    // The window manager takes the pointer over.
                    app.conn.ungrab_pointer(CURRENT_TIME).unwrap();
                    app.ask("_NET_WM_MOVERESIZE", [e.root_x as u32, e.root_y as u32, direction, e.detail as u32, 1]);
                }
                (Event::KeyPress(e), _) if e.event == app.root => app.title("down"),
                // (The X server says everything twice to a program that has grabbed the pointer.)
                (Event::XinputRawMotion(e), _) if e.time != last => {
                    last = e.time;
                    let has = |axis: u32| e.valuator_mask.first().is_some_and(|m| m >> axis & 1 == 1);
                    let mut by =
                        e.axisvalues_raw.iter().map(|v| f64::from(v.integral) + f64::from(v.frac) / 2f64.powi(32));
                    moved.0 += if has(0) { by.next().unwrap_or(0.0) } else { 0.0 };
                    moved.1 += if has(1) { by.next().unwrap_or(0.0) } else { 0.0 };
                    app.title(&format!("moved {:.0},{:.0}", moved.0, moved.1));
                }
                (Event::KeyRelease(_), _) => app.title("up"),
                (Event::KeyPress(_), _) => {
                    let green = ChangeWindowAttributesAux::new().background_pixel(0x20d020);
                    app.conn.change_window_attributes(app.win, &green).unwrap();
                    app.conn.clear_area(false, app.win, 0, 0, 0, 0).unwrap();
                    app.conn.flush().unwrap();
                }
                _ => {}
            }
        }
        std::process::exit(0);
    });
}
