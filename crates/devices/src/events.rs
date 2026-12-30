//! Cross-platform event types for the unified OS kernel event bus.

use std::{
    collections::VecDeque,
    future::Future,
    io,
    path::PathBuf,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll, Waker},
};

/// Monotonic counters exposed by [`KernelEventBus`] for lock-free freshness checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GenerationSnapshot {
    pub topology: u64,
    pub power: u64,
    pub plugins: u64,
    pub grants: u64,
}

/// Reason a [`KernelEventBus`] subscriber was woken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KernelEventKind {
    UsbOrHidTopology,
    PowerState,
    PowerSuspend,
    PowerResume,
    SessionLock,
    SessionUnlock,
    PluginsDirectory,
    GrantsDirectory,
    /// `ReadDirectoryChangesW` returned zero bytes; consumers MUST full-rescan.
    DirectoryOverflow {
        plugins: bool,
    },
    /// Watcher encountered an I/O or re-arm error; consumers MUST full-rescan.
    DirectoryError {
        plugins: bool,
    },
    /// Watched directory handle no longer matches path identity; MUST full-rescan.
    DirectoryParentReplaced {
        plugins: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KernelEvent {
    pub kind: KernelEventKind,
    pub generations: GenerationSnapshot,
}

/// Result of a non-blocking directory watch poll.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectoryPoll {
    Unchanged,
    Changed,
    Overflow,
    Error,
    ParentReplaced,
}

const MAX_SUBSCRIBER_QUEUE: usize = 64;

#[derive(Default)]
pub(crate) struct SubscriberQueue {
    events: VecDeque<KernelEvent>,
    waker: Option<Waker>,
    closed: bool,
}

impl SubscriberQueue {
    pub(crate) fn push(&mut self, event: KernelEvent) {
        if self.closed {
            return;
        }
        if self.events.len() >= MAX_SUBSCRIBER_QUEUE {
            // Preserve the newest invalidation signal if a consumer falls behind.
            self.events.pop_front();
        }
        self.events.push_back(event);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    pub(crate) fn close(&mut self) {
        self.closed = true;
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

/// Pure-`std` async subscription fed directly by the OS wait thread.
/// Dropping the subscription immediately unregisters it from the bus.
pub struct EventSubscription {
    queue: Arc<Mutex<SubscriberQueue>>,
    registry: Arc<Mutex<Vec<Arc<Mutex<SubscriberQueue>>>>>,
}

impl EventSubscription {
    pub(crate) fn new(
        queue: Arc<Mutex<SubscriberQueue>>,
        registry: Arc<Mutex<Vec<Arc<Mutex<SubscriberQueue>>>>>,
    ) -> Self {
        Self { queue, registry }
    }

    pub fn try_recv(&self) -> Option<KernelEvent> {
        self.queue.lock().ok()?.events.pop_front()
    }

    pub fn next_event(&self) -> NextEvent<'_> {
        NextEvent { queue: &self.queue }
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        if let Ok(mut subscribers) = self.registry.lock() {
            subscribers.retain(|entry| !Arc::ptr_eq(entry, &self.queue));
        }
    }
}

pub struct NextEvent<'a> {
    queue: &'a Arc<Mutex<SubscriberQueue>>,
}

impl Future for NextEvent<'_> {
    type Output = Option<KernelEvent>;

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

/// Standalone non-blocking directory watcher (no background thread).
pub struct DirectoryWatcher {
    #[cfg(windows)]
    inner: super::windows::DirectoryWatcher,
    #[cfg(not(windows))]
    _unsupported: std::convert::Infallible,
}

impl DirectoryWatcher {
    pub fn open(path: &std::path::Path) -> io::Result<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: super::windows::DirectoryWatcher::open(path)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = path;
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }

    pub fn poll(&mut self) -> DirectoryPoll {
        #[cfg(windows)]
        {
            self.inner.poll()
        }
        #[cfg(not(windows))]
        {
            DirectoryPoll::Error
        }
    }

    pub fn verify_parent(&self) -> io::Result<()> {
        #[cfg(windows)]
        {
            self.inner.verify_parent()
        }
        #[cfg(not(windows))]
        {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }
}

/// Unified OS kernel event bus aggregating USB/HID PnP, sleep/resume power
/// notifications, and overlapped directory watches for `plugins/` & `grants/`.
pub struct KernelEventBus {
    #[cfg(windows)]
    inner: super::windows::KernelEventBus,
    #[cfg(not(windows))]
    _unsupported: std::convert::Infallible,
}

impl KernelEventBus {
    pub fn start(plugins_dir: Option<PathBuf>, grants_dir: Option<PathBuf>) -> io::Result<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: super::windows::KernelEventBus::start(plugins_dir, grants_dir)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (plugins_dir, grants_dir);
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }

    pub fn generations(&self) -> GenerationSnapshot {
        #[cfg(windows)]
        {
            self.inner.generations()
        }
        #[cfg(not(windows))]
        {
            GenerationSnapshot::default()
        }
    }

    pub fn subscribe(&self) -> EventSubscription {
        #[cfg(windows)]
        {
            self.inner.subscribe()
        }
        #[cfg(not(windows))]
        {
            unreachable!("kernel event bus requires Windows")
        }
    }
}
