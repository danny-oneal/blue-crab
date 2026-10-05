use std::fmt;
use std::str::FromStr;

use btleplug::api::BDAddr;
use btleplug::platform::PeripheralId;

use super::Error;

/// A device address as accepted on the command line and reported in scan
/// results.
///
/// On Linux and Windows this is the device's MAC address
/// (`AA:BB:CC:DD:EE:FF`). CoreBluetooth does not expose MAC addresses, so on
/// macOS it is the per-host device UUID assigned by the operating system.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceAddress(String);

impl DeviceAddress {
    /// Returns the canonical string form of the address.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Reports whether `other` denotes the same address, ignoring case.
    #[must_use]
    pub fn matches(&self, other: &str) -> bool {
        self.0.eq_ignore_ascii_case(other)
    }
}

impl FromStr for DeviceAddress {
    type Err = Error;

    #[cfg(not(target_os = "macos"))]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mac = BDAddr::from_str(s).map_err(|e| Error::InvalidAddress {
            input: s.to_owned(),
            reason: e.to_string(),
        })?;
        Ok(Self(mac.to_string()))
    }

    #[cfg(target_os = "macos")]
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let id = uuid::Uuid::parse_str(s).map_err(|e| Error::InvalidAddress {
            input: s.to_owned(),
            reason: e.to_string(),
        })?;
        Ok(Self(id.to_string()))
    }
}

impl fmt::Display for DeviceAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Returns the address under which a peripheral is reported: its MAC address
/// when the platform exposes one, otherwise its platform identifier.
pub(crate) fn peripheral_address(id: &PeripheralId, mac: BDAddr) -> String {
    if mac == BDAddr::default() {
        id.to_string()
    } else {
        mac.to_string()
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn parses_and_canonicalizes_mac_addresses() {
        for input in ["aa:bb:cc:dd:ee:ff", "AA:BB:CC:DD:EE:FF", "aabbccddeeff"] {
            let addr: DeviceAddress = input.parse().expect(input);
            assert_eq!(addr.as_str(), "AA:BB:CC:DD:EE:FF");
        }
    }

    #[test]
    fn rejects_malformed_addresses() {
        for input in ["not-an-address", "AA:BB:CC:DD:EE", "", "GG:BB:CC:DD:EE:FF"] {
            let err = input.parse::<DeviceAddress>().expect_err(input);
            assert!(
                matches!(err, Error::InvalidAddress { .. }),
                "{input:?}: {err:?}"
            );
        }
    }

    #[test]
    fn matches_ignores_case() {
        let addr: DeviceAddress = "AA:BB:CC:DD:EE:FF".parse().expect("valid address");
        assert!(addr.matches("aa:bb:cc:dd:ee:ff"));
        assert!(!addr.matches("AA:BB:CC:DD:EE:00"));
    }
}
