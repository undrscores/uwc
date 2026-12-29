//! Drawing tablets (tablet-v2). A pen over a client that knows pens talks to it directly: pressure, tilt,
//! distance, rotation, the pen's own buttons, and its own cursor. The mouse pointer is out of that client
//! meanwhile, so nothing is told twice.
//!
//! Everywhere else a pen is a mouse: over clients that only know the mouse, on empty canvas, on a locked
//! screen, and for everything uwc does itself (binds, dragging windows, focus, hot zones). The pen moves
//! the cursor, touching down is the left button, and its buttons are right, middle and back.
//!
//! Which of the two it is is decided when nothing is pressed and then stays until everything is up: a
//! stroke that leaves its window goes on in it (held.rs), and a window being dragged is not dropped
//! over a painting program.
//!
//! A pen left lying on its tablet stays near. Using the mouse then makes the pointer a mouse again, until
//! the pen does something (`mouse_used`).
//!
//! Events come from libinput (`pen_input`) or, for tests, from the IPC command `pen`; both end in `pen`.

use smithay::{
    backend::input::{
        AbsolutePositionEvent, ButtonState, Device, DeviceCapability, Event, InputBackend, TabletToolCapabilities,
        TabletToolDescriptor, TabletToolEvent, TabletToolType,
    },
    delegate_tablet_manager,
    input::pointer::CursorImageStatus,
    reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource},
    utils::{Logical, Point, SERIAL_COUNTER},
    wayland::tablet_manager::{TabletDescriptor, TabletHandle, TabletSeatHandler, TabletSeatTrait, TabletToolHandle},
};

use crate::{
    config::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT},
    held::Held,
    state::Uwc,
};

const BTN_BACK: u32 = 0x116;
const BTN_STYLUS: u32 = 0x14b;
const BTN_STYLUS2: u32 = 0x14c;
const BTN_STYLUS3: u32 = 0x149;

type P = Point<f64, Logical>;

/// What a pen event says beside where the pen is; None = nothing new.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Axes {
    /// 0 to 1.
    pub pressure: Option<f64>,
    /// 0 to 1.
    pub distance: Option<f64>,
    /// Degrees off upright.
    pub tilt: Option<(f64, f64)>,
    /// Degrees.
    pub rotation: Option<f64>,
    /// -1 to 1.
    pub slider: Option<f64>,
    /// Degrees and clicks, since the last event.
    pub wheel: Option<(f64, i32)>,
}

impl Axes {
    fn update(&mut self, new: Axes) {
        self.pressure = new.pressure.or(self.pressure);
        self.distance = new.distance.or(self.distance);
        self.tilt = new.tilt.or(self.tilt);
        self.rotation = new.rotation.or(self.rotation);
        self.slider = new.slider.or(self.slider);
        // The wheel has no position to remember.
    }

    /// Send with the tool's next motion.
    fn queue(&self, tool: &TabletToolHandle) {
        self.pressure.into_iter().for_each(|v| tool.pressure(v.clamp(0.0, 1.0)));
        self.distance.into_iter().for_each(|v| tool.distance(v.clamp(0.0, 1.0)));
        self.tilt.into_iter().for_each(|v| tool.tilt(v));
        self.rotation.into_iter().for_each(|v| tool.rotation(v));
        self.slider.into_iter().for_each(|v| tool.slider_position(v.clamp(-1.0, 1.0)));
        self.wheel.into_iter().for_each(|(degrees, clicks)| tool.wheel(degrees, clicks));
    }
}

/// What a pen does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Act {
    /// It came near enough to be noticed.
    In,
    Out,
    Move,
    /// The tip touches down / lifts.
    Tip(bool),
    /// A button on the pen (its evdev code) is pressed / let go.
    Button(u32, bool),
}

/// The part of a pen that is pressed, for `Uwc::press_from`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Part {
    Tip,
    Button(u32),
}

impl Part {
    /// The mouse button it is where a pen is a mouse.
    fn as_mouse(self) -> u32 {
        match self {
            Part::Tip => BTN_LEFT,
            Part::Button(BTN_STYLUS) => BTN_RIGHT,
            Part::Button(BTN_STYLUS2) => BTN_MIDDLE,
            Part::Button(BTN_STYLUS3) => BTN_BACK,
            Part::Button(other) => other,
        }
    }
}

/// The pen that is near a tablet.
pub struct Pen {
    tablet_desc: TabletDescriptor,
    tool_desc: TabletToolDescriptor,
    tablet: TabletHandle,
    tool: TabletToolHandle,
    /// It was used last, not the mouse.
    active: bool,
    /// The surface it talks to, if it is over one whose client knows pens.
    on: Option<WlSurface>,
    /// What it went down on there.
    held: Option<Held>,
    /// What of it is pressed, on a client or as a mouse.
    down: Vec<Part>,
    /// Where its axes are, for the next surface it comes over.
    axes: Axes,
    /// The last surface asked about, and whether its client knows pens.
    known: Option<(WlSurface, bool)>,
}

