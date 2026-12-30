//! What the client hears, noted in `App`.

use wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_v1::{self, ZwpRelativePointerV1};

use super::*;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(
        _: &mut Self,
        wm: &xdg_wm_base::XdgWmBase,
        e: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for App {
    fn event(
        _: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        e: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = e {
            xdg.ack_configure(serial);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        e: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            xdg_toplevel::Event::Close => app.closed.push("close".into()),
            xdg_toplevel::Event::Configure { width, height, states } => {
                let states = states.as_chunks::<4>().0.iter().map(|s| u32::from_ne_bytes(*s));
                let was = app.fullscreen;
                app.fullscreen = states.into_iter().any(|s| s == xdg_toplevel::State::Fullscreen as u32);
                app.fullscreen_ends += (was && !app.fullscreen) as u32;
                if width > 0 && height > 0 {
                    app.asked = Some((width, height));
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
        e: ext_background_effect_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_background_effect_manager_v1::Event::Capabilities { flags } = e {
            app.bg_caps = Some(match flags {
                wayland_client::WEnum::Value(v) => v.bits(),
                wayland_client::WEnum::Unknown(v) => v,
            });
        }
    }
}

macro_rules! noop {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for App {
            fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

impl Dispatch<zwlr_layer_surface_v1::ZwlrLayerSurfaceV1, ()> for App {
    fn event(
        app: &mut Self,
        l: &zwlr_layer_surface_v1::ZwlrLayerSurfaceV1,
        e: zwlr_layer_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            zwlr_layer_surface_v1::Event::Configure { serial, width, height } => {
                l.ack_configure(serial);
                app.layer_size = Some((width, height));
            }
            zwlr_layer_surface_v1::Event::Closed => app.layers_closed += 1,
            _ => {}
        }
    }
}

impl Dispatch<xdg_activation_token_v1::XdgActivationTokenV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_activation_token_v1::XdgActivationTokenV1,
        e: xdg_activation_token_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_activation_token_v1::Event::Done { token } = e {
            app.token = Some(token);
        }
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, u32> for App {
    fn event(
        app: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        e: ext_idle_notification_v1::Event,
        label: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_idle_notification_v1::Event::Idled => app.idle_fired.push(*label),
            ext_idle_notification_v1::Event::Resumed => app.idle_resumed.push(*label),
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_session_lock_v1::ExtSessionLockV1,
        e: ext_session_lock_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_session_lock_v1::Event::Locked => app.lock_events.push("locked".into()),
            ext_session_lock_v1::Event::Finished => app.lock_events.push("finished".into()),
            _ => {}
        }
    }
}

impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, ()> for App {
    fn event(
        app: &mut Self,
        s: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1,
        e: ext_session_lock_surface_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, width, height } = e {
            s.ack_configure(serial);
            app.lock_events.push(format!("configure {width}x{height}"));
            app.lock_serial = Some(serial);
        }
    }
}

impl Dispatch<zwp_confined_pointer_v1::ZwpConfinedPointerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_confined_pointer_v1::ZwpConfinedPointerV1,
        e: zwp_confined_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_confined_pointer_v1::Event::Confined = e {
            app.constraint_events.push("confined".into());
        }
    }
}

impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        e: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            zwp_locked_pointer_v1::Event::Locked => app.constraint_events.push("locked".into()),
            zwp_locked_pointer_v1::Event::Unlocked => app.constraint_events.push("unlocked".into()),
            _ => {}
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for App {
    fn event(
        app: &mut Self,
        _: &zwp_text_input_v3::ZwpTextInputV3,
        e: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            zwp_text_input_v3::Event::Enter { .. } => app.ti_enter = true,
            zwp_text_input_v3::Event::Leave { .. } => app.ti_leave = true,
            _ => {}
        }
    }
}

impl Dispatch<xdg_popup::XdgPopup, ()> for App {
    fn event(
        app: &mut Self,
        _: &xdg_popup::XdgPopup,
        e: xdg_popup::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_popup::Event::PopupDone = e {
            app.popup_done = true;
        }
    }
}

noop!(ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1);
noop!(zwlr_layer_shell_v1::ZwlrLayerShellV1);

noop!(ZwlrVirtualPointerManagerV1, ZwlrVirtualPointerV1);

