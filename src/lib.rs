//! A Bluetooth Low Energy diagnostics toolkit.
//!
//! The `blue-crab` binary scans for advertisers, enumerates GATT services,
//! and reads, writes, or watches characteristics. This library holds its
//! implementation:
//!
//! - [`ble`] wraps the platform Bluetooth stack behind a small,
//!   cancellation-aware API.
//! - [`output`] renders results as tables or newline-delimited JSON.
//! - [`cli`] defines the command line and maps outcomes to exit codes.
//!
//! The library exists to support the binary. Its API is not covered by
//! semantic versioning and may change in any release.

pub mod ble;
pub mod cli;
pub mod output;
