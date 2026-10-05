use std::error::Error as StdError;
use std::fmt;

/// Marker that precedes the numeric ATT error code in BlueZ error messages,
/// e.g. `"Operation failed with ATT error: 0x0e"`.
const ATT_CODE_MARKER: &str = "ATT error: 0x";

/// An Attribute Protocol error code, as defined in the Bluetooth Core
/// Specification (Vol 3, Part F, §3.4.1.1) and the Core Specification
/// Supplement (Part B, common profile and service error codes).
///
/// Platform stacks surface these codes inconsistently; [`AttError::find`]
/// recovers the code from an error chain when the platform reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttError(u8);

impl AttError {
    /// Wraps a raw ATT error code.
    #[must_use]
    pub const fn new(code: u8) -> Self {
        Self(code)
    }

    /// Returns the raw ATT error code.
    #[must_use]
    pub const fn code(self) -> u8 {
        self.0
    }

    /// Returns the specification name of the error code.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self.0 {
            0x01 => "Invalid Handle",
            0x02 => "Read Not Permitted",
            0x03 => "Write Not Permitted",
            0x04 => "Invalid PDU",
            0x05 => "Insufficient Authentication",
            0x06 => "Request Not Supported",
            0x07 => "Invalid Offset",
            0x08 => "Insufficient Authorization",
            0x09 => "Prepare Queue Full",
            0x0A => "Attribute Not Found",
            0x0B => "Attribute Not Long",
            0x0C => "Encryption Key Size Too Short",
            0x0D => "Invalid Attribute Value Length",
            0x0E => "Unlikely Error",
            0x0F => "Insufficient Encryption",
            0x10 => "Unsupported Group Type",
            0x11 => "Insufficient Resources",
            0x12 => "Database Out Of Sync",
            0x13 => "Value Not Allowed",
            0x80..=0x9F => "Application Error",
            0xFC => "Write Request Rejected",
            0xFD => "CCCD Improperly Configured",
            0xFE => "Procedure Already in Progress",
            0xFF => "Out of Range",
            0xE0..=0xFB => "Common Profile Error",
            _ => "Reserved",
        }
    }

    /// Returns a one-line description of the error code.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self.0 {
            0x01 => "the attribute handle given was not valid on this server",
            0x02 => "the attribute cannot be read",
            0x03 => "the attribute cannot be written",
            0x04 => "the attribute PDU was invalid",
            0x05 => "the attribute requires authentication before it can be read or written",
            0x06 => "the server does not support the request received from the client",
            0x07 => "the offset specified was past the end of the attribute",
            0x08 => "the attribute requires authorization before it can be read or written",
            0x09 => "too many prepare writes have been queued",
            0x0A => "no attribute found within the given attribute handle range",
            0x0B => "the attribute cannot be read using the read blob request",
            0x0C => "the encryption key size used for encrypting this link is too short",
            0x0D => "the attribute value length is invalid for the operation",
            0x0E => "the request encountered an unlikely error and could not be completed",
            0x0F => "the attribute requires encryption before it can be read or written",
            0x10 => "the attribute type is not a supported grouping attribute",
            0x11 => "insufficient resources to complete the request",
            0x12 => "the server requests the client to rediscover the database",
            0x13 => "the attribute parameter value was not allowed",
            0x80..=0x9F => "application-defined error returned by the device",
            0xFC => "the write request was rejected by the device",
            0xFD => "the client characteristic configuration descriptor is improperly configured",
            0xFE => "a request cannot be serviced because an operation is already in progress",
            0xFF => "the attribute value is out of range",
            0xE0..=0xFB => "profile- or service-defined error",
            _ => "reserved for future use",
        }
    }

    /// Extracts an ATT error code from a platform error message.
    #[must_use]
    pub fn from_message(message: &str) -> Option<Self> {
        let (_, rest) = message.split_once(ATT_CODE_MARKER)?;
        let digits = rest.get(..2)?;
        u8::from_str_radix(digits, 16).ok().map(Self)
    }

    /// Searches `err` and its chain of sources for an ATT error code.
    #[must_use]
    pub fn find(err: &(dyn StdError + 'static)) -> Option<Self> {
        let mut current = Some(err);
        while let Some(e) = current {
            if let Some(att) = Self::from_message(&e.to_string()) {
                return Some(att);
            }
            current = e.source();
        }
        None
    }
}

impl fmt::Display for AttError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ATT 0x{:02x} {}: {}",
            self.0,
            self.name(),
            self.description()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("reading characteristic")]
    struct Outer(#[source] Inner);

    #[derive(Debug, thiserror::Error)]
    #[error("org.bluez.Error.Failed: Operation failed with ATT error: 0x0e")]
    struct Inner;

    #[test]
    fn from_message_extracts_code() {
        let att = AttError::from_message("Operation failed with ATT error: 0x0e");
        assert_eq!(att, Some(AttError::new(0x0e)));
    }

    #[test]
    fn from_message_ignores_unrelated_text() {
        assert_eq!(AttError::from_message("Not connected"), None);
        assert_eq!(AttError::from_message("ATT error: 0x"), None);
        assert_eq!(AttError::from_message("ATT error: 0xzz"), None);
    }

    #[test]
    fn find_walks_source_chain() {
        let err = Outer(Inner);
        assert_eq!(AttError::find(&err), Some(AttError::new(0x0e)));
    }

    #[test]
    fn display_includes_code_name_and_description() {
        let text = AttError::new(0x02).to_string();
        assert_eq!(
            text,
            "ATT 0x02 Read Not Permitted: the attribute cannot be read"
        );
    }

    #[test]
    fn names_cover_reserved_and_ranged_codes() {
        assert_eq!(AttError::new(0x85).name(), "Application Error");
        assert_eq!(AttError::new(0xE5).name(), "Common Profile Error");
        assert_eq!(AttError::new(0x50).name(), "Reserved");
    }
}
