//! Bluetooth Low Energy access layer.
//!
//! This module wraps [`btleplug`] behind a small, cancellation-aware surface
//! tailored to diagnostics: scanning, connecting by address, GATT discovery,
//! characteristic I/O, and notification streaming. It is the only module that
//! depends on `btleplug`, so upstream API changes stay contained here.
//!
//! Platform events are bridged into bounded buffers. When a consumer falls
//! behind, events are dropped and counted rather than allowed to stall the
//! platform's event delivery.

mod address;
mod att;
mod connect;
mod error;
mod gatt;
mod scan;
mod session;
mod uuid;

pub use self::address::DeviceAddress;
pub use self::att::AttError;
pub use self::error::{Error, Result};
pub use self::gatt::{
    Characteristic, GattInfo, NOTIFY_BUFFER, Notification, Notifications, Peer, ServiceInfo,
    WriteMode,
};
pub use self::scan::{ManufacturerData, SCAN_BUFFER, Scan, ScanEvent, ServiceData};
pub use self::session::Session;
pub use self::uuid::{parse_uuid, uuid_from_u16};
