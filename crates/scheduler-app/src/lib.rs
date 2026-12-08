//! Headless simulation and a separate localhost adapter; scheduling stays in scheduler-core.
pub mod web;
pub mod metrics;
pub mod options;
pub mod simulation;

pub use options::*;
pub use simulation::*;
pub use scheduler_core::{Error, Result};

pub(crate) fn ensure(condition: bool, detail: impl Into<String>) -> Result<()> {
    if condition { Ok(()) } else { Err(Error(detail.into())) }
}
