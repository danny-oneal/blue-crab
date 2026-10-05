//! The `scan` command.

use std::time::Duration;

use clap::Args;
use tracing::warn;

use crate::ble::{DeviceAddress, ScanEvent};

use super::duration::parse_duration;
use super::peer::parse_address;
use super::{CliError, Context};

/// Scan for BLE advertisements
///
/// Prints each received advertisement (address, RSSI, local name,
/// manufacturer data). Repeated advertisements from the same device are
/// printed each time; that repetition is diagnostic data (RSSI over time).
/// Stop with Ctrl-C or --duration.
#[derive(Debug, Args)]
pub(super) struct ScanArgs {
    /// Stop after this long (0 = until interrupted)
    #[arg(long, value_parser = parse_duration, default_value = "0s")]
    duration: Duration,

    /// Only show devices whose local name contains this substring (case-insensitive)
    #[arg(long)]
    name: Option<String>,

    /// Only show this device address
    #[arg(long = "addr", value_name = "ADDR", value_parser = parse_address)]
    address: Option<DeviceAddress>,
}

/// Selects which advertisements are printed.
#[derive(Debug, Default)]
struct Filter {
    name: Option<String>,
    address: Option<DeviceAddress>,
}

impl Filter {
    fn new(name: Option<String>, address: Option<DeviceAddress>) -> Self {
        Self {
            name: name.map(|n| n.to_lowercase()),
            address,
        }
    }

    fn matches(&self, ev: &ScanEvent) -> bool {
        if let Some(address) = &self.address
            && !address.matches(&ev.address)
        {
            return false;
        }
        if let Some(name) = &self.name {
            let local = ev.local_name.as_deref().unwrap_or_default();
            if !local.to_lowercase().contains(name.as_str()) {
                return false;
            }
        }
        true
    }
}

pub(super) async fn run(ctx: &Context, args: ScanArgs) -> Result<(), CliError> {
    let filter = Filter::new(args.name, args.address);
    let session = ctx.session().await?;
    let mut scan = session.start_scan(&ctx.cancel);
    let mut out = ctx.writer();

    let printed = async {
        while let Some(ev) = scan.next().await {
            if filter.matches(&ev) {
                out.scan_event(&ev)?;
            }
        }
        Ok(())
    };
    let printed = if args.duration.is_zero() {
        printed.await
    } else {
        // Reaching the requested duration is a normal end of the scan.
        tokio::time::timeout(args.duration, printed)
            .await
            .unwrap_or(Ok(()))
    };

    if scan.dropped() > 0 {
        warn!(
            count = scan.dropped(),
            "advertisement events dropped (consumer too slow)"
        );
    }
    let stopped = scan.stop().await;
    printed.map_err(CliError::Output)?;
    // Cancellation (Ctrl-C or --duration elapsed) is the normal way a scan
    // ends and is not reported as an error.
    Ok(stopped?)
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    fn event(address: &str, name: Option<&str>) -> ScanEvent {
        ScanEvent {
            time: SystemTime::now(),
            address: address.to_owned(),
            address_random: false,
            rssi: -60,
            tx_power: None,
            local_name: name.map(str::to_owned),
            service_uuids: Vec::new(),
            service_data: Vec::new(),
            manufacturer_data: Vec::new(),
        }
    }

    #[test]
    fn empty_filter_matches_everything() {
        assert!(Filter::default().matches(&event("AA:BB:CC:DD:EE:FF", None)));
    }

    #[test]
    fn name_filter_is_case_insensitive_substring() {
        let filter = Filter::new(Some("Therm".to_owned()), None);
        assert!(filter.matches(&event("AA:BB:CC:DD:EE:FF", Some("my THERMOMETER"))));
        assert!(!filter.matches(&event("AA:BB:CC:DD:EE:FF", Some("scale"))));
        assert!(!filter.matches(&event("AA:BB:CC:DD:EE:FF", None)));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn address_filter_ignores_case() {
        let address = "aa:bb:cc:dd:ee:ff".parse().expect("valid address");
        let filter = Filter::new(None, Some(address));
        assert!(filter.matches(&event("AA:BB:CC:DD:EE:FF", None)));
        assert!(!filter.matches(&event("11:22:33:44:55:66", None)));
    }
}
