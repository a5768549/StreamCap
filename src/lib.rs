//! StreamCap's native application core. The desktop and command-line entry points share this state.
mod api;
pub mod captions;
pub mod config;
pub mod danmu;
pub mod desktop;
pub mod hooks;
pub mod library;
mod monitor;
pub mod platform;
pub mod relay;
pub mod render;
mod tail;
pub use api::App;
pub mod entry;
