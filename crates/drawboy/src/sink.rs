//! The turn's two out-of-band channels: the frame sink toward the client, and the cancellation
//! signal from the host.

use std::fmt;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::frame::Frame;
use crate::transcript::InterruptReason;

/// The client's stream went away (its receiver dropped, or it stopped reading for longer than
/// the sink's send timeout).
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the client's stream went away")]
pub struct ClientGone;

/// What sees every frame a turn sends, as it is sent, whether or not its client still reads it:
/// what a host tells of its turns — how each ended, the tools each called — is read here. It runs
/// on the turn's own task, so it must not block.
pub trait FrameObserver: Send + Sync {
    fn observe(&self, frame: &Frame);
}

/// The frame channel toward one client stream. A send that cannot complete within the sink's
/// timeout counts as the client being gone — for good, on every clone of the sink: a stalled
/// reader must not hold a turn (and with it the session lease) open indefinitely, and a turn that
/// learned its client left takes no further step, even while the reader's end still exists.
#[derive(Clone)]
pub struct FrameSink {
    sender: mpsc::Sender<Frame>,
    send_timeout: Duration,
    /// Fired by the first send that timed out.
    departed: CancellationToken,
    /// Who sees each frame from the moment it is set, on every clone of the sink.
    observer: Arc<OnceLock<Arc<dyn FrameObserver>>>,
}

impl fmt::Debug for FrameSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameSink")
            .field("send_timeout", &self.send_timeout)
            .field("departed", &self.departed.is_cancelled())
            .field("observed", &self.observer.get().is_some())
            .finish_non_exhaustive()
    }
}

impl FrameSink {
    pub fn new(sender: mpsc::Sender<Frame>, send_timeout: Duration) -> Self {
        Self {
            sender,
            send_timeout,
            departed: CancellationToken::new(),
            observer: Arc::default(),
        }
    }

    /// Shows every frame sent from now on — by this sink or any clone of it, whether or not the
    /// client still reads — to `observer`. The first observer set stays; a later one is dropped.
    pub fn observe_with(&self, observer: Arc<dyn FrameObserver>) {
        let _ = self.observer.set(observer);
    }

    pub async fn send(&self, frame: Frame) -> Result<(), ClientGone> {
        if let Some(observer) = self.observer.get() {
            observer.observe(&frame);
        }
        if self.departed.is_cancelled() {
            return Err(ClientGone);
        }
        match tokio::time::timeout(self.send_timeout, self.sender.send(frame)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(ClientGone),
            Err(_) => {
                self.departed.cancel();
                Err(ClientGone)
            }
        }
    }

    /// Resolves once the client is gone: its receiver dropped, or it stopped reading.
    pub async fn closed(&self) {
        tokio::select! {
            () = self.sender.closed() => {}
            () = self.departed.cancelled() => {}
        }
    }

    pub fn is_closed(&self) -> bool {
        self.departed.is_cancelled() || self.sender.is_closed()
    }
}

/// Why the host asked a turn to stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelReason {
    /// The user cancelled the turn.
    Cancelled,
    /// The session lease was lost to another turn.
    Superseded,
    /// The server is shutting down.
    Shutdown,
}

impl From<CancelReason> for InterruptReason {
    fn from(reason: CancelReason) -> Self {
        match reason {
            CancelReason::Cancelled => InterruptReason::Cancelled,
            CancelReason::Superseded => InterruptReason::Superseded,
            CancelReason::Shutdown => InterruptReason::Shutdown,
        }
    }
}

/// A turn's cancellation signal and the reason it was raised with. The first reason wins; later
/// cancels are no-ops.
#[derive(Clone, Debug, Default)]
pub struct TurnCancel {
    token: CancellationToken,
    reason: Arc<OnceLock<CancelReason>>,
}

impl TurnCancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// A signal cancelled whenever `parent` is (with [`CancelReason::Shutdown`] as the reason
    /// when the parent's cancellation is what fired).
    pub fn child_of(parent: &CancellationToken) -> Self {
        Self {
            token: parent.child_token(),
            reason: Arc::default(),
        }
    }

    pub fn cancel(&self, reason: CancelReason) {
        let _ = self.reason.set(reason);
        self.token.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Resolves once the signal fires.
    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    /// The reason the signal fired with — a parent's cancellation (server shutdown) reads as
    /// [`CancelReason::Shutdown`]. `None` while not cancelled.
    pub fn reason(&self) -> Option<CancelReason> {
        if !self.token.is_cancelled() {
            return None;
        }
        Some(*self.reason.get().unwrap_or(&CancelReason::Shutdown))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stalled_reader_counts_as_gone_for_good() {
        let (sender, mut receiver) = mpsc::channel(1);
        let sink = FrameSink::new(sender, Duration::from_millis(20));
        let clone = sink.clone();
        sink.send(Frame::StepStart).await.unwrap();
        assert!(!clone.is_closed());
        // The buffer is full and nobody reads.
        assert_eq!(sink.send(Frame::StepEnd).await, Err(ClientGone));
        // Every clone learns it, and waiting for the departure returns at once.
        assert!(clone.is_closed());
        tokio::time::timeout(Duration::from_millis(100), clone.closed())
            .await
            .expect("a departed client reads as closed");
        // A reader that comes back finds the stream over: the turn already moved on without it.
        receiver.recv().await.unwrap();
        assert_eq!(clone.send(Frame::StepEnd).await, Err(ClientGone));
    }

    /// An observer that keeps the kind of each frame it sees.
    #[derive(Default)]
    struct Kinds(std::sync::Mutex<Vec<&'static str>>);

    impl FrameObserver for Kinds {
        fn observe(&self, frame: &Frame) {
            let kind = match frame {
                Frame::StepStart => "step_start",
                Frame::StepEnd => "step_end",
                _ => "other",
            };
            self.0.lock().unwrap().push(kind);
        }
    }

    #[tokio::test]
    async fn an_observer_sees_every_frame_sent_from_when_it_is_set_even_with_its_client_gone() {
        let (sender, receiver) = mpsc::channel(4);
        let sink = FrameSink::new(sender, Duration::from_secs(5));
        let clone = sink.clone();
        sink.send(Frame::StepStart).await.unwrap();
        let kinds = Arc::new(Kinds::default());
        clone.observe_with(kinds.clone());
        clone.observe_with(Arc::new(Kinds::default()));

        sink.send(Frame::StepEnd).await.unwrap();
        drop(receiver);
        assert_eq!(clone.send(Frame::StepStart).await, Err(ClientGone));

        assert_eq!(*kinds.0.lock().unwrap(), ["step_end", "step_start"]);
    }

    #[tokio::test]
    async fn a_dropped_receiver_counts_as_gone() {
        let (sender, receiver) = mpsc::channel(1);
        let sink = FrameSink::new(sender, Duration::from_secs(5));
        drop(receiver);
        assert!(sink.is_closed());
        assert_eq!(sink.send(Frame::StepStart).await, Err(ClientGone));
    }

    #[test]
    fn the_first_cancel_reason_wins_and_shutdown_propagates() {
        let cancel = TurnCancel::new();
        assert_eq!(cancel.reason(), None);
        cancel.cancel(CancelReason::Superseded);
        cancel.cancel(CancelReason::Cancelled);
        assert_eq!(cancel.reason(), Some(CancelReason::Superseded));

        let server = CancellationToken::new();
        let turn = TurnCancel::child_of(&server);
        server.cancel();
        assert!(turn.is_cancelled());
        assert_eq!(turn.reason(), Some(CancelReason::Shutdown));
    }
}
