use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use btleplug::api::{
    Central as _, CentralEvent, Peripheral as _, PeripheralProperties, ScanFilter,
};
use btleplug::platform::{Adapter, PeripheralId};
use futures::future;
use futures::stream::{BoxStream, StreamExt as _};
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};
use tracing::debug;
use uuid::Uuid;

use super::address::peripheral_address;
use super::{Error, Result};

/// Number of advertisements buffered between the platform event stream and
/// the consumer. When the buffer is full, further advertisements are dropped
/// (and counted) rather than stalling the platform's event delivery.
pub const SCAN_BUFFER: usize = 64;

/// Window within which repeated reports from one device are treated as the
/// same advertisement. Platform stacks may split a single advertisement into
/// several property-change events; this window is well below the 20 ms
/// minimum advertising interval, so distinct advertisements are preserved.
const COALESCE_WINDOW: Duration = Duration::from_millis(10);

/// One received advertisement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEvent {
    /// When the advertisement was received.
    pub time: SystemTime,
    /// The advertiser's address (see [`DeviceAddress`](super::DeviceAddress)).
    pub address: String,
    /// Whether the advertiser uses a random (rather than public) address.
    pub address_random: bool,
    /// Received signal strength, in dBm.
    pub rssi: i16,
    /// Advertised transmit power, in dBm, if present.
    pub tx_power: Option<i16>,
    /// The advertised local name, if present.
    pub local_name: Option<String>,
    /// Advertised service UUIDs.
    pub service_uuids: Vec<Uuid>,
    /// Service data elements, ordered by UUID.
    pub service_data: Vec<ServiceData>,
    /// Manufacturer-specific data elements, ordered by company identifier.
    pub manufacturer_data: Vec<ManufacturerData>,
}

/// One service-data element from an advertisement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceData {
    /// The service the data belongs to.
    pub uuid: Uuid,
    /// The advertised bytes.
    pub data: Vec<u8>,
}

/// One manufacturer-specific data element from an advertisement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManufacturerData {
    /// The Bluetooth SIG company identifier.
    pub company_id: u16,
    /// The advertised bytes.
    pub data: Vec<u8>,
}

impl ScanEvent {
    /// Builds an event from a peripheral's property snapshot.
    ///
    /// Returns `None` when the snapshot carries no RSSI, which indicates the
    /// platform's cached knowledge of a device rather than a received
    /// advertisement.
    pub(crate) fn from_properties(
        address: String,
        props: PeripheralProperties,
        time: SystemTime,
    ) -> Option<Self> {
        let rssi = props.rssi?;

        let mut service_data: Vec<ServiceData> = props
            .service_data
            .into_iter()
            .map(|(uuid, data)| ServiceData { uuid, data })
            .collect();
        service_data.sort_unstable_by_key(|sd| sd.uuid);

        let mut manufacturer_data: Vec<ManufacturerData> = props
            .manufacturer_data
            .into_iter()
            .map(|(company_id, data)| ManufacturerData { company_id, data })
            .collect();
        manufacturer_data.sort_unstable_by_key(|md| md.company_id);

        Some(Self {
            time,
            address,
            address_random: matches!(props.address_type, Some(btleplug::api::AddressType::Random)),
            rssi,
            tx_power: props.tx_power_level,
            local_name: advertised_name(props.advertisement_name, props.local_name),
            service_uuids: props.services,
            service_data,
            manufacturer_data,
        })
    }
}

/// Selects the name a device advertised.
///
/// BlueZ reports a locally assigned alias, which defaults to the device
/// address, as the local name; only the advertisement name reflects data the
/// device actually sent. Other platforms report the advertised name in either
/// field.
#[cfg(target_os = "linux")]
fn advertised_name(
    advertisement_name: Option<String>,
    _local_name: Option<String>,
) -> Option<String> {
    advertisement_name
}

#[cfg(not(target_os = "linux"))]
fn advertised_name(
    advertisement_name: Option<String>,
    local_name: Option<String>,
) -> Option<String> {
    advertisement_name.or(local_name)
}

