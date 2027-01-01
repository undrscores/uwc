//! Pointer, gesture and drag handling. Everything the user does with an input device ends up here,
//! whichever backend it came from (keys go on to keys.rs, pens to tablet.rs, touches to touch.rs).

use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, AxisSource, ButtonState, Device, Event, GestureBeginEvent, GestureEndEvent,
        GesturePinchUpdateEvent, GestureSwipeUpdateEvent, InputBackend, InputEvent, KeyboardKeyEvent, PointerAxisEvent,
        PointerButtonEvent, PointerMotionEvent, ProximityState, SwitchState, SwitchToggleEvent, TabletToolButtonEvent,
        TabletToolProximityEvent, TabletToolTipEvent, TabletToolTipState,
    },
    input::{
        keyboard::ModifiersState,
        pointer::{
            AxisFrame, ButtonEvent, GestureHoldBeginEvent, GestureHoldEndEvent, GesturePinchBeginEvent,
            GesturePinchEndEvent, GestureSwipeBeginEvent, GestureSwipeEndEvent, MotionEvent,
        },
    },
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::{
    config::Gesture,
    config::{Action, ModKey, BTN_LEFT},
    drag::{Drag, DRAG_THRESHOLD},
    hooks::Switch,
    keys::mods_of,
    layer::Under,
    shortcuts::By,
    state::Uwc,
    tablet::{Act, Part},
};

