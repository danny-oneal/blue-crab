use std::time::Duration;

use btleplug::platform::Peripheral;
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use super::{Error, Result};

/// Upper bound on the disconnect request issued when a connection attempt
/// is abandoned, so a stuck platform stack cannot delay error reporting.
const ABANDON_GRACE: Duration = Duration::from_secs(2);

/// The connection-management slice of a peripheral that the connect logic
/// depends on.
pub(crate) trait Link: Clone + Send + Sync + 'static {
    /// Establishes a connection.
    fn connect(&self) -> impl Future<Output = Result<(), btleplug::Error>> + Send;

    /// Terminates the connection, or cancels a pending connection attempt.
    fn disconnect(&self) -> impl Future<Output = Result<(), btleplug::Error>> + Send;
}

impl Link for Peripheral {
    async fn connect(&self) -> Result<(), btleplug::Error> {
        btleplug::api::Peripheral::connect(self).await
    }

    async fn disconnect(&self) -> Result<(), btleplug::Error> {
        btleplug::api::Peripheral::disconnect(self).await
    }
}

/// Connects `link`, giving up at `deadline` or when `cancel` fires.
///
/// The platform connect call cannot be interrupted, so it runs as its own
/// task. When the attempt is abandoned, a disconnect request is issued to
/// cancel it at the platform level, and if the attempt nevertheless succeeds
/// later, the resulting connection is closed in the background.
pub(crate) async fn connect_link<L: Link>(
    link: &L,
    address: &str,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut attempt = tokio::spawn({
        let link = link.clone();
        async move { link.connect().await }
    });

    let abandoned_with = tokio::select! {
        joined = &mut attempt => {
            return match joined {
                Ok(result) => result.map_err(Error::bluetooth(format!("connecting to {address}"))),
                Err(join) => std::panic::resume_unwind(join.into_panic()),
            };
        }
        () = tokio::time::sleep_until(deadline) => Error::Timeout {
            operation: "connecting to",
            target: address.to_owned(),
        },
        () = cancel.cancelled() => Error::Cancelled,
    };

    abandon(link, attempt).await;
    Err(abandoned_with)
}

/// Cancels a pending connection attempt and arranges for a late success to
/// be disconnected.
async fn abandon<L: Link>(link: &L, attempt: JoinHandle<Result<(), btleplug::Error>>) {
    match timeout(ABANDON_GRACE, link.disconnect()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => debug!(error = %err, "cancelling connection attempt"),
        Err(_elapsed) => debug!("cancelling connection attempt: timed out"),
    }

    let link = link.clone();
    tokio::spawn(async move {
        if let Ok(Ok(())) = attempt.await
            && let Err(err) = link.disconnect().await
        {
            debug!(error = %err, "closing late connection");
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::Notify;

    use super::*;

    /// Blocks in `connect` until released, then reports the configured
    /// outcome; counts disconnect calls.
    #[derive(Clone)]
    struct FakeLink {
        release: Arc<Notify>,
        succeed: bool,
        disconnects: Arc<AtomicUsize>,
    }

    impl FakeLink {
        fn new(succeed: bool) -> Self {
            Self {
                release: Arc::new(Notify::new()),
                succeed,
                disconnects: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn disconnects(&self) -> usize {
            self.disconnects.load(Ordering::SeqCst)
        }
    }

    impl Link for FakeLink {
        async fn connect(&self) -> Result<(), btleplug::Error> {
            self.release.notified().await;
            if self.succeed {
                Ok(())
            } else {
                Err(btleplug::Error::RuntimeError("released".to_owned()))
            }
        }

        fn disconnect(&self) -> impl Future<Output = Result<(), btleplug::Error>> {
            self.disconnects.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Ok(()))
        }
    }

    const ADDR: &str = "AA:BB:CC:DD:EE:FF";

    #[tokio::test(start_paused = true)]
    async fn connect_times_out_and_cancels_attempt() {
        let link = FakeLink::new(false);
        let deadline = Instant::now() + Duration::from_millis(30);

        let err = connect_link(&link, ADDR, deadline, &CancellationToken::new())
            .await
            .expect_err("connect should time out");

        assert!(
            matches!(&err, Error::Timeout { target, .. } if target == ADDR),
            "{err:?}"
        );
        assert_eq!(err.to_string(), format!("connecting to {ADDR}: timed out"));
        assert_eq!(link.disconnects(), 1, "pending attempt not cancelled");

        // A late failure needs no cleanup.
        link.release.notify_one();
        tokio::task::yield_now().await;
        assert_eq!(link.disconnects(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn late_connection_is_closed() {
        let link = FakeLink::new(true);
        let deadline = Instant::now() + Duration::from_millis(30);

        connect_link(&link, ADDR, deadline, &CancellationToken::new())
            .await
            .expect_err("connect should time out");
        assert_eq!(link.disconnects(), 1);

        link.release.notify_one();
        timeout(Duration::from_secs(1), async {
            while link.disconnects() < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("late connection disconnected");
    }

    #[tokio::test(start_paused = true)]
    async fn connect_honors_cancellation() {
        let link = FakeLink::new(false);
        let cancel = CancellationToken::new();
        cancel.cancel();

        let err = connect_link(
            &link,
            ADDR,
            Instant::now() + Duration::from_secs(10),
            &cancel,
        )
        .await
        .expect_err("connect should be cancelled");

        assert!(matches!(err, Error::Cancelled), "{err:?}");
        link.release.notify_one();
    }

    #[tokio::test]
    async fn connect_reports_platform_failure() {
        let link = FakeLink::new(false);
        link.release.notify_one();

        let err = connect_link(
            &link,
            ADDR,
            Instant::now() + Duration::from_secs(10),
            &CancellationToken::new(),
        )
        .await
        .expect_err("connect should fail");

        assert!(matches!(err, Error::Bluetooth { .. }), "{err:?}");
        assert_eq!(err.to_string(), format!("connecting to {ADDR}"));
        assert_eq!(link.disconnects(), 0);
    }
}
