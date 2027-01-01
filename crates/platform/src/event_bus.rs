//! Scoped OS kernel event bus wrapper and zero-polling `RGP3` peripheral push hub
//! bound to a [`DataDir`] / [`super::PlatformContext`].

use std::{
    collections::VecDeque,
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

use super::DataDir;
pub use rigpanel_devices::{
    EventSubscription, GenerationSnapshot, KernelEvent, KernelEventKind, NextEvent,
};
use rigpanel_plugin_api::{PeripheralPushPayload, UsbId};

const MAX_PUSH_SUBSCRIBER_QUEUE: usize = 128;

/// Typed unsolicited push event delivered from a persistent `RGP3` worker into
/// the platform event bus (zero polling).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeripheralPushEvent {
    pub plugin_id: String,
    pub collection_alias: String,
    pub usb: UsbId,
    pub subdevice_slot: u16,
    pub attachment: [u64; 8],
    pub payload: PeripheralPushPayload,
}

#[derive(Default)]
struct PushQueue {
    events: VecDeque<PeripheralPushEvent>,
    waker: Option<Waker>,
    closed: bool,
}

impl PushQueue {
    fn push(&mut self, event: PeripheralPushEvent) {
        if self.closed {
            return;
        }
        if self.events.len() >= MAX_PUSH_SUBSCRIBER_QUEUE {
            self.events.pop_front();
        }
        self.events.push_back(event);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// Pure-`std` async subscription fed directly by `RGP3` reader threads.
/// Dropping the subscription unregisters it immediately.
pub struct PeripheralPushSubscription {
    queue: Arc<Mutex<PushQueue>>,
    registry: Arc<Mutex<Vec<Arc<Mutex<PushQueue>>>>>,
}

impl PeripheralPushSubscription {
    pub fn try_recv(&self) -> Option<PeripheralPushEvent> {
        self.queue.lock().ok()?.events.pop_front()
    }

    pub fn next_event(&self) -> NextPushEvent<'_> {
        NextPushEvent { queue: &self.queue }
    }
}

impl Drop for PeripheralPushSubscription {
    fn drop(&mut self) {
        if let Ok(mut subscribers) = self.registry.lock() {
            subscribers.retain(|entry| !Arc::ptr_eq(entry, &self.queue));
        }
    }
}

pub struct NextPushEvent<'a> {
    queue: &'a Arc<Mutex<PushQueue>>,
}

impl Future for NextPushEvent<'_> {
    type Output = Option<PeripheralPushEvent>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut state) = self.queue.lock() else {
            return Poll::Ready(None);
        };
        if let Some(event) = state.events.pop_front() {
            return Poll::Ready(Some(event));
        }
        if state.closed {
            return Poll::Ready(None);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

type PushCallback = Arc<dyn Fn(&PeripheralPushEvent) + Send + Sync>;

pub(crate) struct PushCallbackGuard {
    id: u64,
    callbacks: Arc<Mutex<Vec<(u64, PushCallback)>>>,
}

impl Drop for PushCallbackGuard {
    fn drop(&mut self) {
        if let Ok(mut list) = self.callbacks.lock() {
            list.retain(|(id, _)| *id != self.id);
        }
    }
}

/// Zero-thread, zero-polling fan-out hub connecting `RGP3` reader threads to
/// `EventBus`, `PlatformContext`, and `AutomationHost` listeners.
#[derive(Default)]
pub(crate) struct PeripheralPushHub {
    subscribers: Arc<Mutex<Vec<Arc<Mutex<PushQueue>>>>>,
    callbacks: Arc<Mutex<Vec<(u64, PushCallback)>>>,
    next_callback_id: std::sync::atomic::AtomicU64,
}

impl PeripheralPushHub {
    pub(crate) fn subscribe(&self) -> PeripheralPushSubscription {
        let queue = Arc::new(Mutex::new(PushQueue::default()));
        if let Ok(mut subscribers) = self.subscribers.lock() {
            subscribers.push(Arc::clone(&queue));
        }
        PeripheralPushSubscription {
            queue,
            registry: Arc::clone(&self.subscribers),
        }
    }

    pub(crate) fn subscribe_callback(
        &self,
        callback: impl Fn(&PeripheralPushEvent) + Send + Sync + 'static,
    ) -> PushCallbackGuard {
        let id = self
            .next_callback_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut list) = self.callbacks.lock() {
            list.push((id, Arc::new(callback)));
        }
        PushCallbackGuard {
            id,
            callbacks: Arc::clone(&self.callbacks),
        }
    }

    pub(crate) fn publish(&self, event: PeripheralPushEvent) {
        let targets: Vec<Arc<Mutex<PushQueue>>> = match self.subscribers.lock() {
            Ok(list) => list.clone(),
            Err(_) => Vec::new(),
        };
        for target in targets {
            if let Ok(mut queue) = target.lock() {
                queue.push(event.clone());
            }
        }
        let callbacks: Vec<PushCallback> = match self.callbacks.lock() {
            Ok(list) => list.iter().map(|(_, cb)| Arc::clone(cb)).collect(),
            Err(_) => Vec::new(),
        };
        for callback in callbacks {
            callback(&event);
        }
    }
}

/// Process-local, `DataDir`-scoped wrapper around [`rigpanel_devices::KernelEventBus`]
/// plus zero-polling `RGP3` [`PeripheralPushEvent`] fan-out.
pub struct EventBus {
    inner: rigpanel_devices::KernelEventBus,
    push_hub: Arc<PeripheralPushHub>,
}

impl EventBus {
    pub fn start(data_dir: &DataDir) -> io::Result<Self> {
        Self::start_with_hub(data_dir, Arc::new(PeripheralPushHub::default()))
    }

    pub(crate) fn start_with_hub(
        data_dir: &DataDir,
        push_hub: Arc<PeripheralPushHub>,
    ) -> io::Result<Self> {
        let inner = rigpanel_devices::KernelEventBus::start(
            Some(data_dir.plugins()),
            Some(data_dir.grants()),
        )?;
        Ok(Self { inner, push_hub })
    }

    pub fn generations(&self) -> GenerationSnapshot {
        self.inner.generations()
    }

    pub fn subscribe(&self) -> EventSubscription {
        self.inner.subscribe()
    }

    pub fn subscribe_push(&self) -> PeripheralPushSubscription {
        self.push_hub.subscribe()
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn publish_push(&self, event: PeripheralPushEvent) {
        self.push_hub.publish(event);
    }
}

/// Lazy owner attached to [`super::PlatformContext`] so contexts that never
/// subscribe do not spawn OS watcher threads.
#[derive(Default)]
pub(crate) struct LazyEventBus {
    slot: Mutex<Option<Arc<EventBus>>>,
}

impl LazyEventBus {
    pub(crate) fn get_or_start(
        &self,
        data_dir: &DataDir,
        push_hub: &Arc<PeripheralPushHub>,
    ) -> io::Result<Arc<EventBus>> {
        let mut guard = self
            .slot
            .lock()
            .map_err(|_| io::Error::other("event bus lock poisoned"))?;
        if let Some(bus) = guard.as_ref() {
            return Ok(Arc::clone(bus));
        }
        let bus = Arc::new(EventBus::start_with_hub(data_dir, Arc::clone(push_hub))?);
        *guard = Some(Arc::clone(&bus));
        Ok(bus)
    }
}