noop!(wl_output::WlOutput);
noop!(wl_seat::WlSeat);
noop!(wayland_client::protocol::wl_region::WlRegion);

impl Dispatch<wl_touch::WlTouch, ()> for App {
    fn event(app: &mut Self, _: &wl_touch::WlTouch, e: wl_touch::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        app.pen.push(match e {
            wl_touch::Event::Down { serial, id, x, y, .. } => {
                app.touch_serial = serial;
                format!("touch {id} {x},{y}")
            }
            wl_touch::Event::Motion { id, x, y, .. } => format!("move {id} {x},{y}"),
            wl_touch::Event::Up { id, .. } => format!("lift {id}"),
            _ => return,
        });
    }
}

impl Dispatch<tablet_seat::ZwpTabletSeatV2, ()> for App {
    fn event(
        app: &mut Self,
        _: &tablet_seat::ZwpTabletSeatV2,
        e: tablet_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        app.pen.push(match e {
            tablet_seat::Event::TabletAdded { .. } => "tablet".into(),
            tablet_seat::Event::ToolAdded { id } => {
                app.tools.push(id);
                "tool".into()
            }
            _ => return,
        });
    }
    wayland_client::event_created_child!(App, tablet_seat::ZwpTabletSeatV2, [
        tablet_seat::EVT_TABLET_ADDED_OPCODE => (tablet::ZwpTabletV2, ()),
        tablet_seat::EVT_TOOL_ADDED_OPCODE => (tablet_tool::ZwpTabletToolV2, ()),
    ]);
}

impl Dispatch<tablet_tool::ZwpTabletToolV2, ()> for App {
    fn event(
        app: &mut Self,
        _: &tablet_tool::ZwpTabletToolV2,
        e: tablet_tool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use tablet_tool::{ButtonState::Pressed, Event as E};
        use wayland_client::WEnum::Value as V;
        app.pen.push(match e {
            E::Type { tool_type: V(t) } => format!("type {t:?}"),
            E::HardwareSerial { hardware_serial_lo, .. } => format!("serial {hardware_serial_lo}"),
            E::Done => "done".into(),
            E::ProximityIn { .. } => "in".into(),
            E::ProximityOut => "out".into(),
            E::Down { .. } => "down".into(),
            E::Up => "up".into(),
            E::Motion { x, y } => format!("motion {x},{y}"),
            E::Pressure { pressure } => format!("pressure {pressure}"),
            E::Distance { distance } => format!("distance {distance}"),
            E::Tilt { tilt_x, tilt_y } => format!("tilt {tilt_x},{tilt_y}"),
            E::Rotation { degrees } => format!("rotation {degrees}"),
            E::Slider { position } => format!("slider {position}"),
            E::Wheel { degrees, clicks } => format!("wheel {degrees},{clicks}"),
            E::Button { button, state, .. } => {
                format!("{} {button}", if state == V(Pressed) { "press" } else { "release" })
            }
            E::Frame { .. } => "frame".into(),
            _ => return,
        });
    }
}

noop!(tablet_manager::ZwpTabletManagerV2, tablet::ZwpTabletV2);

impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_pointer::WlPointer,
        e: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_pointer::Event as E;
        let on = |s| matches!(s, wayland_client::WEnum::Value(wl_pointer::ButtonState::Pressed));
        app.pointer.push(match e {
            E::Enter { serial, surface_x, surface_y, .. } => {
                app.pointer_serial = serial;
                format!("enter {surface_x},{surface_y}")
            }
            E::Leave { .. } => "leave".into(),
            E::Motion { surface_x, surface_y, .. } => format!("motion {surface_x},{surface_y}"),
            E::Button { serial, button, state, .. } => {
                app.button_serial = serial;
                format!("{} {button:#x}", if on(state) { "press" } else { "release" })
            }
            E::Frame => {
                app.pointer_frames += 1;
                return;
            }
            _ => return,
        });
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ZwpRelativePointerV1,
        e: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = e {
            app.pointer.push(format!("by {dx},{dy}"));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        e: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wl_keyboard::Event as E;
        let down = |s| matches!(s, wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed));
        app.keys.push(match e {
            E::Enter { serial, .. } => {
                app.key_serial = serial;
                "enter".into()
            }
            E::Leave { .. } => "leave".into(),
            E::Key { key, state, .. } => format!("{} {key}", if down(state) { "down" } else { "up" }),
            E::Modifiers { mods_depressed, mods_locked, .. } => {
                app.locked_mods = mods_locked;
                format!("mods {mods_depressed:#x}")
            }
            _ => return,
        });
    }
}