impl Uwc {
    pub fn process_input_event<B: InputBackend>(&mut self, event: InputEvent<B>) {
        // Real user input, from whichever backend. Letting go of the key that turned the monitors off is none.
        let nothing = match &event {
            InputEvent::DeviceAdded { .. } | InputEvent::DeviceRemoved { .. } => true,
            InputEvent::Keyboard { event } => event.state() == smithay::backend::input::KeyState::Released,
            // Nor is closing the lid; opening it is.
            InputEvent::SwitchToggle { event } => event.state() == SwitchState::On,
            _ => false,
        };
        if !nothing {
            self.user_active();
        }
        if let InputEvent::PointerAxis { .. }
        | InputEvent::GestureSwipeBegin { .. }
        | InputEvent::GesturePinchBegin { .. }
        | InputEvent::GestureHoldBegin { .. } = &event
        {
            self.mouse_used(self.start_time.elapsed().as_millis() as u32);
        }
        match event {
            InputEvent::Keyboard { event } => self.key(event.key_code(), event.state(), Event::time_msec(&event)),
            InputEvent::PointerMotion { event } => {
                self.pointer_moved_by(event.delta(), event.delta_unaccel(), Event::time_msec(&event));
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let p = self.absolute(&event.device().name(), false, |size| event.position_transformed(size));
                self.pointer_moved_to(p, Event::time_msec(&event));
            }
            InputEvent::PointerButton { event } => {
                self.pointer_button(event.button_code(), event.state(), Event::time_msec(&event));
            }
            InputEvent::PointerAxis { event } => {
                let time = Event::time_msec(&event);
                let px = |axis| {
                    let notches = event.amount_v120(axis).map(|v| v / 120.0 * 15.0);
                    event.amount(axis).or(notches).unwrap_or(0.0)
                };
                if self.wheel([px(Axis::Horizontal), px(Axis::Vertical)], Some(event.source()), time) {
                    return;
                }
                let device = event.device().name();
                let factor = self.config.pointers.of(&device, event.source() == AxisSource::Finger).scroll_factor;
                let factor = factor.unwrap_or(1.0);
                let mut frame = AxisFrame::new(time).source(event.source());
                for axis in [Axis::Horizontal, Axis::Vertical] {
                    let v120 = event.amount_v120(axis).map(|v| v * factor);
                    let amount = event.amount(axis).map(|a| a * factor);
                    let amount = amount.or_else(|| v120.map(|v| v * 15.0 / 120.0)).unwrap_or(0.0);
                    if amount != 0.0 {
                        frame = frame.relative_direction(axis, event.relative_direction(axis)).value(axis, amount);
                        if let Some(v) = v120 {
                            frame = frame.v120(axis, v as i32);
                        }
                    } else if event.source() == AxisSource::Finger {
                        frame = frame.stop(axis);
                    }
                }
                let ptr = self.pointer();
                ptr.axis(self, frame);
                ptr.frame(self);
            }
            // Drawing tablets (tablet.rs).
            InputEvent::SwitchToggle { event } => {
                let which = match event.switch() {
                    Some(smithay::backend::input::Switch::Lid) => Switch::Lid,
                    Some(smithay::backend::input::Switch::TabletMode) => Switch::TabletMode,
                    _ => return,
                };
                self.switched(which, event.state() == SwitchState::On);
            }
            InputEvent::DeviceAdded { device } => self.tablet_added(&device),
            InputEvent::DeviceRemoved { device } => self.tablet_removed(&device),
            InputEvent::TabletToolProximity { event } => {
                let near = event.state() == ProximityState::In;
                self.pen_input::<B, _>(&event, if near { Act::In } else { Act::Out });
            }
            InputEvent::TabletToolAxis { event } => self.pen_input::<B, _>(&event, Act::Move),
            InputEvent::TabletToolTip { event } => {
                self.pen_input::<B, _>(&event, Act::Tip(event.tip_state() == TabletToolTipState::Down));
            }
            InputEvent::TabletToolButton { event } => {
                self.pen_input::<B, _>(
                    &event,
                    Act::Button(event.button(), event.button_state() == ButtonState::Pressed),
                );
            }
            InputEvent::TouchDown { event } => self.touch_input_down::<B>(&event),
            InputEvent::TouchMotion { event } => self.touch_input_motion::<B>(&event),
            InputEvent::TouchUp { event } => self.touch_input_up::<B>(&event),
            InputEvent::TouchCancel { .. } => self.touch_cancel(),
            // Touchpad gestures. What a gesture does is bound in `gestures { }` (by default a
            // 3-finger swipe pans the view, a 4-finger swipe focuses a neighbour, a 2-finger pinch
            // zooms); a gesture with no bind goes to the client under the pointer. libinput reports
            // 3/4-finger swipes as pinches on some trackpads (the Magic Trackpad does), so a pinch
            // whose finger count has swipe binds is treated as that swipe (Config::pinch_plan).
            InputEvent::GestureSwipeBegin { event } => {
                self.gesture_swipe_begin(event.fingers(), Event::time_msec(&event));
            }
            InputEvent::GestureSwipeUpdate { event } => {
                self.gesture_swipe_update(event.delta_x(), event.delta_y(), Event::time_msec(&event));
            }
            InputEvent::GestureSwipeEnd { event } => {
                self.gesture_swipe_end(event.cancelled(), Event::time_msec(&event));
            }
            InputEvent::GesturePinchBegin { event } => {
                self.gesture_pinch_begin(event.fingers(), Event::time_msec(&event));
            }
            InputEvent::GesturePinchUpdate { event } => self.gesture_pinch_update(
                event.delta_x(),
                event.delta_y(),
                event.scale(),
                event.rotation(),
                Event::time_msec(&event),
            ),
            InputEvent::GesturePinchEnd { event } => {
                self.gesture_pinch_end(event.cancelled(), Event::time_msec(&event));
            }
            InputEvent::GestureHoldBegin { event } => {
                let (time, fingers) = (Event::time_msec(&event), event.fingers());
                if !self.is_locked() {
                    self.pointer().gesture_hold_begin(
                        self,
                        &GestureHoldBeginEvent { serial: SERIAL_COUNTER.next_serial(), time, fingers },
                    );
                }
            }
            InputEvent::GestureHoldEnd { event } => {
                let (time, cancelled) = (Event::time_msec(&event), event.cancelled());
                if !self.is_locked() {
                    self.pointer().gesture_hold_end(
                        self,
                        &GestureHoldEndEvent { serial: SERIAL_COUNTER.next_serial(), time, cancelled },
                    );
                }
            }
            _ => {}
        }
    }

