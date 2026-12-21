//! Host-facing primitives shared by every `rn-apk` stage.

pub mod config;
pub mod error;
pub mod event;
pub mod fault;
pub mod paths;
pub mod process;
pub mod sandbox;

pub use error::{ErrorCategory, ErrorId, Result, RnApkError};
