//! The stand-in for the Windows driver on other systems.

use std::time::Duration;

use super::{AppDriver, UiaSelector};
use crate::DriverError;

/// Non-Windows stub: constructing it works (so cross-platform code paths
/// are testable), every operation reports the platform gap.
#[derive(Debug, Default)]
pub struct UiaAppDriver {
    _private: (),
}

impl UiaAppDriver {
    pub fn new() -> Result<Self, DriverError> {
        Ok(Self::default())
    }
}

impl AppDriver for UiaAppDriver {
    fn launch(
        &mut self,
        _command: &str,
        _window_name: &str,
        _timeout: Duration,
    ) -> Result<(), DriverError> {
        Err(DriverError::UnsupportedPlatform)
    }

    fn element_exists(&mut self, _selector: &UiaSelector) -> Result<bool, DriverError> {
        Err(DriverError::UnsupportedPlatform)
    }

    fn invoke(&mut self, _selector: &UiaSelector) -> Result<(), DriverError> {
        Err(DriverError::UnsupportedPlatform)
    }

    fn read_text(&mut self, _selector: &UiaSelector) -> Result<String, DriverError> {
        Err(DriverError::UnsupportedPlatform)
    }

    fn type_text(&mut self, _selector: &UiaSelector, _text: &str) -> Result<(), DriverError> {
        Err(DriverError::UnsupportedPlatform)
    }

    fn type_focused(&mut self, _text: &str) -> Result<(), DriverError> {
        Err(DriverError::UnsupportedPlatform)
    }

    fn screen_size(&mut self) -> Result<(u32, u32), DriverError> {
        Err(DriverError::UnsupportedPlatform)
    }
}

// These tests live in `tests/unit/app/stub_impl.rs`. They are still this module's child,
// so they reach its private items through `super`.
#[cfg(test)]
#[path = "../../tests/unit/app/stub_impl.rs"]
mod tests;
