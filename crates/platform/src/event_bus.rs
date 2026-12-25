//! Scoped OS kernel event bus wrapper bound to a [`DataDir`].

use std::{
    io,
    sync::{Arc, Mutex},
};

use super::DataDir;
pub use rigpanel_devices::{
    EventSubscription, GenerationSnapshot, KernelEvent, KernelEventKind, NextEvent,
};

/// Process-local, `DataDir`-scoped wrapper around [`rigpanel_devices::KernelEventBus`].
///
/// Aggregates USB/HID PnP, sleep/resume power notifications, and overlapped
/// directory watches on `plugins/` and `grants/`. No global singleton is used.
pub struct EventBus {
    inner: rigpanel_devices::KernelEventBus,
}

impl EventBus {
    pub fn start(data_dir: &DataDir) -> io::Result<Self> {
        let inner = rigpanel_devices::KernelEventBus::start(
            Some(data_dir.plugins()),
            Some(data_dir.grants()),
        )?;
        Ok(Self { inner })
    }

    pub fn generations(&self) -> GenerationSnapshot {
        self.inner.generations()
    }

    pub fn subscribe(&self) -> EventSubscription {
        self.inner.subscribe()
    }
}

/// Lazy owner attached to [`super::PlatformContext`] so contexts that never
/// subscribe do not spawn OS watcher threads.
#[derive(Default)]
pub(crate) struct LazyEventBus {
    slot: Mutex<Option<Arc<EventBus>>>,
}

impl LazyEventBus {
    pub(crate) fn get_or_start(&self, data_dir: &DataDir) -> io::Result<Arc<EventBus>> {
        let mut guard = self
            .slot
            .lock()
            .map_err(|_| io::Error::other("event bus lock poisoned"))?;
        if let Some(bus) = guard.as_ref() {
            return Ok(Arc::clone(bus));
        }
        let bus = Arc::new(EventBus::start(data_dir)?);
        *guard = Some(Arc::clone(&bus));
        Ok(bus)
    }
}
