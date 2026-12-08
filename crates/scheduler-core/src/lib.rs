//! Data, pure Scheduler, and Execution for the production scheduler.
//!
//! No runtime, device I/O, or simulation loop lives here.
pub mod aging;
pub mod json;
pub mod decision;
pub mod domain;
pub mod execution;
pub mod scheduler;
pub mod validation;
pub mod plan;

pub use domain::*;
pub use json::parse_json;
pub use execution::*;
pub use validation::{parse_configuration, validate_configuration, validate_state};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn require(condition: bool, message: impl Into<String>) -> Result<()> {
    if condition { Ok(()) } else { Err(Error(message.into())) }
}