    /// A swipe with `fingers` fingers began: take it if `gestures { }` binds it, else send it to the
    /// client under the pointer. On a locked screen nothing happens; during a drag or grab the
    /// client gets it.
    pub(crate) fn gesture_swipe_begin(&mut self, fingers: u32, time: u32) {
        self.not_a_tap();
        if self.is_locked() {
            return;
        }
        if self.drag.what.is_some() || self.pointer().is_grabbed() {
            return self.forward_swipe_begin(fingers, time);
        }
        match self.config.swipe_plan(fingers) {
            Some(g) => {
                tracing::debug!("swipe begin: {fingers} fingers -> {g:?}");
                self.gesture = Some(g);
                self.coast.fling = None;
                self.coast.vel = (0.0, 0.0);
                self.coast.sampled = std::time::Instant::now();
            }
            None => self.forward_swipe_begin(fingers, time),
        }
    }

    pub(crate) fn gesture_swipe_update(&mut self, dx: f64, dy: f64, time: u32) {
        if self.is_locked() {
            self.gesture = None;
            return;
        }
        match self.gesture.take() {
            Some(Gesture::Pan) => {
                self.gesture_pan(dx, dy);
                self.gesture = Some(Gesture::Pan);
            }
            Some(Gesture::Dir { dirs, dx: ax, dy: ay }) => {
                self.gesture = Some(Gesture::Dir { dirs, dx: ax + dx, dy: ay + dy });
            }
            Some(g) => self.gesture = Some(g), // End/Zoom: nothing happens mid-gesture
            None => self.pointer().gesture_swipe_update(
                self,
                &smithay::input::pointer::GestureSwipeUpdateEvent { time, delta: (dx, dy).into() },
            ),
        }
    }

    pub(crate) fn gesture_swipe_end(&mut self, cancelled: bool, time: u32) {
        if self.gesture.is_none() {
            if !self.is_locked() {
                self.pointer().gesture_swipe_end(
                    self,
                    &GestureSwipeEndEvent { serial: SERIAL_COUNTER.next_serial(), time, cancelled },
                );
            }
            return;
        }
        if self.is_locked() {
            self.gesture = None;
            return;
        }
        self.gesture_end(cancelled);
    }

    pub(crate) fn gesture_pinch_begin(&mut self, fingers: u32, time: u32) {
        self.not_a_tap();
        if self.is_locked() {
            return;
        }
        if self.drag.what.is_some() || self.pointer().is_grabbed() {
            return self.forward_pinch_begin(fingers, time);
        }
        if fingers == 2 && self.pinch_is_the_windows() {
            return self.forward_pinch_begin(fingers, time);
        }
        // Without zoom a pinch is for the program (a browser's page), unless it can end the overview.
        let still = !self.config.zoom && self.target_viewport_of(self.cur).zoom >= 1.0;
        match self.config.pinch_plan(fingers).filter(|g| !(still && matches!(g, Gesture::Zoom { .. }))) {
            Some(g) => {
                tracing::debug!("pinch begin: {fingers} fingers -> {g:?}");
                self.gesture = Some(g);
                self.coast.fling = None;
                self.coast.vel = (0.0, 0.0);
                self.coast.sampled = std::time::Instant::now();
            }
            None => self.forward_pinch_begin(fingers, time),
        }
    }

    /// Whether the pointer is over a window that `client-pinch` gives the pinch to. In the overview windows are
    /// small pictures of themselves, and the pinch stays with the view.
    fn pinch_is_the_windows(&self) -> bool {
        if self.monitors.get(self.cur).is_some_and(|m| m.overview.is_some()) {
            return false;
        }
        matches!(
            self.under(self.cursor),
            Some(Under::Window { idx, .. }) if self.deco_for(&self.clients[idx]).client_pinch
        )
    }

