//! # cast-server
//!
//! Embedded Axum HTTP + WebSocket overlay host for HABIFF CAST. Serves the
//! transparent OBS Browser Source overlays on `http://127.0.0.1:4880`,
//! streams live `BroadcastSnapshot` JSON frames, and exposes the LAN/Tailscale
//! touch director (`/touch`) protected by a generated 6-digit PIN.

pub mod hub;
pub mod server;

pub use hub::{demo_snapshot, BroadcastSnapshot, LowerThird, OverlayHub};
pub use server::{
    apply_touch_command, generate_pin, start_server, ServerConfig, ServerError, ServerHandle,
    TouchCommand, DEFAULT_BIND_ADDR, OVERLAY_NAMES,
};
