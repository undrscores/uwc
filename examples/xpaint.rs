//! A tiny X11 client for tests/nested.py: a window of one color that Xwayland shows in uwc.
//!
//!     xpaint "title" 300 200 ff3366 [DIRECTION]
//!
//! With a DIRECTION (of _NET_WM_MOVERESIZE: 0 = top left ... 7 = left), pressing a button on it asks the window
//! manager to resize it from there. A key press turns it green. It reads commands from stdin:
//!
//!     maximize | unmaximize         ask for it, as an app's own button does
//!     menu X Y W H COLOR            an override-redirect window, like an X menu, at that point of the screen
//!     close                         take the menu away

use std::io::BufRead;

use x11rb::{
    connection::Connection,
    protocol::{
        xproto::{
            AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask,
            PropMode, Window, WindowClass,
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
                    ["title", title] => {
                        let (name, kind) = (AtomEnum::WM_NAME, AtomEnum::STRING);
                        app.conn.change_property8(PropMode::REPLACE, app.win, name, kind, title.as_bytes()).unwrap();
                        app.conn.flush().unwrap();
                    }
                    // WM_HINTS with just the bit for urgency.
                    ["urgent"] => {
                        let (hints, data) = (AtomEnum::WM_HINTS, [256, 0, 0, 0, 0, 0, 0, 0, 0]);
                        app.conn.change_property32(PropMode::REPLACE, app.win, hints, hints, &data).unwrap();
                        app.conn.flush().unwrap();
                    }
                    ["menu", x, y, w, h, color] => {
                        let id = app.window(
                            x.parse().unwrap(),
                            y.parse().unwrap(),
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
        while let Ok(event) = app.conn.wait_for_event() {
            match (event, a.get(5).and_then(|s| s.parse().ok())) {
                (Event::ButtonPress(e), Some(direction)) => {
                    // The window manager takes the pointer over.
                    app.conn.ungrab_pointer(CURRENT_TIME).unwrap();
                    app.ask("_NET_WM_MOVERESIZE", [e.root_x as u32, e.root_y as u32, direction, e.detail as u32, 1]);
                }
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