noop!(export_manager::HyprlandToplevelExportManagerV1);
noop!(sc_manager::ZwlrScreencopyManagerV1);
noop!(wp_pointer_warp_v1::WpPointerWarpV1);
noop!(wp_tearing_control_manager_v1::WpTearingControlManagerV1);
noop!(wp_tearing_control_v1::WpTearingControlV1);
noop!(wl_subcompositor::WlSubcompositor);
noop!(wl_subsurface::WlSubsurface);
noop!(wl_data_device_manager::WlDataDeviceManager, wl_data_offer::WlDataOffer);
noop!(xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1, xdg_toplevel_drag_v1::XdgToplevelDragV1);

impl Dispatch<wl_data_device::WlDataDevice, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_device::WlDataDevice,
        e: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_data_device::Event::Enter { surface, .. } => app.dnd.push(format!("enter {}", surface.id())),
            wl_data_device::Event::Leave => app.dnd.push("leave".into()),
            wl_data_device::Event::Drop => app.dnd.push("drop".into()),
            _ => {}
        }
    }
    wayland_client::event_created_child!(App, wl_data_device::WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (wl_data_offer::WlDataOffer, ()),
    ]);
}

impl Dispatch<wl_data_source::WlDataSource, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_data_source::WlDataSource,
        e: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wl_data_source::Event::DndDropPerformed => app.dnd.push("dropped".into()),
            wl_data_source::Event::Cancelled => app.dnd.push("cancelled".into()),
            _ => {}
        }
    }
}

noop!(xdg_activation_v1::XdgActivationV1);
noop!(ext_idle_notifier_v1::ExtIdleNotifierV1);
noop!(wayland_protocols::ext::session_lock::v1::client::ext_session_lock_manager_v1::ExtSessionLockManagerV1);
noop!(wayland_protocols::wp::pointer_constraints::zv1::client::zwp_pointer_constraints_v1::ZwpPointerConstraintsV1);

noop!(
    wayland_protocols::wp::relative_pointer::zv1::client::zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1
);

noop!(zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1);
noop!(zwp_text_input_manager_v3::ZwpTextInputManagerV3);
noop!(zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1);
noop!(xdg_positioner::XdgPositioner);

pub mod unheard {
    //! Objects no test needs to hear from.
    use super::*;
    use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client as inhibit;
    use wayland_protocols::wp::{alpha_modifier::v1::client as alpha, viewporter::client as viewport};
    use wayland_protocols::xdg::{decoration::zv1::client as deco, toplevel_icon::v1::client as icon};
    noop!(
        alpha::wp_alpha_modifier_v1::WpAlphaModifierV1,
        alpha::wp_alpha_modifier_surface_v1::WpAlphaModifierSurfaceV1
    );
    noop!(viewport::wp_viewporter::WpViewporter, viewport::wp_viewport::WpViewport);
    noop!(inhibit::zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1);
    noop!(inhibit::zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1);
    noop!(deco::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1);
    noop!(deco::zxdg_toplevel_decoration_v1::ZxdgToplevelDecorationV1);
    noop!(icon::xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, icon::xdg_toplevel_icon_v1::XdgToplevelIconV1);
}

impl Dispatch<sc_frame::ZwlrScreencopyFrameV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &sc_frame::ZwlrScreencopyFrameV1,
        e: sc_frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            sc_frame::Event::Buffer { format, width, height, stride } => {
                app.export_buffer = Some((format.into(), width, height, stride));
            }
            sc_frame::Event::LinuxDmabuf { format, width, height } => app.linux_dmabuf.push((format, width, height)),
            sc_frame::Event::BufferDone => app.export_done = true,
            sc_frame::Event::Failed => app.export_failed = true,
            sc_frame::Event::Ready { .. } => app.export_ready = true,
            _ => {}
        }
    }
}

