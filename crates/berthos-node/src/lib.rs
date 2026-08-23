//! Isolated Linux desktop sessions via Docker, plus the private node control plane.
//!
//! The guest is Xvfb inside `berthos-linux-xfce:dev`. This crate never drives
//! the host desktop: no `--network=host`, no `/tmp/.X11-unix`, no host DISPLAY.
//! Callers must [`Session::stop`] a live session; Drop best-effort removes the
//! container and keeps the workspace volume.

mod action;
mod allowlist;
mod console;
mod db;
mod docker;
mod error;
mod guest;
mod http;
mod id;
// Not wired into `Guest` yet: the macOS path needs a driver inside the VM,
// and that needs a base image to install it into. The CLI adapter and its
// naming/argv rules are worth landing first because they are testable without
// one. Wired in the stage that adds the driver.
#[allow(dead_code)]
mod lume;
mod mac_session;
mod session;
// Mapping half only so far; the connection lands with the macOS Guest variant.
#[cfg(test)]
mod test_env;
mod tunnel;
pub mod vnc;

pub use action::{ACTION_BIN, FRAME_HEIGHT, FRAME_WIDTH};
pub use berthos_protocol::{DEFAULT_ALLOWLIST, parse_allowlist};
pub use docker::{
    DEFAULT_IMAGE, EGRESS_LABEL, EGRESS_VERSION, OBJECT_MOUNT, WORKSPACE_MOUNT, image_from_env,
    s3_volume_name, volume_name,
};
pub use error::{Error, Result};
pub use http::{serve, serve_blocking};
pub use mac_session::MacSession;
pub use session::{ExecOutput, Session, SessionManager};
pub use tunnel::TunnelKind;