    pub(crate) fn gesture_pinch_update(&mut self, dx: f64, dy: f64, scale: f64, rotation: f64, time: u32) {
        if self.is_locked() {
            self.gesture = None;
            return;
        }
        match self.gesture.take() {
            Some(Gesture::Zoom { last }) => {
                // The pinch's scale is absolute since the begin; each update zooms by what it
                // changed since the last one, and pans with the fingers' drift so the content
                // stays under them.
                if last > 0.0 && (scale / last).is_finite() {
                    self.zoom_by(scale / last);
                }
                if dx != 0.0 || dy != 0.0 {
                    self.with_viewport(|v, _| v.pan_screen(dx, dy));
                    self.refresh_pointer();
                    self.damage();
                }
                self.gesture = Some(Gesture::Zoom { last: scale });
            }
            // A swipe the device reported as a pinch: the deltas are the swipe's.
            Some(Gesture::Pan) => {
                self.gesture_pan(dx, dy);
                self.gesture = Some(Gesture::Pan);
            }
            Some(Gesture::Dir { dirs, dx: ax, dy: ay }) => {
                self.gesture = Some(Gesture::Dir { dirs, dx: ax + dx, dy: ay + dy });
            }
            Some(g) => self.gesture = Some(g),
            None => self.pointer().gesture_pinch_update(
                self,
                &smithay::input::pointer::GesturePinchUpdateEvent { time, delta: (dx, dy).into(), scale, rotation },
            ),
        }
    }

    pub(crate) fn gesture_pinch_end(&mut self, cancelled: bool, time: u32) {
        if self.gesture.is_none() {
            if !self.is_locked() {
                self.pointer().gesture_pinch_end(
                    self,
                    &GesturePinchEndEvent { serial: SERIAL_COUNTER.next_serial(), time, cancelled },
                );
            }
            return;
        }
        if self.is_locked() {
            self.gesture = None;
            return;
        }
        self.gesture_end(cancelled);
    }

    /// The fingers lifted: finish a taken gesture (coast a pan on, run a bound action), unless the
    /// gesture was cancelled.
    fn gesture_end(&mut self, cancelled: bool) {
        let Some(g) = self.gesture.take() else { return };
        if cancelled {
            return;
        }
        match g {
            Gesture::Pan => self.pan_release(),
            Gesture::Dir { dirs, dx, dy } => {
                if let Some(dir) = crate::config::swipe_direction(dx, dy, self.config.swipe_threshold) {
                    if let Some((_, action)) = dirs.iter().find(|(d, _)| *d == dir) {
                        tracing::debug!("swipe end ({dx:.1}, {dy:.1}) -> {dir:?} {action:?}");
                        self.run_action(action);
                    }
                }
            }
            Gesture::End(action) => self.run_action(&action),
            // It rarely ends exactly at 1, or on a step windows render sharp at: go there now, not when it settles.
            Gesture::Zoom { .. } => {
                self.snap_zoom(self.cur);
            }
        }
    }

    /// Pan the view by a swipe delta (scaled by `swipe-gain`), remembering the speed for a fling.
    fn gesture_pan(&mut self, dx: f64, dy: f64) {
        let g = self.config.swipe_gain;
        let (dx, dy) = (dx * g, dy * g);
        self.with_viewport(|v, _| v.pan_screen(dx, dy));
        self.pan_sample(dx, dy);
        self.refresh_pointer();
        self.damage();
    }

    fn forward_swipe_begin(&mut self, fingers: u32, time: u32) {
        self.pointer()
            .gesture_swipe_begin(self, &GestureSwipeBeginEvent { serial: SERIAL_COUNTER.next_serial(), time, fingers });
    }

    fn forward_pinch_begin(&mut self, fingers: u32, time: u32) {
        self.pointer()
            .gesture_pinch_begin(self, &GesturePinchBeginEvent { serial: SERIAL_COUNTER.next_serial(), time, fingers });
    }

    /// The pointer moved by `delta` (a mouse, or a virtual pointer); `raw` is that without acceleration.
    pub fn pointer_moved_by(&mut self, delta: Point<f64, Logical>, raw: Point<f64, Logical>, t: u32) {
        self.mouse_used(t);
        self.relative_motion(delta, raw, t);
        self.cursor_goes(self.cursor + delta, Some(self.cur), t);
    }

