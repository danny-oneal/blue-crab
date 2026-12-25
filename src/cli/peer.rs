//! Commands that operate on a connected device.

use clap::Args;
use tracing::{info, warn};
use uuid::Uuid;

use crate::ble::{self, DeviceAddress, WriteMode};

use super::{CliError, Context, Report};

/// Connect to a device and enumerate its GATT services and characteristics
#[derive(Debug, Args)]
pub(super) struct InfoArgs {
    /// Device address
    #[arg(value_name = "ADDR", value_parser = parse_address)]
    address: DeviceAddress,
}

/// Read a characteristic value
#[derive(Debug, Args)]
pub(super) struct ReadArgs {
    /// Device address
    #[arg(value_name = "ADDR", value_parser = parse_address)]
    address: DeviceAddress,

    /// Characteristic UUID (128-bit, or 16-bit short form such as 2a37)
    #[arg(value_name = "CHARACTERISTIC_UUID", value_parser = parse_characteristic)]
    characteristic: Uuid,
}

/// Write a characteristic value
///
/// The value is given as hex bytes, optionally separated or prefixed:
/// "01ff", "0x01 0xff", and "01:ff" are equivalent. Each separated group
/// must be whole bytes, so "0x1 0xff" is rejected.
#[derive(Debug, Args)]
pub(super) struct WriteArgs {
    /// Device address
    #[arg(value_name = "ADDR", value_parser = parse_address)]
    address: DeviceAddress,

    /// Characteristic UUID (128-bit, or 16-bit short form such as 2a37)
    #[arg(value_name = "CHARACTERISTIC_UUID", value_parser = parse_characteristic)]
    characteristic: Uuid,

    /// Value to write, as hex bytes
    #[arg(value_name = "HEX_BYTES", value_parser = parse_hex_bytes)]
    value: HexBytes,

    /// Use write-without-response
    #[arg(long)]
    no_response: bool,
}

/// Subscribe to characteristic notifications and stream them
#[derive(Debug, Args)]
pub(super) struct WatchArgs {
    /// Device address
    #[arg(value_name = "ADDR", value_parser = parse_address)]
    address: DeviceAddress,

    /// Characteristic UUID (128-bit, or 16-bit short form such as 2a37)
    #[arg(value_name = "CHARACTERISTIC_UUID", value_parser = parse_characteristic)]
    characteristic: Uuid,
}

/// Raw bytes parsed from a hex string argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct HexBytes(Vec<u8>);

pub(super) async fn info(ctx: &Context, args: InfoArgs) -> Result<(), CliError> {
    ctx.with_peer(&args.address, async |peer| {
        let gatt = ctx.until_cancelled(peer.discover_all()).await?;
        ctx.writer()
            .gatt(peer.address(), &gatt)
            .map_err(CliError::Output)
    })
    .await
}

pub(super) async fn read(ctx: &Context, args: ReadArgs) -> Result<(), CliError> {
    ctx.with_peer(&args.address, async |peer| {
        let data = ctx
            .until_cancelled(async {
                let characteristic = peer.find_characteristic(args.characteristic).await?;
                peer.read(&characteristic).await
            })
            .await?;
        ctx.writer()
            .value(peer.address(), args.characteristic, &data)
            .map_err(CliError::Output)
    })
    .await
}

pub(super) async fn write(ctx: &Context, args: WriteArgs) -> Result<(), CliError> {
    let mode = if args.no_response {
        WriteMode::WithoutResponse
    } else {
        WriteMode::WithResponse
    };
    let data = args.value.0;

    ctx.with_peer(&args.address, async |peer| {
        ctx.until_cancelled(async {
            let characteristic = peer.find_characteristic(args.characteristic).await?;
            peer.write(&characteristic, &data, mode).await
        })
        .await?;
        info!(bytes = data.len(), characteristic = %args.characteristic, "wrote value");
        Ok(())
    })
    .await
}

pub(super) async fn watch(ctx: &Context, args: WatchArgs) -> Result<(), CliError> {
    ctx.with_peer(&args.address, async |peer| {
        let characteristic = ctx
            .until_cancelled(peer.find_characteristic(args.characteristic))
            .await?;
        let mut notifications = ctx
            .until_cancelled(peer.subscribe(&characteristic, &ctx.cancel))
            .await?;
        info!(characteristic = %args.characteristic, "watching characteristic; stop with Ctrl-C");

        let mut out = ctx.writer();
        while let Some(n) = notifications.next().await {
            out.notification(peer.address(), args.characteristic, &n)
                .map_err(CliError::Output)?;
        }
        if notifications.dropped() > 0 {
            warn!(
                count = notifications.dropped(),
                "notifications dropped (consumer too slow)"
            );
        }
        // Cancellation is the normal way to stop watching.
        Ok(())
    })
    .await
}

pub(super) fn parse_address(input: &str) -> Result<DeviceAddress, String> {
    input
        .parse()
        .map_err(|e: ble::Error| Report(&e).to_string())
}

fn parse_characteristic(input: &str) -> Result<Uuid, String> {
    ble::parse_uuid(input).map_err(|e| Report(&e).to_string())
}

fn parse_hex_bytes(input: &str) -> Result<HexBytes, String> {
    if input.is_empty() {
        return Ok(HexBytes(Vec::new()));
    }

    let mut bytes = Vec::new();
    for group in input.split([' ', ':', '-']).filter(|g| !g.is_empty()) {
        let digits = group
            .strip_prefix("0x")
            .or_else(|| group.strip_prefix("0X"))
            .unwrap_or(group);
        if digits.is_empty() {
            return Err(format!("parsing hex value: {group:?}: no digits"));
        }
        let decoded =
            hex::decode(digits).map_err(|e| format!("parsing hex value: {group:?}: {e}"))?;
        bytes.extend(decoded);
    }
    if bytes.is_empty() {
        return Err(format!("parsing hex value: no digits in {input:?}"));
    }
    Ok(HexBytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_bytes_accepts_common_notations() {
        for input in ["01ff", "0x01 0xff", "01:ff", "01-FF", "0X01 0Xff"] {
            assert_eq!(
                parse_hex_bytes(input),
                Ok(HexBytes(vec![0x01, 0xff])),
                "{input:?}"
            );
        }
        assert_eq!(parse_hex_bytes(""), Ok(HexBytes(Vec::new())));
    }

    #[test]
    fn parse_hex_bytes_rejects_invalid_input() {
        for input in ["0", "zz", "01f"] {
            let err = parse_hex_bytes(input).expect_err(input);
            assert!(err.starts_with("parsing hex value: "), "{err}");
        }
    }

    #[test]
    fn parse_characteristic_reports_cause() {
        let err = parse_characteristic("zz").expect_err("invalid UUID");
        assert!(err.starts_with("parsing UUID \"zz\": "), "{err}");
    }

    #[test]
    fn parse_hex_bytes_rejects_groups_that_are_not_whole_bytes() {
        for input in ["0x1 0x2", "1 2", "1:2", "0x", "0x 01", "10x2", " ", "--"] {
            let err = parse_hex_bytes(input).expect_err(input);
            assert!(err.starts_with("parsing hex value: "), "{err}");
        }
    }
}