impl Uwc {
    /// A tablet event from an input backend.
    pub fn pen_input<B: InputBackend, E: TabletToolEvent<B> + Event<B>>(&mut self, e: &E, act: Act) {
        let on = |size| AbsolutePositionEvent::position_transformed(e, size);
        let at = self.absolute(&e.device().name(), false, on);
        let tool = e.tool();
        // Coming near, all it has; after that, what changed.
        let has = |cap, changed: bool| tool.capabilities.contains(cap) && (changed || act == Act::In);
        let axes = Axes {
            pressure: has(TabletToolCapabilities::PRESSURE, e.pressure_has_changed()).then(|| e.pressure()),
            distance: has(TabletToolCapabilities::DISTANCE, e.distance_has_changed()).then(|| e.distance()),
            tilt: has(TabletToolCapabilities::TILT, e.tilt_has_changed()).then(|| e.tilt()),
            rotation: has(TabletToolCapabilities::ROTATION, e.rotation_has_changed()).then(|| e.rotation()),
            slider: has(TabletToolCapabilities::SLIDER, e.slider_has_changed()).then(|| e.slider_position()),
            wheel: e.wheel_has_changed().then(|| (e.wheel_delta(), e.wheel_delta_discrete())),
        };
        self.pen(TabletDescriptor::from(&e.device()), tool, act, Some(at), axes, e.time_msec());
    }

    /// A tablet was plugged in: clients that know pens hear of it.
    pub fn tablet_added(&mut self, d: &impl Device) {
        if d.has_capability(DeviceCapability::TabletTool) {
            let dh = self.display_handle.clone();
            self.seat.tablet_seat().add_tablet::<Uwc>(&dh, &TabletDescriptor::from(d));
        }
    }

    pub fn tablet_removed(&mut self, d: &impl Device) {
        if !d.has_capability(DeviceCapability::TabletTool) {
            return;
        }
        let desc = TabletDescriptor::from(d);
        if self.pen.as_ref().is_some_and(|p| p.tablet_desc == desc) {
            self.pen_away(self.start_time.elapsed().as_millis() as u32);
        }
        self.seat.tablet_seat().remove_tablet(&desc);
    }

    /// `tool` did something on `tablet`, at screen point `at` (None = where it was).
    pub fn pen(
        &mut self,
        tablet: TabletDescriptor,
        tool: TabletToolDescriptor,
        act: Act,
        at: Option<P>,
        axes: Axes,
        time: u32,
    ) {
        let same = self.pen.as_ref().is_some_and(|p| p.tool_desc == tool && p.tablet_desc == tablet);
        if act == Act::Out {
            if same {
                self.pen_away(time);
            }
            return;
        }
        // One pen at a time. Its first event brings it near, whatever it is (the one that said so may have
        // been missed, on another VT).
        if !same {
            self.pen_away(time);
            let (seat, dh) = (self.seat.tablet_seat(), self.display_handle.clone());
            self.pen = Some(Pen {
                tablet: seat.add_tablet::<Uwc>(&dh, &tablet),
                tool: seat.add_tool::<Uwc>(self, &dh, &tool),
                tablet_desc: tablet,
                tool_desc: tool,
                active: true,
                on: None,
                held: None,
                down: Vec::new(),
                axes: Axes::default(),
                known: None,
            });
        }
        if let Some(pen) = &mut self.pen {
            pen.active = true;
            pen.axes.update(axes);
            axes.queue(&pen.tool);
        }
        self.cursor_to(at.unwrap_or(self.cursor), time);
        match act {
            Act::Tip(down) => self.pen_press(Part::Tip, down, time),
            Act::Button(code, down) => self.pen_press(Part::Button(code), down, time),
            _ => {}
        }
    }

    fn pen_press(&mut self, part: Part, down: bool, time: u32) {
        let Some(pen) = &mut self.pen else { return };
        // A release without its press (or the other way round) means one was missed: nothing to do.
        if pen.down.contains(&part) == down {
            return;
        }
        pen.down.retain(|p| *p != part);
        if down {
            pen.down.push(part);
        }
        let state = if down { ButtonState::Pressed } else { ButtonState::Released };
        self.press_from(Some(part), part.as_mouse(), state, time);
    }

    /// The pen was taken away: whatever it held is let go, and the pointer is a mouse again.
    pub fn pen_away(&mut self, time: u32) {
        while let Some(part) = self.pen.as_ref().and_then(|p| p.down.first().copied()) {
            self.pen_press(part, false, time);
        }
        self.pen_leave(time);
        if self.pen.take().is_some() {
            self.refresh_pointer();
        }
    }

