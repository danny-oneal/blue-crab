use uuid::Uuid;

use super::{Error, Result};

/// The Bluetooth Base UUID (`00000000-0000-1000-8000-00805f9b34fb`), from
/// which 16-bit assigned numbers are expanded.
const BLUETOOTH_BASE_UUID: u128 = 0x0000_0000_0000_1000_8000_0080_5f9b_34fb;

/// Expands a 16-bit Bluetooth assigned number into its full 128-bit UUID.
///
/// # Examples
///
/// ```
/// let heart_rate = blue_crab::ble::uuid_from_u16(0x180d);
/// assert_eq!(heart_rate.to_string(), "0000180d-0000-1000-8000-00805f9b34fb");
/// ```
#[must_use]
pub fn uuid_from_u16(short: u16) -> Uuid {
    Uuid::from_u128(BLUETOOTH_BASE_UUID | (u128::from(short) << 96))
}

/// Parses a UUID given as a full 128-bit string or as a 16-bit short form
/// (`"180d"`, `"0x2A37"`).
///
/// # Errors
///
/// Returns [`Error::InvalidUuid`] if `input` is neither form.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), blue_crab::ble::Error> {
/// let uuid = blue_crab::ble::parse_uuid("0x2A37")?;
/// assert_eq!(uuid.to_string(), "00002a37-0000-1000-8000-00805f9b34fb");
/// # Ok(())
/// # }
/// ```
pub fn parse_uuid(input: &str) -> Result<Uuid> {
    let trimmed = input
        .strip_prefix("0x")
        .or_else(|| input.strip_prefix("0X"))
        .unwrap_or(input);

    if trimmed.len() == 4
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        && let Ok(short) = u16::from_str_radix(trimmed, 16)
    {
        return Ok(uuid_from_u16(short));
    }

    Uuid::parse_str(trimmed).map_err(|source| Error::InvalidUuid {
        input: input.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uuid_accepts_short_and_full_forms() {
        let cases = [
            ("180d", "0000180d-0000-1000-8000-00805f9b34fb"),
            ("0x2A37", "00002a37-0000-1000-8000-00805f9b34fb"),
            ("0X2a37", "00002a37-0000-1000-8000-00805f9b34fb"),
            (
                "0000180D-0000-1000-8000-00805F9B34FB",
                "0000180d-0000-1000-8000-00805f9b34fb",
            ),
        ];
        for (input, want) in cases {
            let got = parse_uuid(input).unwrap_or_else(|e| panic!("parse_uuid({input:?}): {e}"));
            assert_eq!(got.to_string(), want, "parse_uuid({input:?})");
        }
    }

    #[test]
    fn parse_uuid_rejects_malformed_input() {
        for input in ["zz", "", "+180", "0x", "180d-"] {
            let err = parse_uuid(input).expect_err(input);
            assert!(
                matches!(&err, Error::InvalidUuid { input: got, .. } if got == input),
                "parse_uuid({input:?}) returned {err:?}"
            );
        }
    }

    #[test]
    fn uuid_from_u16_uses_base_uuid() {
        assert_eq!(
            uuid_from_u16(0x2902).to_string(),
            "00002902-0000-1000-8000-00805f9b34fb"
        );
    }
}
