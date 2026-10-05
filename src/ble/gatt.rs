use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use btleplug::api::{Peripheral as _, WriteType};
use btleplug::platform::Peripheral;
use futures::{Stream, StreamExt as _, future};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing::debug;
use uuid::Uuid;

use super::{Error, Result};

/// Number of notifications buffered between the platform and the consumer.
/// When the buffer is full, further notifications are dropped (and counted)
/// rather than stalling the platform's event delivery.
pub const NOTIFY_BUFFER: usize = 64;

/// A connected remote device.
#[derive(Debug)]
pub struct Peer {
    peripheral: Peripheral,
    address: String,
}

/// One discovered GATT service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceInfo {
    /// The service UUID.
    pub uuid: Uuid,
    /// The UUIDs of the service's characteristics, in ascending order.
    pub characteristics: Vec<Uuid>,
}

/// The result of a full GATT enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GattInfo {
    /// The negotiated ATT MTU.
    pub mtu: u16,
    /// Discovered services, ordered by UUID.
    pub services: Vec<ServiceInfo>,
}

/// A discovered remote characteristic.
#[derive(Debug, Clone)]
pub struct Characteristic(btleplug::api::Characteristic);

impl Characteristic {
    /// Returns the characteristic's UUID.
    #[must_use]
    pub fn uuid(&self) -> Uuid {
        self.0.uuid
    }
}

/// How a characteristic value is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// Write request; the device acknowledges the write or returns an error.
    WithResponse,
    /// Write command; no acknowledgement is requested.
    WithoutResponse,
}

impl From<WriteMode> for WriteType {
    fn from(mode: WriteMode) -> Self {
        match mode {
            WriteMode::WithResponse => Self::WithResponse,
            WriteMode::WithoutResponse => Self::WithoutResponse,
        }
    }
}

/// One received characteristic notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// When the notification was received.
    pub time: SystemTime,
    /// The notified value.
    pub data: Vec<u8>,
}

impl Peer {
    pub(crate) fn new(peripheral: Peripheral, address: String) -> Self {
        Self {
            peripheral,
            address,
        }
    }

    /// Returns the address the peer was connected by.
    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }

    /// Closes the connection.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Bluetooth`] if the platform fails to disconnect.
    pub async fn disconnect(&self) -> Result<()> {
        self.peripheral
            .disconnect()
            .await
            .map_err(Error::bluetooth(format!(
                "disconnecting from {}",
                self.address
            )))
    }

    /// Enumerates every service and characteristic on the peer.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Bluetooth`] if service discovery fails.
    pub async fn discover_all(&self) -> Result<GattInfo> {
        self.discover().await?;
        let services = self
            .peripheral
            .services()
            .into_iter()
            .map(|svc| ServiceInfo {
                uuid: svc.uuid,
                characteristics: svc.characteristics.into_iter().map(|c| c.uuid).collect(),
            })
            .collect();
        Ok(GattInfo {
            mtu: self.peripheral.mtu(),
            services,
        })
    }

    /// Locates a characteristic by UUID across all of the peer's services.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CharacteristicNotFound`] if no service exposes the
    /// characteristic, or [`Error::Bluetooth`] if service discovery fails.
    pub async fn find_characteristic(&self, uuid: Uuid) -> Result<Characteristic> {
        self.discover().await?;
        self.peripheral
            .characteristics()
            .into_iter()
            .find(|c| c.uuid == uuid)
            .map(Characteristic)
            .ok_or_else(|| Error::CharacteristicNotFound {
                uuid,
                address: self.address.clone(),
            })
    }

    /// Reads the characteristic's current value.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Bluetooth`] if the device rejects the read or the
    /// platform fails to perform it.
    pub async fn read(&self, characteristic: &Characteristic) -> Result<Vec<u8>> {
        self.peripheral
            .read(&characteristic.0)
            .await
            .map_err(Error::bluetooth(format!(
                "reading {}",
                characteristic.uuid()
            )))
    }

    /// Writes `data` to the characteristic.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Bluetooth`] if the device rejects the write or the
    /// platform fails to perform it.
    pub async fn write(
        &self,
        characteristic: &Characteristic,
        data: &[u8],
        mode: WriteMode,
    ) -> Result<()> {
        self.peripheral
            .write(&characteristic.0, data, mode.into())
            .await
            .map_err(Error::bluetooth(format!(
                "writing {} bytes to {}",
                data.len(),
                characteristic.uuid()
            )))
    }

    /// Enables notifications on the characteristic and streams them until
    /// `cancel` fires or the returned [`Notifications`] is dropped.
    ///
    /// Notifications stop at the radio level when the peer disconnects.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Bluetooth`] if notifications cannot be enabled.
    pub async fn subscribe(
        &self,
        characteristic: &Characteristic,
        cancel: &CancellationToken,
    ) -> Result<Notifications> {
        let uuid = characteristic.uuid();
        // Open the stream before subscribing so no early values are missed.
        let stream = self
            .peripheral
            .notifications()
            .await
            .map_err(Error::bluetooth(format!(
                "enabling notifications on {uuid}"
            )))?;
        self.peripheral
            .subscribe(&characteristic.0)
            .await
            .map_err(Error::bluetooth(format!(
                "enabling notifications on {uuid}"
            )))?;

        let values = stream.filter_map(move |n| future::ready((n.uuid == uuid).then_some(n.value)));
        Ok(Notifications::start(values, cancel.child_token()))
    }

    async fn discover(&self) -> Result<()> {
        self.peripheral
            .discover_services()
            .await
            .map_err(Error::bluetooth("discovering services"))
    }
}