    /// The pen stops talking to the surface it is over (it stays near).
    pub fn pen_leave(&mut self, time: u32) {
        let Some(pen) = &mut self.pen else { return };
        pen.held = None;
        if pen.on.take().is_some() {
            // Whatever is still pressed went to that client; its release is for nobody else.
            self.buttons.consumed |= !pen.down.is_empty();
            pen.tool.proximity_out(time);
            // The cursor it was given goes with it.
            self.pointer_look.status = CursorImageStatus::default_named();
            self.redraw = true;
        }
    }

    /// The mouse (or touchpad) did something: it has the pointer, unless the pen is pressed.
    pub fn mouse_used(&mut self, time: u32) {
        self.cursor_used();
        if let Some(pen) = self.pen.as_mut().filter(|p| p.active && p.down.is_empty()) {
            pen.active = false;
            if pen.on.is_some() {
                self.pen_leave(time);
                self.refresh_pointer();
            }
        }
    }

    /// Whether a stroke is going on in a client.
    pub fn pen_holds(&self) -> bool {
        self.pen.as_ref().is_some_and(|p| p.held.is_some())
    }

    /// The cursor is at `pos` (screen px), over `focus`, or something moved under it. True when there is a pen
    /// that talks to the client there, so the mouse pointer must not.
    pub fn pen_motion(&mut self, pos: P, location: P, focus: Option<&(WlSurface, P)>, time: u32) -> bool {
        let Some(pen) = self.pen.as_ref().filter(|p| p.active) else { return false };
        let serial = SERIAL_COUNTER.next_serial();
        // A stroke stays where it began.
        if let Some(h) = &pen.held {
            if let Some(at) = self.held_at(h, pos) {
                pen.tool.motion(at, Some((h.surface.clone(), (0.0, 0.0).into())), &pen.tablet, serial, time);
                return true;
            }
            // Its window closed under it. The rest of the stroke is nobody's.
            self.pen_leave(time);
            return false;
        }
        // Pressed, but not on a client that knows pens: a mouse until it is let go.
        let to = focus.filter(|(s, _)| self.buttons.down.is_empty() && self.pen_known(s));
        let Some(to) = to else {
            self.pen_leave(time);
            return false;
        };
        let Some(pen) = &mut self.pen else { return false };
        pen.tool.motion(location, Some(to.clone()), &pen.tablet, serial, time);
        if pen.on.as_ref() != Some(&to.0) {
            // It only told the client that the pen came: now how it is held.
            pen.on = Some(to.0.clone());
            pen.axes.queue(&pen.tool);
            pen.tool.motion(location, Some(to.clone()), &pen.tablet, serial, time);
        }
        true
    }

    /// Whether the client of `s` can be talked to in pen: it has asked for the tablets of the seat.
    fn pen_known(&mut self, s: &WlSurface) -> bool {
        // Under another client's popup menu a press only closes the menu, as with the mouse.
        let menu = self.pointer().grab_start_data().and_then(|d| d.focus);
        if menu.is_some_and(|(m, _)| !m.id().same_client_as(&s.id())) {
            return false;
        }
        let Some(pen) = &mut self.pen else { return false };
        if let Some((_, known)) = pen.known.as_ref().filter(|(k, _)| k == s) {
            return *known;
        }
        let mut known = false;
        if let Some(client) = s.client() {
            let handle = self.display_handle.backend_handle();
            let _ = handle.with_all_objects_for(client.id(), |o| known |= o.interface().name == "zwp_tablet_seat_v2");
        }
        pen.known = Some((s.clone(), known));
        known
    }

    /// Give a press or release of the pen to the client it talks to; false if there is none (then it is a mouse
    /// button).
    pub fn pen_deliver(&mut self, part: Part, state: ButtonState, time: u32) -> bool {
        let hold = self.hold(self.cursor);
        let Some(pen) = &mut self.pen else { return false };
        let Some(on) = &pen.on else { return false };
        let serial = SERIAL_COUNTER.next_serial();
        if state == ButtonState::Pressed && pen.held.is_none() {
            pen.held = hold.filter(|h| h.surface == *on);
        }
        match (part, state) {
            (Part::Tip, ButtonState::Pressed) => pen.tool.tip_down(serial, time),
            (Part::Tip, ButtonState::Released) => pen.tool.tip_up(time),
            (Part::Button(code), _) => pen.tool.button(code, state, serial, time),
        }
        if pen.down.is_empty() {
            pen.held = None;
            // The stroke may have ended over something else.
            self.refresh_pointer();
        }
        true
    }
}

impl TabletSeatHandler for Uwc {
    fn tablet_tool_image(&mut self, tool: &TabletToolDescriptor, image: CursorImageStatus) {
        if self.pen.as_ref().is_some_and(|p| p.on.is_some() && p.tool_desc == *tool) {
            self.pointer_look.status = image;
            self.redraw = true;
        }
    }
}
delegate_tablet_manager!(Uwc);

