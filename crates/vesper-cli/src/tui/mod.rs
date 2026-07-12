//! Terminal UI for managing config and running calls.

mod app;
pub mod edit;
mod input;
pub mod lanes;
mod screens;
mod ui;
pub mod voice_catalog;

pub use app::run;
