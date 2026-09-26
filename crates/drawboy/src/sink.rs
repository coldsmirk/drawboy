//! The turn's two out-of-band channels: the frame sink toward the client, and the cancellation
//! signal from the host.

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

/// The frame channel toward one client stream. A send that cannot complete within the sink's
/// timeout counts as the client being gone: a stalled reader must not hold a turn — and with it
/// the session lease — open indefinitely.
#[derive(Clone, Debug)]
pub struct FrameSink {
    sender: mpsc::Sender<Frame>,
    send_timeout: Duration,
}

impl FrameSink {
    pub fn new(sender: mpsc::Sender<Frame>, send_timeout: Duration) -> Self {
        Self {
            sender,
            send_timeout,
        }
    }

    pub async fn send(&self, frame: Frame) -> Result<(), ClientGone> {
        match tokio::time::timeout(self.send_timeout, self.sender.send(frame)).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) | Err(_) => Err(ClientGone),
        }
    }

    /// Resolves once the receiver is gone.
    pub async fn closed(&self) {
        self.sender.closed().await;
    }

    pub fn is_closed(&self) -> bool {
        self.sender.is_closed()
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
    async fn a_stalled_reader_counts_as_gone() {
        let (sender, _receiver) = mpsc::channel(1);
        let sink = FrameSink::new(sender, Duration::from_millis(20));
        sink.send(Frame::StepStart).await.unwrap();
        // The buffer is full and nobody reads.
        assert_eq!(sink.send(Frame::StepEnd).await, Err(ClientGone));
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