impl Dispatch<export_frame::HyprlandToplevelExportFrameV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &export_frame::HyprlandToplevelExportFrameV1,
        e: export_frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            export_frame::Event::Buffer { format, width, height, stride } => {
                app.export_buffer = Some((format.into(), width, height, stride));
            }
            export_frame::Event::BufferDone => app.export_done = true,
            export_frame::Event::Failed => app.export_failed = true,
            export_frame::Event::Ready { .. } => app.export_ready = true,
            _ => {}
        }
    }
}

impl Dispatch<tl_manager::ZwlrForeignToplevelManagerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &tl_manager::ZwlrForeignToplevelManagerV1,
        e: tl_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let tl_manager::Event::Toplevel { toplevel } = e {
            app.tl_info.insert(toplevel.id(), TlInfo::default());
            app.tl.push(toplevel);
        }
    }

    wayland_client::event_created_child!(App, tl_manager::ZwlrForeignToplevelManagerV1, [
        tl_manager::EVT_TOPLEVEL_OPCODE => (tl_handle::ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<tl_handle::ZwlrForeignToplevelHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        h: &tl_handle::ZwlrForeignToplevelHandleV1,
        e: tl_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let i = app.tl_info.entry(h.id()).or_default();
        match e {
            tl_handle::Event::Title { title } => i.title = title,
            tl_handle::Event::AppId { app_id } => i.app_id = app_id,
            tl_handle::Event::State { state } => {
                i.states = state.as_chunks::<4>().0.iter().map(|c| u32::from_ne_bytes(*c)).collect();
            }
            tl_handle::Event::OutputEnter { .. } => i.outputs += 1,
            tl_handle::Event::Done => i.done += 1,
            tl_handle::Event::Closed => i.closed = true,
            _ => {}
        }
    }
}

impl Dispatch<ws_manager::ExtWorkspaceManagerV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ws_manager::ExtWorkspaceManagerV1,
        e: ws_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ws_manager::Event::Workspace { workspace } => {
                app.ws_info.insert(workspace.id(), WsInfo::default());
                app.ws.push(workspace);
            }
            ws_manager::Event::Done => app.ws_done += 1,
            _ => {}
        }
    }

    wayland_client::event_created_child!(App, ws_manager::ExtWorkspaceManagerV1, [
        ws_manager::EVT_WORKSPACE_GROUP_OPCODE => (ws_group::ExtWorkspaceGroupHandleV1, ()),
        ws_manager::EVT_WORKSPACE_OPCODE => (ws_handle::ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<ws_group::ExtWorkspaceGroupHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ws_group::ExtWorkspaceGroupHandleV1,
        e: ws_group::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ws_group::Event::OutputEnter { .. } = e {
            app.ws_group_outputs += 1;
        }
    }
}

impl Dispatch<ws_handle::ExtWorkspaceHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        h: &ws_handle::ExtWorkspaceHandleV1,
        e: ws_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let info = app.ws_info.entry(h.id()).or_default();
        match e {
            ws_handle::Event::Id { id } => info.id = id,
            ws_handle::Event::Name { name } => info.name = name,
            ws_handle::Event::Coordinates { coordinates } => info.coordinates = coordinates,
            ws_handle::Event::State { state } => info.state = state.into(),
            _ => {}
        }
    }
}

noop!(wl_compositor::WlCompositor, wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer);
noop!(wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
noop!(wp_fifo_manager_v1::WpFifoManagerV1, wp_fifo_v1::WpFifoV1);
noop!(wp_commit_timing_manager_v1::WpCommitTimingManagerV1, wp_commit_timer_v1::WpCommitTimerV1);
noop!(wp_presentation::WpPresentation);
noop!(wp_security_context_manager_v1::WpSecurityContextManagerV1, wp_security_context_v1::WpSecurityContextV1);

impl Dispatch<wl_callback::WlCallback, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        app.frames_done += 1;
    }
}

impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, ()> for App {
    fn event(
        app: &mut Self,
        _: &wp_presentation_feedback::WpPresentationFeedback,
        e: wp_presentation_feedback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            wp_presentation_feedback::Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, refresh, .. } => {
                let secs = ((tv_sec_hi as u64) << 32) | tv_sec_lo as u64;
                app.presentation.push(format!("presented {secs}.{tv_nsec:09} refresh {refresh}"));
            }
            wp_presentation_feedback::Event::Discarded => app.presentation.push("discarded".into()),
            _ => {}
        }
    }
}

