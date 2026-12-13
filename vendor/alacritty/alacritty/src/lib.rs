//! Native display components for macOS hosts that own their window and event loop.
#![cfg(target_os = "macos")]

use config::UiConfig;
use config::monitor::ConfigMonitor;

pub mod cli;
pub mod clipboard;
pub mod config;
pub mod daemon;
pub mod display;
pub mod event;
pub mod input;
pub mod logging;
pub mod macos;
pub mod message_bar;
pub mod polling;
pub mod renderer;
pub mod scheduler;
pub mod sidebar;
pub mod string;
pub mod window_context;

pub mod gl {
    #![allow(clippy::all, unsafe_op_in_unsafe_fn)]
    include!(concat!(env!("OUT_DIR"), "/gl_bindings.rs"));
}
