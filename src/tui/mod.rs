//! Terminal UI: raw-terminal client speaking /api/* and SSE with no UI
//! framework dependency.

pub mod attach;
pub mod border;
pub mod client;
pub mod keys;
pub mod markdown;
pub mod mentions;
pub mod model;
pub mod run;
pub mod selection;
pub mod theme;
pub mod view;

pub use run::{run, Options};
