//! All desktop business logic for Gameplay Time Tracker.
//!
//! This crate has no dependency on Tauri ([ADR 0001]). The desktop shell wires it to the UI. See
//! docs/architecture/desktop.md for the design.
//!
//! [ADR 0001]: ../../docs/decisions/0001-in-process-desktop-core.md

pub mod assets;
pub mod backups;
pub mod cloud;
pub mod db;
pub mod db_backup;
pub mod error;
pub mod events;
pub mod games;
pub mod ids;
pub mod launcher;
pub mod legacy;
pub mod model;
pub mod secrets;
pub mod sessions;
pub mod settings;
pub mod shortcuts;
pub mod stats;
pub mod themes;
pub mod tracker;
pub mod transfer;

mod core;
mod tracking;

pub use crate::core::{Core, CoreConfig, ShutdownMode};