/// Suppresses repeated reports of one advertisement: a report is admitted
/// only if [`COALESCE_WINDOW`] has elapsed since the last admitted report for
/// the same device.
#[derive(Debug)]
struct Coalescer<K> {
    last_admitted: HashMap<K, Instant>,
}

impl<K: Eq + Hash> Coalescer<K> {
    fn new() -> Self {
        Self {
            last_admitted: HashMap::new(),
        }
    }

    fn admit(&mut self, key: K, now: Instant) -> bool {
        if let Some(last) = self.last_admitted.get(&key)
            && now.saturating_duration_since(*last) < COALESCE_WINDOW
        {
            return false;
        }
        self.last_admitted.insert(key, now);
        true
    }
}

/// A source of advertisements: the part of a platform adapter that the scan
/// bridge depends on.
pub(crate) trait AdvertisementSource: Send + Sync + 'static {
    /// Starts scanning and returns the stream of received advertisements.
    fn start(&self) -> impl Future<Output = Result<BoxStream<'static, ScanEvent>>> + Send;

    /// Stops scanning.
    fn stop(&self) -> impl Future<Output = Result<()>> + Send;
}

/// Adapts a platform adapter into an [`AdvertisementSource`].
pub(crate) struct AdapterSource(pub(crate) Adapter);

impl AdvertisementSource for AdapterSource {
    async fn start(&self) -> Result<BoxStream<'static, ScanEvent>> {
        // Subscribe before starting discovery so no early reports are missed.
        let events = self
            .0
            .events()
            .await
            .map_err(Error::bluetooth("subscribing to adapter events"))?;
        self.0
            .start_scan(ScanFilter::default())
            .await
            .map_err(Error::bluetooth("starting scan"))?;

        let adapter = self.0.clone();
        let mut coalescer = Coalescer::new();
        Ok(events
            .filter_map(move |event| {
                let id = advertiser(event).filter(|id| coalescer.admit(id.clone(), Instant::now()));
                future::ready(id)
            })
            .filter_map(move |id| advertisement(adapter.clone(), id))
            .boxed())
    }

    async fn stop(&self) -> Result<()> {
        self.0
            .stop_scan()
            .await
            .map_err(Error::bluetooth("stopping scan"))
    }
}

/// Returns the advertiser identified by an adapter event that reflects a
/// received advertisement; other events yield `None`.
fn advertiser(event: CentralEvent) -> Option<PeripheralId> {
    match event {
        CentralEvent::DeviceDiscovered(id)
        | CentralEvent::RssiUpdate { id, .. }
        | CentralEvent::ManufacturerDataAdvertisement { id, .. }
        | CentralEvent::ServiceDataAdvertisement { id, .. } => Some(id),
        _ => None,
    }
}

/// Builds a [`ScanEvent`] from the advertiser's current properties.
async fn advertisement(adapter: Adapter, id: PeripheralId) -> Option<ScanEvent> {
    let time = SystemTime::now();
    let peripheral = match adapter.peripheral(&id).await {
        Ok(p) => p,
        Err(err) => {
            debug!(%id, error = %err, "resolving advertiser");
            return None;
        }
    };
    let props = match peripheral.properties().await {
        Ok(props) => props?,
        Err(err) => {
            debug!(%id, error = %err, "reading advertiser properties");
            return None;
        }
    };
    let address = peripheral_address(&id, props.address);
    ScanEvent::from_properties(address, props, time)
}

/// A running scan.
///
/// Advertisements are delivered through [`Scan::next`]. The scan runs until
/// the cancellation token it was started with is cancelled, [`Scan::stop`]
/// is called, the value is dropped, or the platform stops delivering events.
#[derive(Debug)]
#[must_use = "a scan stops when dropped"]
pub struct Scan {
    events: mpsc::Receiver<ScanEvent>,
    dropped: Arc<AtomicU64>,
    task: JoinHandle<Result<()>>,
    guard: DropGuard,
}

