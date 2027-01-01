//! PermiTux's engine: everything except windows and the final `exec`.
//!
//! The flow of a launch is `discovery` (what is this app?) + `store` (what did
//! the user decide?) + `overrides` (what is different this once?) + `caps`
//! (what can this machine enforce?) -> `plan` (the exact command to run).

pub mod apparmor;
pub mod appimage;
pub mod caps;
pub mod desktop_entry;
pub mod discovery;
pub mod flatpak;
pub mod folders;
pub mod gpu;
pub mod integration;
pub mod kernel;
pub mod overrides;
pub mod paths;
pub mod plan;
pub mod policy;
pub mod running;
pub mod sandbox;
pub mod store;
pub mod support;
