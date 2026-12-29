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
        security_context::SecurityContextState,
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
    _held: Held,
}

/// Nothing asks these anything after they are made; they are kept with the globals they stand for.
#[allow(dead_code)]
struct Held {
    decoration: XdgDecorationState,
    output: OutputManagerState,
    pointer_constraints: PointerConstraintsState,
    relative_pointer: RelativePointerManagerState,
    pointer_gestures: PointerGesturesState,
    text_input: TextInputManagerState,
    input_method: InputMethodManagerState,
    fractional_scale: FractionalScaleManagerState,
    viewporter: ViewporterState,
    presentation: PresentationState,
    fifo: FifoManagerState,
    commit_timing: CommitTimingManagerState,
    security_context: SecurityContextState,
    alpha_modifier: AlphaModifierState,
    toplevel_icon: XdgToplevelIconManager,
}

impl Globals {
    pub fn new(dh: &DisplayHandle, seat: SeatState<Uwc>) -> Globals {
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
            _held: Held {
                decoration: XdgDecorationState::new::<Uwc>(dh),
                output: OutputManagerState::new_with_xdg_output::<Uwc>(dh),
                pointer_constraints: PointerConstraintsState::new::<Uwc>(dh),
                relative_pointer: RelativePointerManagerState::new::<Uwc>(dh),
                pointer_gestures: PointerGesturesState::new::<Uwc>(dh),
                text_input: TextInputManagerState::new::<Uwc>(dh),
                input_method: InputMethodManagerState::new::<Uwc, _>(dh, |c| !sandbox::is_sandboxed(c)),
                fractional_scale: FractionalScaleManagerState::new::<Uwc>(dh),
                viewporter: ViewporterState::new::<Uwc>(dh),
                presentation: PresentationState::new::<Uwc>(dh, ClockId::Monotonic as u32),
                fifo: FifoManagerState::new::<Uwc>(dh),
                commit_timing: CommitTimingManagerState::new::<Uwc>(dh),
                security_context: sandbox::create_state(dh),
                alpha_modifier: AlphaModifierState::new::<Uwc>(dh),
                toplevel_icon: XdgToplevelIconManager::new::<Uwc>(dh),
            },
        }
    }
}
