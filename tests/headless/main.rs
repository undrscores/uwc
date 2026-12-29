//! End-to-end tests: run `uwc --headless`, connect real Wayland clients, drive it over the IPC socket
//! and read its state back, the same way uwm's Python suites do.

mod capture;
mod client;
mod color;
mod config;
mod drag;
mod events;
mod frames;
mod ipc;
mod keys;
mod layers;
mod lights;
mod lock;
mod monitors;
mod outputs;
mod pointer;
mod robust;
mod rules;
mod server;
mod session;
mod shell;
mod tiling;
mod view;
mod windows;

use hyprland::{
    hyprland_toplevel_export_frame_v1 as export_frame, hyprland_toplevel_export_manager_v1 as export_manager,
};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    os::{fd::AsFd, unix::net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use wayland_client::protocol::{wl_data_device, wl_data_device_manager, wl_data_offer, wl_data_source};
use wayland_client::{
    globals::GlobalList,
    globals::{registry_queue_init, GlobalListContents},
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
        wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface, wl_touch,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1,
};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1 as ext_tl_handle, ext_foreign_toplevel_list_v1 as ext_tl_list,
};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1 as ext_tl_source_manager,
    ext_image_capture_source_v1 as ext_source, ext_output_image_capture_source_manager_v1 as ext_output_source_manager,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as ext_frame, ext_image_copy_capture_manager_v1 as ext_copy_manager,
    ext_image_copy_capture_session_v1 as ext_session,
};
use wayland_protocols::ext::session_lock::v1::client::{ext_session_lock_surface_v1, ext_session_lock_v1};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1 as ws_group, ext_workspace_handle_v1 as ws_handle,
    ext_workspace_manager_v1 as ws_manager,
};
use wayland_protocols::wp::pointer_warp::v1::client::wp_pointer_warp_v1;
use wayland_protocols::wp::tablet::zv2::client::{
    zwp_tablet_manager_v2 as tablet_manager, zwp_tablet_seat_v2 as tablet_seat, zwp_tablet_tool_v2 as tablet_tool,
    zwp_tablet_v2 as tablet,
};
use wayland_protocols::wp::tearing_control::v1::client::{wp_tearing_control_manager_v1, wp_tearing_control_v1};
use wayland_protocols::wp::{
    commit_timing::v1::client::{wp_commit_timer_v1, wp_commit_timing_manager_v1},
    fifo::v1::client::{wp_fifo_manager_v1, wp_fifo_v1},
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1},
    idle_inhibit::zv1::client::{zwp_idle_inhibit_manager_v1, zwp_idle_inhibitor_v1},
    pointer_constraints::zv1::client::{zwp_confined_pointer_v1, zwp_locked_pointer_v1},
    presentation_time::client::{wp_presentation, wp_presentation_feedback},
    security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1},
    text_input::zv3::client::{zwp_text_input_manager_v3, zwp_text_input_v3},
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};
use wayland_protocols::xdg::toplevel_drag::v1::client::{xdg_toplevel_drag_manager_v1, xdg_toplevel_drag_v1};
use wayland_protocols::xdg::{
    activation::v1::client::{xdg_activation_token_v1, xdg_activation_v1},
    shell::client::{xdg_popup, xdg_positioner},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1 as tl_handle, zwlr_foreign_toplevel_manager_v1 as tl_manager,
};
use wayland_protocols_wlr::layer_shell::v1::client::{zwlr_layer_shell_v1, zwlr_layer_surface_v1};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1 as sc_frame, zwlr_screencopy_manager_v1 as sc_manager,
};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

use client::*;
use lights::Lights;
use outputs::{Arranger, Want};
use server::*;
use tiling::{tiling_pointer_config, tiling_uwc};
