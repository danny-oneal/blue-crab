use std::time::Duration;

use uuid::Uuid;

/// Result alias for operations in this module.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors produced by the BLE access layer.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The host has no usable Bluetooth adapter.
    #[error("no Bluetooth adapter available")]
    NoAdapter,

    /// The requested adapter does not exist.
    #[error("adapter {0:?} not found")]
    AdapterNotFound(String),

    /// The adapter exists but is powered off.
    #[error("adapter is powered off")]
    AdapterPoweredOff,

    /// A specific adapter was requested on a platform that only exposes the
    /// default adapter.
    #[error("selecting a specific adapter is only supported on linux")]
    AdapterSelectionUnsupported,

    /// A device address could not be parsed.
    #[error("parsing address {input:?}: {reason}")]
    InvalidAddress {
        /// The rejected input.
        input: String,
        /// Why the input was rejected.
        reason: String,
    },

    /// A UUID could not be parsed.
    #[error("parsing UUID {input:?}")]
    InvalidUuid {
        /// The rejected input.
        input: String,
        /// The underlying parse failure.
        #[source]
        source: uuid::Error,
    },

    /// The device did not appear before the connect timeout elapsed.
    #[error("device {address} not found within {waited:?}")]
    DeviceNotFound {
        /// The address that was searched for.
        address: String,
        /// How long the search ran.
        waited: Duration,
    },

    /// An operation gave up waiting.
    #[error("{operation} {target}: timed out")]
    Timeout {
        /// The operation that timed out, e.g. `"connecting to"`.
        operation: &'static str,
        /// The object of the operation, typically a device address.
        target: String,
    },

    /// The requested characteristic does not exist on the connected device.
    #[error("characteristic {uuid} not found on {address}")]
    CharacteristicNotFound {
        /// The characteristic that was searched for.
        uuid: Uuid,
        /// The device that was searched.
        address: String,
    },

    /// The operation was interrupted by a cancellation request.
    #[error("operation cancelled")]
    Cancelled,

    /// The platform stopped delivering advertisements while a scan was active.
    #[error("scan stopped unexpectedly")]
    ScanInterrupted,

    /// The platform Bluetooth stack reported a failure.
    #[error("{operation}")]
    Bluetooth {
        /// What was being attempted, e.g. `"reading 00002a37-..."`.
        operation: String,
        /// The platform error.
        #[source]
        source: btleplug::Error,
    },
}

impl Error {
    /// Returns a closure that wraps a platform error with a description of
    /// the operation that failed, for use with [`Result::map_err`].
    pub(crate) fn bluetooth(operation: impl Into<String>) -> impl FnOnce(btleplug::Error) -> Self {
        let operation = operation.into();
        move |source| Self::Bluetooth { operation, source }
    }
}