impl Scan {
    /// Starts a scan over `source`, bridging its event stream into a bounded
    /// buffer. Cancelling `cancel` stops the scan.
    pub(crate) fn start<S: AdvertisementSource>(source: S, cancel: CancellationToken) -> Self {
        let (tx, events) = mpsc::channel(SCAN_BUFFER);
        let dropped = Arc::new(AtomicU64::new(0));
        let task = tokio::spawn(bridge(source, tx, Arc::clone(&dropped), cancel.clone()));
        Self {
            events,
            dropped,
            task,
            guard: cancel.drop_guard(),
        }
    }

    /// Receives the next advertisement, or `None` once the scan has stopped
    /// and all buffered advertisements have been delivered.
    pub async fn next(&mut self) -> Option<ScanEvent> {
        self.events.recv().await
    }

    /// Reports how many advertisements were discarded because the consumer
    /// could not keep up.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Stops the scan and reports why it terminated. A scan ended by
    /// cancellation is not an error.
    ///
    /// # Errors
    ///
    /// Returns the error that ended the scan, if the platform failed to start
    /// scanning or stopped delivering advertisements on its own.
    pub async fn stop(self) -> Result<()> {
        self.guard.disarm().cancel();
        match self.task.await {
            Ok(result) => result,
            Err(join) => std::panic::resume_unwind(join.into_panic()),
        }
    }
}

