use std::time::Duration;

use btleplug::api::{
    Central as _, CentralEvent, CentralState, Manager as _, Peripheral as _, ScanFilter,
};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures::StreamExt as _;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::debug;

use super::address::{DeviceAddress, peripheral_address};
use super::connect::connect_link;
use super::gatt::Peer;
use super::scan::{AdapterSource, Scan};
use super::{Error, Result};

/// An open Bluetooth adapter.
#[derive(Debug, Clone)]
pub struct Session {
    adapter: Adapter,
}

impl Session {
    /// Opens an adapter: the system default when `adapter_id` is `None`, or
    /// the named adapter (Linux only, e.g. `"hci1"`).
    ///
    /// # Errors
    ///
    /// Returns an error if the platform Bluetooth stack is unavailable, the
    /// requested adapter does not exist, or the adapter is powered off.
    pub async fn open(adapter_id: Option<&str>) -> Result<Self> {
        let manager = Manager::new()
            .await
            .map_err(Error::bluetooth("connecting to the Bluetooth stack"))?;
        let adapters = manager
            .adapters()
            .await
            .map_err(Error::bluetooth("listing adapters"))?;
        let adapter = select_adapter(adapters, adapter_id).await?;

        match adapter.adapter_state().await {
            Ok(CentralState::PoweredOff) => return Err(Error::AdapterPoweredOff),
            Ok(_) => {}
            Err(err) => debug!(error = %err, "querying adapter state"),
        }
        Ok(Self { adapter })
    }

    /// Starts scanning for advertisements. The scan stops when `cancel`
    /// fires or the returned [`Scan`] is stopped or dropped.
    pub fn start_scan(&self, cancel: &CancellationToken) -> Scan {
        Scan::start(AdapterSource(self.adapter.clone()), cancel.child_token())
    }

    /// Connects to the device at `address`, giving up after `timeout`.
    ///
    /// If the platform does not already know the device, a scan runs until
    /// it is seen. The timeout covers both locating and connecting.
    ///
    /// # Errors
    ///
    /// Returns [`Error::DeviceNotFound`] if the device is not seen in time,
    /// [`Error::Timeout`] if the connection is not established in time,
    /// [`Error::Cancelled`] if `cancel` fires, or [`Error::Bluetooth`] if the
    /// platform reports a failure.
    pub async fn connect(
        &self,
        address: &DeviceAddress,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Peer> {
        let deadline = deadline_after(timeout);
        let peripheral = self.locate(address, deadline, timeout, cancel).await?;
        connect_link(&peripheral, address.as_str(), deadline, cancel).await?;
        Ok(Peer::new(peripheral, address.to_string()))
    }

    /// Finds the peripheral with `address`, scanning if necessary.
    async fn locate(
        &self,
        address: &DeviceAddress,
        deadline: Instant,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Peripheral> {
        // Subscribe before checking known peripherals so a device discovered
        // in between is not missed.
        let mut events = self
            .adapter
            .events()
            .await
            .map_err(Error::bluetooth("subscribing to adapter events"))?;

        let known = self
            .adapter
            .peripherals()
            .await
            .map_err(Error::bluetooth("listing known devices"))?;
        if let Some(p) = known.into_iter().find(|p| is_peripheral(p, address)) {
            return Ok(p);
        }

        debug!(%address, "device not known; scanning");
        self.adapter
            .start_scan(ScanFilter::default())
            .await
            .map_err(Error::bluetooth("starting scan"))?;
        let found = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(Error::Cancelled),
            () = tokio::time::sleep_until(deadline) => Err(Error::DeviceNotFound {
                address: address.to_string(),
                waited: timeout,
            }),
            found = self.await_discovery(&mut events, address) => found,
        };
        if let Err(err) = self.adapter.stop_scan().await {
            debug!(error = %err, "stopping scan");
        }
        found
    }

    async fn await_discovery<S>(
        &self,
        events: &mut S,
        address: &DeviceAddress,
    ) -> Result<Peripheral>
    where
        S: futures::Stream<Item = CentralEvent> + Unpin,
    {
        while let Some(event) = events.next().await {
            let (CentralEvent::DeviceDiscovered(id) | CentralEvent::DeviceUpdated(id)) = event
            else {
                continue;
            };
            match self.adapter.peripheral(&id).await {
                Ok(p) if is_peripheral(&p, address) => return Ok(p),
                Ok(_) => {}
                Err(err) => debug!(%id, error = %err, "resolving discovered device"),
            }
        }
        Err(Error::ScanInterrupted)
    }
}

/// Returns the instant `timeout` from now, or one far in the future when that
/// is not representable.
fn deadline_after(timeout: Duration) -> Instant {
    const FAR_FUTURE: Duration = Duration::from_secs(60 * 60 * 24 * 365 * 30);
    let now = Instant::now();
    now.checked_add(timeout).unwrap_or_else(|| now + FAR_FUTURE)
}

/// Reports whether `peripheral` is the device at `address`.
fn is_peripheral(peripheral: &Peripheral, address: &DeviceAddress) -> bool {
    let id = peripheral.id();
    address.matches(&peripheral_address(&id, peripheral.address()))
}

#[cfg(target_os = "linux")]
async fn select_adapter(adapters: Vec<Adapter>, id: Option<&str>) -> Result<Adapter> {
    let Some(id) = id else {
        return adapters.into_iter().next().ok_or(Error::NoAdapter);
    };
    for adapter in adapters {
        // BlueZ reports adapter info as "<id> (<modalias>)".
        let info = adapter
            .adapter_info()
            .await
            .map_err(Error::bluetooth("querying adapter"))?;
        if info.split_whitespace().next() == Some(id) {
            return Ok(adapter);
        }
    }
    Err(Error::AdapterNotFound(id.to_owned()))
}

#[cfg(not(target_os = "linux"))]
#[allow(clippy::unused_async)]
async fn select_adapter(adapters: Vec<Adapter>, id: Option<&str>) -> Result<Adapter> {
    if id.is_some() {
        return Err(Error::AdapterSelectionUnsupported);
    }
    adapters.into_iter().next().ok_or(Error::NoAdapter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_after_accepts_any_duration() {
        let now = Instant::now();
        assert!(deadline_after(Duration::from_secs(10)) >= now + Duration::from_secs(10));
        assert!(deadline_after(Duration::MAX) > now + Duration::from_secs(3_600));
    }
}