    /// The pointer was put at `p` (an absolute device, or a virtual pointer).
    pub fn pointer_moved_to(&mut self, p: Point<f64, Logical>, t: u32) {
        self.mouse_used(t);
        let delta = p - self.cursor;
        self.relative_motion(delta, delta, t);
        self.cursor_to(p, t);
    }

    /// The same for whatever moves the cursor there (a pen too).
    pub fn cursor_to(&mut self, p: Point<f64, Logical>, t: u32) {
        self.cursor_goes(p, None, t);
    }

    /// As far as a program that holds the pointer lets it: a locked one stays, a confined one is kept inside the window.
    fn cursor_goes(&mut self, p: Point<f64, Logical>, from: Option<usize>, t: u32) {
        match self.apply_pointer_constraint(p) {
            Some(p) => {
                self.cursor = crate::monitors::confine(&self.monitor_rects(), from, p);
                self.real_motion(t);
            }
            // The program may have heard of a relative motion.
            None => self.pointer().frame(self),
        }
    }

    pub fn mod_held(&self, m: &ModifiersState) -> bool {
        match self.config.mod_key {
            ModKey::Super => m.logo,
            ModKey::Alt => m.alt,
            ModKey::Ctrl => m.ctrl,
            ModKey::Shift => m.shift,
        }
    }

    /// Pointer moved by the user (as opposed to the scene moving under it): applies drags and sloppy focus.
    fn real_motion(&mut self, time: u32) {
        // The pointer is drawn by uwc, so moving it is a new frame.
        self.redraw = true;
        // The monitor the pointer is on is where view actions apply.
        self.cur = self.mon_at(self.cursor);
        self.pointer_motion_to(self.cursor, time);
        // A popup grab keeps the focus where it is while the pointer moves over others.
        if self.drag.what.is_none() && self.config.sloppy_focus && !self.pointer().is_grabbed() && !self.pen_holds() {
            if let Some(i) = self.under(self.cursor).and_then(|u| u.window()) {
                let id = self.clients[i].id;
                if self.focus != Some(id) {
                    // Sloppy focus does not raise or pan; it only hands over keyboard focus.
                    self.set_focus(Some(id), false);
                }
            }
        }
        self.hot_zone_check();
        self.ipc.pointer = true;
    }

    /// Send the pointer to `pos` (screen px): moves a drag, or tells the surface under it.
    pub fn pointer_motion_to(&mut self, pos: Point<f64, Logical>, time: u32) {
        // A session lock takes the pointer: it goes to the lock surface, nowhere else.
        if self.is_locked() {
            self.pen_leave(time);
            let m = self.mon_at(pos);
            let local = pos - self.origin_of(m);
            let focus = self.lock_surface_on(m).map(|s| (s.wl_surface().clone(), (0.0, 0.0).into()));
            let ptr = self.pointer();
            ptr.motion(self, focus, &MotionEvent { location: local, serial: SERIAL_COUNTER.next_serial(), time });
            ptr.frame(self);
            return;
        }
        if !self.drag.by_finger && self.drag_takes(pos) {
            return;
        }
        // Canvas windows live in canvas px; pinned and fullscreen windows and layer surfaces in screen
        // px. The location handed to the seat is in the space of whatever is under the pointer, so
        // surface-local coordinates come out right whatever the zoom.
        let m = self.mon_at(pos);
        let local = pos - self.monitors.get(m).map(|x| x.origin).unwrap_or((0.0, 0.0).into());
        let (location, focus) = match self.under(pos) {
            Some(Under::Window { surface, origin, location, .. }) => (location, Some((surface, origin))),
            Some(Under::Layer { surface, origin, .. }) => (local, Some((surface, origin))),
            Some(Under::Tab { .. }) | None => (local, None),
        };
        // A pen may be talking to the client there itself.
        let focus = if self.pen_motion(pos, location, focus.as_ref(), time) { None } else { focus };
        // While a button is down the surface it went down on goes on getting the pointer (smithay's grab sees to
        // that), and is told where it is in its own space.
        let (location, focus) = match self.buttons.held.as_ref().and_then(|h| Some((h, self.held_at(h, pos)?))) {
            Some((h, at)) => (h.origin + at, Some((h.surface.clone(), h.origin))),
            None => (location, focus),
        };
        // A persistent constraint re-activates when the pointer enters its surface again.
        if let Some((surface, _)) = &focus {
            self.pointer_constraint_entered(surface);
        }
        let ptr = self.pointer();
        ptr.motion(self, focus, &MotionEvent { location, serial: SERIAL_COUNTER.next_serial(), time });
        ptr.frame(self);
    }