impl Dispatch<ext_tl_list::ExtForeignToplevelListV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_tl_list::ExtForeignToplevelListV1,
        e: ext_tl_list::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_tl_list::Event::Toplevel { toplevel } = e {
            app.ext_tl.push((toplevel, String::new(), String::new(), String::new(), false));
        }
    }

    wayland_client::event_created_child!(App, ext_tl_list::ExtForeignToplevelListV1, [
        ext_tl_list::EVT_TOPLEVEL_OPCODE => (ext_tl_handle::ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ext_tl_handle::ExtForeignToplevelHandleV1, ()> for App {
    fn event(
        app: &mut Self,
        h: &ext_tl_handle::ExtForeignToplevelHandleV1,
        e: ext_tl_handle::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(t) = app.ext_tl.iter_mut().find(|t| &t.0 == h) else { return };
        match e {
            ext_tl_handle::Event::Identifier { identifier } => t.1 = identifier,
            ext_tl_handle::Event::Title { title } => t.2 = title,
            ext_tl_handle::Event::AppId { app_id } => t.3 = app_id,
            ext_tl_handle::Event::Closed => t.4 = true,
            _ => {}
        }
    }
}

impl Dispatch<ext_tl_source_manager::ExtForeignToplevelImageCaptureSourceManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_tl_source_manager::ExtForeignToplevelImageCaptureSourceManagerV1,
        _: ext_tl_source_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_output_source_manager::ExtOutputImageCaptureSourceManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_output_source_manager::ExtOutputImageCaptureSourceManagerV1,
        _: ext_output_source_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_source::ExtImageCaptureSourceV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_source::ExtImageCaptureSourceV1,
        _: ext_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_copy_manager::ExtImageCopyCaptureManagerV1, ()> for App {
    fn event(
        _: &mut Self,
        _: &ext_copy_manager::ExtImageCopyCaptureManagerV1,
        _: ext_copy_manager::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ext_session::ExtImageCopyCaptureSessionV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_session::ExtImageCopyCaptureSessionV1,
        e: ext_session::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_session::Event::BufferSize { width, height } => app.cap_events.push(format!("size {width}x{height}")),
            ext_session::Event::ShmFormat { .. } => app.cap_events.push("shm".into()),
            ext_session::Event::DmabufDevice { device } => {
                app.cap_events.push(format!("dmabuf device {:#x}", u64::from_ne_bytes(device.try_into().unwrap())));
            }
            ext_session::Event::DmabufFormat { format, modifiers } => {
                let mods: Vec<u64> = modifiers.chunks(8).map(|m| u64::from_ne_bytes(m.try_into().unwrap())).collect();
                app.cap_events.push(format!("dmabuf {format:#x} {mods:x?}"));
            }
            ext_session::Event::Done => app.cap_events.push("done".into()),
            ext_session::Event::Stopped => app.cap_events.push("stopped".into()),
            _ => {}
        }
    }
}

impl Dispatch<ext_frame::ExtImageCopyCaptureFrameV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &ext_frame::ExtImageCopyCaptureFrameV1,
        e: ext_frame::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match e {
            ext_frame::Event::Ready => app.cap_events.push("ready".into()),
            ext_frame::Event::Failed { .. } => app.cap_events.push("failed".into()),
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(
        app: &mut Self,
        _: &wl_surface::WlSurface,
        e: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = e {
            app.buffer_scale = Some(factor);
        }
    }
}

impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for App {
    fn event(
        app: &mut Self,
        _: &wp_fractional_scale_v1::WpFractionalScaleV1,
        e: wp_fractional_scale_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e {
            app.frac = Some(scale);
        }
    }
}

noop!(shortcuts::hyprland_global_shortcuts_manager_v1::HyprlandGlobalShortcutsManagerV1);

impl Dispatch<shortcuts::hyprland_global_shortcut_v1::HyprlandGlobalShortcutV1, String> for App {
    fn event(
        app: &mut Self,
        _: &shortcuts::hyprland_global_shortcut_v1::HyprlandGlobalShortcutV1,
        e: shortcuts::hyprland_global_shortcut_v1::Event,
        id: &String,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use shortcuts::hyprland_global_shortcut_v1::Event as E;
        app.shortcuts.push(match e {
            E::Pressed { .. } => format!("+{id}"),
            E::Released { .. } => format!("-{id}"),
        });
    }
}
