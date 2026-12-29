//! smithay's state for the protocols it speaks for us. Protocols uwc speaks itself keep theirs in their own module.

use smithay::{
    input::SeatState,
    reexports::{rustix::time::ClockId, wayland_server::DisplayHandle},
    wayland::{
        alpha_modifier::AlphaModifierState,
        commit_timing::CommitTimingManagerState,
        compositor::CompositorState,
        fifo::FifoManagerState,
        fractional_scale::FractionalScaleManagerState,
        input_method::InputMethodManagerState,
        output::OutputManagerState,
        pointer_constraints::PointerConstraintsState,
        pointer_gestures::PointerGesturesState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        selection::{data_device::DataDeviceState, primary_selection::PrimarySelectionState},
        shell::{
            wlr_layer::WlrLayerShellState,
            xdg::{decoration::XdgDecorationState, XdgShellState},
        },
        shm::ShmState,
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        xdg_activation::XdgActivationState,
        xdg_toplevel_icon::XdgToplevelIconManager,
        xwayland_shell::XWaylandShellState,
    },
};

use crate::{sandbox, state::Uwc};

pub struct Globals {
    pub compositor: CompositorState,
    pub xdg_shell: XdgShellState,
    pub shm: ShmState,
    pub seat: SeatState<Uwc>,
    pub data_device: DataDeviceState,
    pub primary_selection: PrimarySelectionState,
    pub layer_shell: WlrLayerShellState,
    /// xdg-activation-v1 (apps asking for focus).
    pub activation: XdgActivationState,
    /// xwayland-shell-v1, so X11 windows can associate a wl_surface.
    pub xwayland_shell: XWaylandShellState,
}

impl Globals {
    pub fn new(dh: &DisplayHandle, seat: SeatState<Uwc>) -> Globals {
        // Nothing has to be asked of these again; what they announce stays.
        XdgDecorationState::new::<Uwc>(dh);
        OutputManagerState::new_with_xdg_output::<Uwc>(dh);
        PointerConstraintsState::new::<Uwc>(dh);
        RelativePointerManagerState::new::<Uwc>(dh);
        PointerGesturesState::new::<Uwc>(dh);
        TextInputManagerState::new::<Uwc>(dh);
        InputMethodManagerState::new::<Uwc, _>(dh, |c| !sandbox::is_sandboxed(c));
        FractionalScaleManagerState::new::<Uwc>(dh);
        ViewporterState::new::<Uwc>(dh);
        PresentationState::new::<Uwc>(dh, ClockId::Monotonic as u32);
        FifoManagerState::new::<Uwc>(dh);
        CommitTimingManagerState::new::<Uwc>(dh);
        sandbox::create_state(dh);
        AlphaModifierState::new::<Uwc>(dh);
        XdgToplevelIconManager::new::<Uwc>(dh);
        Globals {
            compositor: CompositorState::new_v6::<Uwc>(dh),
            xdg_shell: XdgShellState::new::<Uwc>(dh),
            shm: ShmState::new::<Uwc>(dh, vec![]),
            seat,
            data_device: DataDeviceState::new::<Uwc>(dh),
            primary_selection: PrimarySelectionState::new::<Uwc>(dh),
            layer_shell: WlrLayerShellState::new_with_filter::<Uwc, _>(dh, |c| !sandbox::is_sandboxed(c)),
            activation: XdgActivationState::new::<Uwc>(dh),
            xwayland_shell: XWaylandShellState::new::<Uwc>(dh),
        }
    }
}
