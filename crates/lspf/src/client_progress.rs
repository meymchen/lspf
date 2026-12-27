//! Client-side progress token ownership and ordered delivery.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_channel::mpsc;
use gen_lsp_types::ProgressToken;
use serde_json::Value;

use crate::ClientError;

/// One link in a per-token FIFO established synchronously during dispatch.
pub(crate) struct ProgressDelivery {
    previous: Option<futures_channel::oneshot::Receiver<()>>,
    done: Option<futures_channel::oneshot::Sender<()>>,
}

pub(crate) struct ProgressDeliveryGuard {
    _done: Option<futures_channel::oneshot::Sender<()>>,
}

impl ProgressDelivery {
    fn queued(entry: &mut ProgressEntry) -> Self {
        let previous = entry.tail.take();
        let (done, tail) = futures_channel::oneshot::channel();
        entry.tail = Some(tail);
        Self {
            previous,
            done: Some(done),
        }
    }

    fn terminal(entry: &mut ProgressEntry) -> Self {
        Self {
            previous: entry.tail.take(),
            done: None,
        }
    }

    pub(crate) async fn wait(mut self) -> ProgressDeliveryGuard {
        if let Some(previous) = self.previous.take() {
            let _ = previous.await;
        }
        ProgressDeliveryGuard {
            _done: self.done.take(),
        }
    }
}

/// Whether a completed `window/workDoneProgress/create` handler established
/// its reserved token.
#[derive(Clone, Copy)]
pub(crate) enum CreateOutcome {
    Succeeded,
    Failed,
}

enum ProgressPhase {
    Creating,
    Created,
    Begun,
    Ended,
    Partial(PartialSender),
}

struct ProgressEntry {
    phase: ProgressPhase,
    tail: Option<futures_channel::oneshot::Receiver<()>>,
    request_owned: bool,
}

/// The read loop never waits for user code. Only the requesting future
/// decodes and consumes chunks; a full queue cancels that request alone.
pub(crate) struct PartialSender {
    tx: mpsc::Sender<Value>,
    overflow: Arc<AtomicBool>,
}

impl PartialSender {
    pub(crate) const CAPACITY: usize = 64;

    pub(crate) fn channel() -> (Self, mpsc::Receiver<Value>, Arc<AtomicBool>) {
        // futures-channel reserves one additional slot for the sole sender.
        let (tx, rx) = mpsc::channel(Self::CAPACITY - 1);
        let overflow = Arc::new(AtomicBool::new(false));
        (
            Self {
                tx,
                overflow: overflow.clone(),
            },
            rx,
            overflow,
        )
    }
}

/// Kept in the pending request so correlation closes both tokens before
/// the next wire message, even if the caller has not polled the response.
pub(crate) struct RequestTokens {
    registry: ClientProgressRegistry,
    work: Option<ProgressToken>,
    partial: Option<ProgressToken>,
}

impl Drop for RequestTokens {
    fn drop(&mut self) {
        let mut inner = self.registry.inner.lock().unwrap();
        for token in self.work.iter().chain(&self.partial) {
            inner.remove(token);
        }
    }
}

/// Connection-local tokens for work-done progress and partial results.
///
/// State transitions happen in receive order. The per-token delivery tail
/// also preserves that order while handlers await nested server calls and the
/// connection read loop continues processing their responses.
#[derive(Clone, Default)]
pub(crate) struct ClientProgressRegistry {
    inner: Arc<Mutex<HashMap<ProgressToken, ProgressEntry>>>,
}

impl ClientProgressRegistry {
    pub(crate) fn try_reserve_create(&self, token: ProgressToken) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.contains_key(&token) {
            return false;
        }
        inner.insert(
            token,
            ProgressEntry {
                phase: ProgressPhase::Creating,
                tail: None,
                request_owned: false,
            },
        );
        true
    }

    pub(crate) fn register_request(
        &self,
        work: Option<ProgressToken>,
        partial: Option<(ProgressToken, PartialSender)>,
    ) -> Result<Option<Box<RequestTokens>>, ClientError> {
        if work.is_none() && partial.is_none() {
            return Ok(None);
        }
        let mut inner = self.inner.lock().unwrap();
        if work.as_ref().is_some_and(|token| inner.contains_key(token))
            || partial
                .as_ref()
                .is_some_and(|(token, _)| Some(token) == work.as_ref() || inner.contains_key(token))
        {
            return Err(ClientError::InvalidHelperParams(
                "duplicate progress token".into(),
            ));
        }
        if let Some(token) = &work {
            inner.insert(
                token.clone(),
                ProgressEntry {
                    phase: ProgressPhase::Created,
                    tail: None,
                    request_owned: true,
                },
            );
        }
        let partial = partial.map(|(token, sender)| {
            inner.insert(
                token.clone(),
                ProgressEntry {
                    phase: ProgressPhase::Partial(sender),
                    tail: None,
                    request_owned: true,
                },
            );
            token
        });
        Ok(Some(Box::new(RequestTokens {
            registry: self.clone(),
            work,
            partial,
        })))
    }

    pub(crate) fn finish_create(&self, token: &ProgressToken, outcome: CreateOutcome) {
        let mut inner = self.inner.lock().unwrap();
        match (inner.get(token).map(|entry| &entry.phase), outcome) {
            (Some(ProgressPhase::Creating), CreateOutcome::Succeeded) => {
                inner.get_mut(token).unwrap().phase = ProgressPhase::Created;
            }
            (Some(ProgressPhase::Creating), CreateOutcome::Failed) => {
                inner.remove(token);
            }
            _ => {}
        }
    }

    pub(crate) fn accept(
        &self,
        token: &ProgressToken,
        value: &mut Value,
    ) -> Option<ProgressDelivery> {
        let mut inner = self.inner.lock().unwrap();
        let entry = inner.get_mut(token)?;
        match (value.get("kind").and_then(Value::as_str), &mut entry.phase) {
            (_, ProgressPhase::Partial(sender)) => {
                if sender.tx.try_send(value.take()).is_err() {
                    sender.overflow.store(true, Ordering::Release);
                    entry.phase = ProgressPhase::Ended;
                }
                None
            }
            (Some("begin"), ProgressPhase::Created) => {
                entry.phase = ProgressPhase::Begun;
                Some(ProgressDelivery::queued(entry))
            }
            (Some("report"), ProgressPhase::Begun) => Some(ProgressDelivery::queued(entry)),
            (Some("end"), ProgressPhase::Begun) => {
                let delivery = ProgressDelivery::terminal(entry);
                if entry.request_owned {
                    entry.phase = ProgressPhase::Ended;
                } else {
                    inner.remove(token);
                }
                Some(delivery)
            }
            _ => None,
        }
    }
}
