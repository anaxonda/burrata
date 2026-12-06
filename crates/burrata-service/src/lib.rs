//! Command registry shared by every Burrata surface (HTTP automation, MCP,
//! CLI, later Tauri and a headless daemon).
//!
//! S0 provides the vocabulary ([`CommandSpec`], [`Scope`], [`Effects`],
//! [`CommandError`]) and the [`Registry`]. S1 fills it with the metadata of
//! the existing automation tools ([`catalog`]). There is no dispatch yet:
//! handlers still live in the app's `AutomationService::execute`.

pub mod catalog;
mod effects;
mod error;
mod registry;
mod spec;

pub use effects::{Effect, Effects};
pub use error::{CommandError, ErrorCode};
pub use registry::{Registry, RegistryError};
pub use spec::{CommandSpec, Scope, Surfaces, DEFAULT_TIMEOUT_MS};