/// Forwards advertisements from `source` into `tx` until cancelled, dropping
/// those that do not fit in the buffer.
async fn bridge<S: AdvertisementSource>(
    source: S,
    tx: mpsc::Sender<ScanEvent>,
    dropped: Arc<AtomicU64>,
    cancel: CancellationToken,
) -> Result<()> {
    let mut stream = source.start().await?;

    let outcome = loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => break Ok(()),
            next = stream.next() => match next {
                Some(event) => match tx.try_send(event) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(TrySendError::Closed(_)) => break Ok(()),
                },
                None if cancel.is_cancelled() => break Ok(()),
                None => break Err(Error::ScanInterrupted),
            },
        }
    };

    drop(stream);
    if let Err(err) = source.stop().await {
        debug!(error = %err, "stopping scan");
    }
    outcome
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::task::Poll;
    use std::time::Duration;

    use futures::stream;
    use tokio::sync::oneshot;
    use tokio::time::timeout;

    use super::*;
    use crate::ble::uuid_from_u16;

    const WAIT: Duration = Duration::from_secs(1);

    fn event(name: &str) -> ScanEvent {
        ScanEvent {
            time: SystemTime::UNIX_EPOCH,
            address: "AA:BB:CC:DD:EE:FF".to_owned(),
            address_random: false,
            rssi: -40,
            tx_power: None,
            local_name: Some(name.to_owned()),
            service_uuids: Vec::new(),
            service_data: Vec::new(),
            manufacturer_data: Vec::new(),
        }
    }

    /// Emits canned events, signals once they have all been consumed, then
    /// stays open until stopped.
    struct FakeSource {
        events: Mutex<Vec<ScanEvent>>,
        start_error: bool,
        emitted: Mutex<Option<oneshot::Sender<()>>>,
        stopped: Arc<AtomicU64>,
    }

    impl FakeSource {
        fn new(names: &[&str]) -> (Self, oneshot::Receiver<()>) {
            let (tx, rx) = oneshot::channel();
            let source = Self {
                events: Mutex::new(names.iter().map(|n| event(n)).collect()),
                start_error: false,
                emitted: Mutex::new(Some(tx)),
                stopped: Arc::new(AtomicU64::new(0)),
            };
            (source, rx)
        }
    }

    impl AdvertisementSource for FakeSource {
        fn start(&self) -> impl Future<Output = Result<BoxStream<'static, ScanEvent>>> {
            if self.start_error {
                return std::future::ready(Err(Error::AdapterPoweredOff));
            }
            let events = std::mem::take(&mut *self.events.lock().expect("lock"));
            let mut emitted = self.emitted.lock().expect("lock").take();
            let tail = stream::poll_fn(move |_| {
                if let Some(tx) = emitted.take() {
                    let _ = tx.send(());
                }
                Poll::Pending
            });
            std::future::ready(Ok(stream::iter(events).chain(tail).boxed()))
        }

        fn stop(&self) -> impl Future<Output = Result<()>> {
            self.stopped.fetch_add(1, Ordering::Relaxed);
            std::future::ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn scan_streams_events_and_stops_on_cancel() {
        let (source, _emitted) = FakeSource::new(&["alpha", "beta", "gamma"]);
        let stopped = Arc::clone(&source.stopped);
        let cancel = CancellationToken::new();
        let mut scan = Scan::start(source, cancel.child_token());

        let mut names = Vec::new();
        for _ in 0..3 {
            let ev = timeout(WAIT, scan.next())
                .await
                .expect("event")
                .expect("open");
            names.push(ev.local_name.expect("name"));
        }
        assert_eq!(names, ["alpha", "beta", "gamma"]);

        cancel.cancel();
        let end = timeout(WAIT, scan.next()).await.expect("channel closes");
        assert!(
            end.is_none(),
            "expected the event channel to close after cancel"
        );
        scan.stop().await.expect("cancelled scan is not an error");
        assert_eq!(
            stopped.load(Ordering::Relaxed),
            1,
            "platform scan not stopped"
        );
    }

    #[tokio::test]
    async fn scan_reports_start_failure() {
        let (mut source, _emitted) = FakeSource::new(&[]);
        source.start_error = true;
        let mut scan = Scan::start(source, CancellationToken::new());

        assert!(
            timeout(WAIT, scan.next())
                .await
                .expect("channel closes")
                .is_none()
        );
        let err = scan.stop().await.expect_err("start failure should surface");
        assert!(matches!(err, Error::AdapterPoweredOff), "{err:?}");
    }

    #[tokio::test]
    async fn scan_reports_unexpected_stream_end() {
        struct EndingSource;
        impl AdvertisementSource for EndingSource {
            fn start(&self) -> impl Future<Output = Result<BoxStream<'static, ScanEvent>>> + Send {
                future::ready(Ok(stream::iter([event("only")]).boxed()))
            }
            fn stop(&self) -> impl Future<Output = Result<()>> + Send {
                future::ready(Ok(()))
            }
        }

        let mut scan = Scan::start(EndingSource, CancellationToken::new());
        assert!(scan.next().await.is_some());
        assert!(scan.next().await.is_none());
        // The channel closes only once the bridge has settled its outcome, so
        // the interruption is reported even though stop() cancels afterwards.
        let err = scan
            .stop()
            .await
            .expect_err("unexpected end should surface");
        assert!(matches!(err, Error::ScanInterrupted), "{err:?}");
    }

    #[tokio::test]
    async fn scan_drops_when_consumer_is_slow() {
        let names = vec!["dev"; SCAN_BUFFER + 10];
        let (source, emitted) = FakeSource::new(&names);
        let cancel = CancellationToken::new();
        let mut scan = Scan::start(source, cancel.child_token());

        // Consume nothing until every event has been offered, so the buffer
        // overflows deterministically.
        timeout(WAIT, emitted)
            .await
            .expect("all events emitted")
            .expect("signal");
        cancel.cancel();

        let mut received = 0;
        while let Some(_ev) = scan.next().await {
            received += 1;
        }
        assert_eq!(received, SCAN_BUFFER);
        assert_eq!(scan.dropped(), 10);
        scan.stop().await.expect("cancelled scan is not an error");
    }

    #[tokio::test]
    async fn dropping_scan_stops_the_bridge() {
        let (source, emitted) = FakeSource::new(&["alpha"]);
        let stopped = Arc::clone(&source.stopped);
        let scan = Scan::start(source, CancellationToken::new());
        timeout(WAIT, emitted)
            .await
            .expect("emitted")
            .expect("signal");

        drop(scan);
        timeout(WAIT, async {
            while stopped.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("platform scan stopped after drop");
    }

    #[test]
    fn from_properties_maps_advertisement_fields() {
        let heart_rate = uuid_from_u16(0x180d);
        let battery = uuid_from_u16(0x180f);
        let device_info = uuid_from_u16(0x180a);
        let props = PeripheralProperties {
            address_type: Some(btleplug::api::AddressType::Random),
            advertisement_name: Some("sensor".to_owned()),
            tx_power_level: Some(-8),
            rssi: Some(-55),
            manufacturer_data: HashMap::from([(0x004c, vec![0x01, 0x02]), (0x0006, vec![0x03])]),
            service_data: HashMap::from([(battery, vec![0x64]), (device_info, vec![0x01])]),
            services: vec![heart_rate],
            ..PeripheralProperties::default()
        };
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1);

        let ev = ScanEvent::from_properties("AA:BB:CC:DD:EE:FF".to_owned(), props, time)
            .expect("snapshot with RSSI yields an event");

        assert_eq!(ev.time, time);
        assert_eq!(ev.address, "AA:BB:CC:DD:EE:FF");
        assert!(ev.address_random);
        assert_eq!(ev.rssi, -55);
        assert_eq!(ev.tx_power, Some(-8));
        assert_eq!(ev.local_name.as_deref(), Some("sensor"));
        assert_eq!(ev.service_uuids, [heart_rate]);
        assert_eq!(
            ev.service_data,
            [
                ServiceData {
                    uuid: device_info,
                    data: vec![0x01]
                },
                ServiceData {
                    uuid: battery,
                    data: vec![0x64]
                },
            ]
        );
        assert_eq!(
            ev.manufacturer_data,
            [
                ManufacturerData {
                    company_id: 0x0006,
                    data: vec![0x03]
                },
                ManufacturerData {
                    company_id: 0x004c,
                    data: vec![0x01, 0x02]
                },
            ]
        );
    }

    #[test]
    fn from_properties_handles_empty_payload() {
        let props = PeripheralProperties {
            address_type: Some(btleplug::api::AddressType::Public),
            rssi: Some(-70),
            ..PeripheralProperties::default()
        };
        let ev =
            ScanEvent::from_properties("11:22:33:44:55:66".to_owned(), props, SystemTime::now())
                .expect("event");

        assert!(!ev.address_random);
        assert_eq!(ev.local_name, None);
        assert_eq!(ev.tx_power, None);
        assert_eq!(ev.service_uuids, Vec::<Uuid>::new());
        assert_eq!(ev.service_data, Vec::<ServiceData>::new());
        assert_eq!(ev.manufacturer_data, Vec::<ManufacturerData>::new());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn from_properties_ignores_platform_alias() {
        let props = PeripheralProperties {
            local_name: Some("AA-BB-CC-DD-EE-FF".to_owned()),
            rssi: Some(-70),
            ..PeripheralProperties::default()
        };
        let ev =
            ScanEvent::from_properties("AA:BB:CC:DD:EE:FF".to_owned(), props, SystemTime::now())
                .expect("event");
        assert_eq!(ev.local_name, None);
    }

    #[test]
    fn coalescer_admits_one_report_per_window() {
        let mut coalescer = Coalescer::new();
        let t0 = Instant::now();
        let ms = Duration::from_millis;

        assert!(coalescer.admit("a", t0));
        assert!(!coalescer.admit("a", t0 + ms(1)), "same advertisement");
        assert!(!coalescer.admit("a", t0 + ms(9)), "same advertisement");
        assert!(
            coalescer.admit("b", t0 + ms(2)),
            "other devices are independent"
        );
        assert!(coalescer.admit("a", t0 + ms(20)), "next advertisement");
        assert!(!coalescer.admit("a", t0 + ms(25)));
    }

    #[test]
    fn from_properties_skips_snapshots_without_rssi() {
        let props = PeripheralProperties::default();
        assert!(ScanEvent::from_properties(String::new(), props, SystemTime::now()).is_none());
    }
}