    /// What is dragged goes to `pos`. False if there is nothing, or if whoever is there has to hear of it too.
    pub fn drag_takes(&mut self, pos: Point<f64, Logical>) -> bool {
        let Some(drag) = self.drag.what else { return false };
        // Moving a window refreshes the pointer, which lands here again: only the outermost
        // call applies the drag (without this, any drag-move overflowed the stack).
        if std::mem::replace(&mut self.drag.in_motion, true) {
            return true;
        }
        self.drag_motion(drag, pos);
        self.drag.in_motion = false;
        // A window that goes along with a drag-and-drop does not keep that from what is under it.
        self.carried().is_none()
    }

    fn drag_motion(&mut self, drag: Drag, pos: Point<f64, Logical>) {
        // The screen delta divided by `z`.
        let delta = |start: Point<f64, Logical>, z: f64| ((pos.x - start.x) / z, (pos.y - start.y) / z);
        // A move is in canvas px (screen px for a pinned window); a resize in the window's own px.
        let zooms = |s: &Uwc, id: u32| -> (f64, f64) {
            match s.client_index(id) {
                Some(i) => {
                    let pl = s.place_at_rest(&s.clients[i]);
                    (pl.zoom / s.clients[i].scale, pl.zoom)
                }
                None => (1.0, 1.0),
            }
        };
        match drag {
            Drag::Move { id, start, orig } => {
                // A maximized window comes loose once it is really dragged, not at the first pixel.
                let mut orig = orig;
                if let Some(i) = self.client_index(id).filter(|&i| self.clients[i].maximized.is_some()) {
                    if (pos.x - start.x).hypot(pos.y - start.y) < DRAG_THRESHOLD {
                        return;
                    }
                    let m = self.mon_at(start);
                    let local = start - self.origin_of(m);
                    let held = match self.clients[i].pin {
                        Some(_) => local,
                        None => self.viewport_of(m).screen_to_canvas((local.x, local.y)).into(),
                    };
                    orig = self.unmaximize_under(i, held);
                    self.drag.what = Some(Drag::Move { id, start, orig });
                }
                let (dx, dy) = delta(start, zooms(self, id).0);
                match self.client_index(id) {
                    Some(i) if self.clients[i].pin.is_some() => {
                        self.clients[i].pin = Some((orig.x + dx, orig.y + dy).into());
                        self.refresh_pointer();
                    }
                    _ => {
                        let (x, y, guides) = self.snap_move(id, orig.x + dx, orig.y + dy);
                        if guides != self.drag.guides.list {
                            self.drag.guides.list = guides;
                            self.deco_commit.increment();
                        }
                        self.move_client(id, x, y);
                        self.drag_group_to(id, x - orig.x, y - orig.y);
                    }
                }
            }
            Drag::Resize { id, start, orig, edges } => {
                let (dx, dy) = delta(start, zooms(self, id).1);
                self.drag_resize(id, orig, edges, dx, dy);
            }
            Drag::ResizeGroup { start, edges, zoom } => {
                let (dx, dy) = delta(start, zoom);
                self.drag_resize_group(edges, dx, dy);
            }
            Drag::TileResize { id, region, start, ratio0, zoom } => {
                self.tile_resize_to(region, id, ratio0, (pos.x - start.x) / zoom.max(1e-6));
            }
            Drag::Tab { id, start } => self.tab_drag(id, start, pos),
            Drag::Pan => {
                let (dx, dy) = (pos.x - self.drag.last.x, pos.y - self.drag.last.y);
                self.with_viewport(|v, _| v.pan_screen(dx, dy));
            }
        }
        self.drag.last = pos;
        self.damage();
    }

