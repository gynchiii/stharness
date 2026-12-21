//! Session persistence: one JSON file per session, one sidecar folder for its
//! baselines, spill and undo copies, plus the attachment and paste stores.

pub mod files;
pub mod store;
pub mod uploads;

pub use files::{open_files, Files};
pub use store::*;
pub use uploads::{open_uploads, Uploads};
