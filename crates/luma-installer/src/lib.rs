//! Luma Music Windows installer support library.
//!
//! Pure Rust + Win32: no Inno Setup / NSIS / WiX / 7z dependency. Shared by
//! the `luma-setup` binary and the standalone uninstaller crate.

#![allow(dead_code)]

#[path = "sys.rs"]
pub mod sys;

#[path = "gui.rs"]
pub mod gui;

#[path = "shell.rs"]
pub mod shell;

#[path = "payload.rs"]
pub mod payload;

#[path = "engine.rs"]
pub mod engine;

#[path = "common/uninstall_core.rs"]
pub mod uninstall_core;