    /// Fullscreen windows are not dragged.
    pub fn begin_move(&mut self, i: usize) {
        let c = &self.clients[i];
        if c.fullscreen {
            return;
        }
        // A tile is lifted out of its slot; where it is dropped decides what happens (tile_drop).
        let start = self.drag_at();
        self.drag.what = Some(Drag::Move { id: c.id, start, orig: c.pin.unwrap_or(c.canvas) });
        self.drag.along = Default::default();
        self.drag.last = start;
        self.damage();
    }

    pub fn pointer_button(&mut self, button: u32, state: ButtonState, time: u32) {
        self.mouse_used(time);
        self.press_from(None, button, state, time);
    }

    /// Hand a button to whoever is there: a pen's to the client it talks to, else to the pointer.
    fn deliver_button(&mut self, pen: Option<Part>, button: u32, state: ButtonState, time: u32) {
        if pen.is_some_and(|part| self.pen_deliver(part, state, time)) {
            return;
        }
        let ptr = self.pointer();
        // A press with nothing held yet: from now on its surface has the pointer.
        let held = if state == ButtonState::Pressed && !ptr.is_grabbed() { self.hold(self.cursor) } else { None };
        ptr.button(self, &ButtonEvent { button, state, serial: SERIAL_COUNTER.next_serial(), time });
        ptr.frame(self);
        if let (Some(mut held), Some((s, origin))) = (held, ptr.grab_start_data().and_then(|d| d.focus)) {
            held.origin = origin;
            self.buttons.held = Some(held).filter(|h| h.surface == s);
        }
        if self.buttons.down.is_empty() {
            if let Some(held) = self.buttons.held.take() {
                // Let go over something else: that has the pointer now.
                if self.hold(self.cursor).is_none_or(|h| h.surface != held.surface) {
                    self.refresh_pointer();
                }
            }
        }
    }

    /// The window or view that is dragged stays where it is now. False if there is none.
    pub fn end_drag(&mut self) -> bool {
        let Some(drag) = self.drag.what.take() else { return false };
        // A tile that was carried goes where it was dropped.
        match drag {
            Drag::Move { id, .. } if self.tab_drop(id) => {}
            Drag::Move { id, .. } => self.tile_drop(id),
            Drag::Resize { id, .. } => self.end_resize(id),
            Drag::Pan | Drag::Tab { .. } | Drag::TileResize { .. } | Drag::ResizeGroup { .. } => {}
        }
        self.drag.by_finger = false;
        // The alignment lines go with the drag.
        if !std::mem::take(&mut self.drag.guides.list).is_empty() {
            self.deco_commit.increment();
            self.damage();
        }
        true
    }