/// A stream of notifications from one characteristic.
#[derive(Debug)]
#[must_use = "notifications stop when dropped"]
pub struct Notifications {
    rx: mpsc::Receiver<Notification>,
    dropped: Arc<AtomicU64>,
    _guard: DropGuard,
}

impl Notifications {
    /// Bridges `values` into a bounded buffer until `cancel` fires.
    pub(crate) fn start<S>(values: S, cancel: CancellationToken) -> Self
    where
        S: Stream<Item = Vec<u8>> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel(NOTIFY_BUFFER);
        let dropped = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&dropped);
        let token = cancel.clone();
        tokio::spawn(async move {
            let mut values = std::pin::pin!(values);
            loop {
                tokio::select! {
                    biased;
                    () = token.cancelled() => break,
                    next = values.next() => {
                        let Some(data) = next else {
                            debug!("notification stream closed by the platform");
                            break;
                        };
                        let n = Notification { time: SystemTime::now(), data };
                        match tx.try_send(n) {
                            Ok(()) => {}
                            Err(TrySendError::Full(_)) => {
                                counter.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(TrySendError::Closed(_)) => break,
                        }
                    }
                }
            }
        });
        Self {
            rx,
            dropped,
            _guard: cancel.drop_guard(),
        }
    }

    /// Receives the next notification, or `None` once the stream has ended
    /// and all buffered notifications have been delivered.
    pub async fn next(&mut self) -> Option<Notification> {
        self.rx.recv().await
    }

    /// Reports how many notifications were discarded because the consumer
    /// could not keep up.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use futures::stream;
    use tokio::time::timeout;

    use super::*;

    const WAIT: Duration = Duration::from_secs(1);

    #[tokio::test]
    async fn notifications_stream_until_cancelled() {
        let cancel = CancellationToken::new();
        let values = stream::iter([vec![1], vec![2]]).chain(stream::pending());
        let mut notifications = Notifications::start(values, cancel.child_token());

        let first = timeout(WAIT, notifications.next())
            .await
            .expect("first")
            .expect("open");
        let second = timeout(WAIT, notifications.next())
            .await
            .expect("second")
            .expect("open");
        assert_eq!((first.data, second.data), (vec![1], vec![2]));

        cancel.cancel();
        let end = timeout(WAIT, notifications.next())
            .await
            .expect("stream closes");
        assert!(end.is_none());
        assert_eq!(notifications.dropped(), 0);
    }

    #[tokio::test]
    async fn notifications_end_when_platform_stream_ends() {
        let values = stream::iter([vec![7]]);
        let mut notifications = Notifications::start(values, CancellationToken::new());

        assert_eq!(notifications.next().await.map(|n| n.data), Some(vec![7]));
        assert!(
            timeout(WAIT, notifications.next())
                .await
                .expect("closes")
                .is_none()
        );
    }

    #[tokio::test]
    async fn notifications_drop_when_consumer_is_slow() {
        let total = NOTIFY_BUFFER + 5;
        let values = stream::iter((0..total).map(|i| vec![u8::try_from(i).expect("fits in u8")]));
        let mut notifications = Notifications::start(values, CancellationToken::new());

        // The source ends after offering everything, which closes the buffer
        // only once all values have been forwarded or dropped.
        let mut received = Vec::new();
        timeout(WAIT, async {
            while let Some(n) = notifications.next().await {
                received.push(n.data[0]);
                if received.len() == 1 {
                    // Yield so the bridge can run ahead of this consumer.
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        })
        .await
        .expect("stream ends");

        let dropped = usize::try_from(notifications.dropped()).expect("fits in usize");
        assert_eq!(received.len() + dropped, total);
        assert!(
            received.windows(2).all(|w| w[0] < w[1]),
            "order not preserved"
        );
    }
}