/// The IPC command `pen`: a pretend tablet, as no test backend has a real one.
#[derive(Debug, Clone, PartialEq)]
pub struct PenCmd {
    pub act: Act,
    pub at: Option<(f64, f64)>,
    pub eraser: bool,
    pub axes: Axes,
}

impl PenCmd {
    pub const USAGE: &'static str =
        "pen in|move|down|up|press CODE|release CODE|out [at=X,Y] [eraser] [pressure=P] [distance=D] [tilt=X,Y] [rotation=R] [slider=S] [wheel=DEGREES,CLICKS]";

    pub fn parse(args: &[&str]) -> Result<PenCmd, String> {
        let usage = || format!("usage: {}", Self::USAGE);
        let nums = |s: &str| -> Result<Vec<f64>, String> {
            let all: Result<Vec<f64>, _> = s.split(',').map(str::parse).collect();
            all.ok().filter(|v| v.iter().all(|n| n.abs() <= 1e6)).ok_or_else(|| format!("`{s}` is not a number"))
        };
        let one = |s: &str| match nums(s)?[..] {
            [a] => Ok(a),
            _ => Err(usage()),
        };
        let two = |s: &str| match nums(s)?[..] {
            [a, b] => Ok((a, b)),
            _ => Err(usage()),
        };
        let (act, mut rest) = args.split_first().ok_or_else(usage)?;
        let mut code = || {
            let (c, r) = rest.split_first().ok_or_else(usage)?;
            rest = r;
            c.parse::<u32>().map_err(|_| format!("`{c}` is not a button code"))
        };
        let act = match *act {
            "in" => Act::In,
            "out" => Act::Out,
            "move" => Act::Move,
            "down" => Act::Tip(true),
            "up" => Act::Tip(false),
            "press" => Act::Button(code()?, true),
            "release" => Act::Button(code()?, false),
            _ => return Err(usage()),
        };
        let mut cmd = PenCmd { act, at: None, eraser: false, axes: Axes::default() };
        for a in rest {
            match a.split_once('=').unwrap_or((a, "")) {
                ("eraser", "") => cmd.eraser = true,
                ("at", v) => cmd.at = Some(two(v)?),
                ("pressure", v) => cmd.axes.pressure = Some(one(v)?),
                ("distance", v) => cmd.axes.distance = Some(one(v)?),
                ("tilt", v) => cmd.axes.tilt = Some(two(v)?),
                ("rotation", v) => cmd.axes.rotation = Some(one(v)?),
                ("slider", v) => cmd.axes.slider = Some(one(v)?),
                ("wheel", v) => cmd.axes.wheel = Some(two(v)?).map(|(d, c)| (d, c as i32)),
                _ => return Err(usage()),
            }
        }
        Ok(cmd)
    }

    pub fn run(self, uwc: &mut Uwc) {
        let tablet = TabletDescriptor { name: "uwc msg pen".into(), usb_id: None, syspath: None };
        let tool = TabletToolDescriptor {
            tool_type: if self.eraser { TabletToolType::Eraser } else { TabletToolType::Pen },
            hardware_serial: 1 + self.eraser as u64,
            hardware_id_wacom: 0,
            capabilities: TabletToolCapabilities::all(),
        };
        let time = uwc.start_time.elapsed().as_millis() as u32;
        uwc.pen(tablet, tool, self.act, self.at.map(Into::into), self.axes, time);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pen_commands_parse() {
        let p = |s: &str| PenCmd::parse(&s.split_whitespace().collect::<Vec<_>>());
        let c = p("move at=10,20.5 pressure=0.5 tilt=-10,5 wheel=15,1").unwrap();
        assert_eq!((c.act, c.at, c.eraser), (Act::Move, Some((10.0, 20.5)), false));
        let axes = Axes { pressure: Some(0.5), tilt: Some((-10.0, 5.0)), wheel: Some((15.0, 1)), ..Axes::default() };
        assert_eq!(c.axes, axes);
        assert_eq!(p("press 331").unwrap().act, Act::Button(331, true));
        assert_eq!(p("in eraser").unwrap(), PenCmd { act: Act::In, at: None, eraser: true, axes: Axes::default() });
        for bad in ["", "scribble", "press", "press x", "move 5", "move at=5", "move pressure=nan", "in color=red"] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_pens_axes_are_remembered_but_not_its_wheel() {
        let mut a = Axes { pressure: Some(0.1), tilt: Some((1.0, 2.0)), ..Axes::default() };
        a.update(Axes { pressure: Some(0.7), wheel: Some((15.0, 1)), ..Axes::default() });
        assert_eq!(a, Axes { pressure: Some(0.7), tilt: Some((1.0, 2.0)), ..Axes::default() });
    }
}