    /// A button was pressed or released: a mouse's, or the `pen` part that acts as `button`.
    pub fn press_from(&mut self, pen: Option<Part>, button: u32, state: ButtonState, time: u32) {
        self.not_a_tap();
        self.buttons.down.retain(|b| *b != button);
        if state == ButtonState::Pressed {
            self.buttons.down.push(button);
        } else {
            self.shortcut_release(By::Button(button));
        }
        // A session lock takes the button: it goes to the lock surface, and nothing else happens.
        if self.is_locked() {
            if state == ButtonState::Pressed || !std::mem::take(&mut self.buttons.consumed) {
                self.deliver_button(pen, button, state, time);
            }
            return;
        }
        if self.pick_press(button, state, self.cursor) {
            self.buttons.consumed = true;
            return;
        }
        // A grab (a popup menu, a drag-and-drop) takes the button: a press outside a grabbed popup
        // dismisses it, and is not also a focus change, a drag or a pan on top of that.
        // The exception is the release that ends a drag: a client-requested move or resize runs under the
        // client's own implicit grab (its press), and it must still end the drag below.
        let ends_drag = state == ButtonState::Released && self.drag.what.is_some();
        // What a finger drags is not for the mouse to end, and there is one drag at a time.
        if (self.pointer().is_grabbed() && !ends_drag) || self.drag.by_finger {
            return self.deliver_button(pen, button, state, time);
        }
        if state == ButtonState::Pressed {
            if self.switch_click(self.cursor) || self.notice_click(self.cursor) {
                self.buttons.consumed = true;
                return;
            }
            let mods = mods_of(&self.keyboard().modifier_state());
            if self.pick_button(button, mods) {
                self.buttons.consumed = true;
                return;
            }
            let hit = self.under(self.cursor);
            let under = hit.as_ref().and_then(Under::window);
            let bind =
                self.config.mouse.iter().find(|b| b.button == button && b.mods == mods).map(|b| b.action.clone());
            match bind {
                // Over nothing, a move or resize bind falls through to the click handling below.
                // Focusing raises the window, which reorders `clients`: find it again by id.
                Some(a @ (Action::DragMove | Action::DragMoveGroup)) => {
                    if let Some(id) = under.map(|i| self.clients[i].id) {
                        self.focus_client(Some(id));
                        if let Some(i) = self.client_index(id) {
                            if a == Action::DragMoveGroup {
                                self.begin_move_group(i);
                            } else {
                                self.begin_move(i);
                            }
                        }
                        return;
                    }
                }
                Some(a @ (Action::DragResize | Action::DragResizeGroup)) => {
                    if let Some(id) = under.map(|i| self.clients[i].id) {
                        self.focus_client(Some(id));
                        if let Some(i) = self.client_index(id) {
                            if a == Action::DragResizeGroup {
                                self.begin_resize_group(i);
                            } else {
                                self.begin_resize(i, None);
                            }
                        }
                        return;
                    }
                }
                Some(Action::DragPan) => {
                    self.drag.what = Some(Drag::Pan);
                    self.drag.last = self.cursor;
                    self.damage();
                    return;
                }
                // Any other bind runs; the press is ours, so the client never sees it or its release.
                Some(other) => {
                    match other {
                        Action::GlobalShortcut { .. } | Action::SendKey { .. } => {
                            self.shortcut_press(By::Button(button), &other);
                        }
                        _ => self.run_action(&other),
                    }
                    self.buttons.consumed = true;
                    return;
                }
                None => {}
            }
            match (&hit, under) {
                // Dragging empty canvas pans it; a wallpaper (background layer) is empty canvas too.
                (None | Some(Under::Layer { background: true, .. }), None) if button == BTN_LEFT => {
                    self.drag.what = Some(Drag::Pan);
                    self.drag.last = self.cursor;
                    self.damage();
                    return;
                }
                // A click on a layer surface that takes keyboard input gives it the keyboard.
                (Some(Under::Layer { root, interactive: true, .. }), _) => self.set_layer_focus(Some(root.clone())),
                (Some(Under::Layer { .. }), _) => {}
                // A click focuses and raises, but never pans the view. It takes the keyboard back from a
                // layer surface unless that one holds it exclusively.
                (_, Some(i)) => {
                    if !self.layer_focus_is_exclusive() {
                        self.layer_focus = None;
                    }
                    if let Some(Under::Tab { tab, .. }) = hit {
                        return self.tab_press(tab, button);
                    }
                    self.focus_client(Some(self.clients[i].id));
                }
                _ => {}
            }
        } else if self.end_drag() {
            // The press that started a bind drag never reached a client, so neither does its release.
            // A client-requested drag did get its press, so it gets the release as well.
            self.refresh_pointer();
            if !std::mem::take(&mut self.drag.from_client) {
                return;
            }
        } else if std::mem::take(&mut self.buttons.consumed) {
            // The press went to a bind, so its release does not reach the client either.
            return;
        }
        self.deliver_button(pen, button, state, time);
    }
}
