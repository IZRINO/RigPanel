use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use gpui_kit::*;
use rigpanel_platform::plugin_sources::{
    Catalog, PluginSources, SourceError, SourceId, SourceKind, SourceStatus,
};

#[cfg(not(test))]
const TICK: Duration = Duration::from_secs(30);
#[cfg(test)]
const TICK: Duration = Duration::from_millis(300);

/// Keeps the last visible catalog available while refreshes and disk reads run
/// separately. No view has to wait on the network to read this state.
#[derive(Default)]
pub(super) struct SourceService {
    backend: Option<PluginSources>,
    catalog: Option<Arc<Catalog>>,
    error: Option<SourceError>,
    reading: bool,
    changed: bool,
    checking_due: bool,
    manual: HashSet<SourceId>,
    manual_errors: HashMap<SourceId, SourceError>,
    downloading: bool,
}

impl SourceService {
    pub(super) fn start(
        &mut self,
        open: impl FnOnce() -> Result<PluginSources, SourceError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let executor = cx.background_executor().clone();
        let open = executor.spawn(async move { open() });
        cx.spawn(async move |entity, cx| {
            let result = open.await;
            let active = entity.update(cx, |service, cx| {
                match result {
                    Ok(backend) => {
                        service.backend = Some(backend);
                        service.read(cx);
                        service.refresh_due(cx);
                    }
                    Err(error) => service.error = Some(error),
                }
                cx.notify();
                service.backend.is_some()
            });
            if !matches!(active, Ok(true)) {
                return;
            }
            loop {
                executor.timer(TICK).await;
                if entity
                    .update(cx, |service, cx| service.refresh_due(cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn backend(&self) -> Option<PluginSources> {
        self.backend.clone()
    }

    pub(super) fn catalog(&self) -> Option<Arc<Catalog>> {
        self.catalog.clone()
    }

    pub(super) fn error(&self) -> Option<&SourceError> {
        self.error.as_ref()
    }

    pub(super) fn retry_failed(&mut self, cx: &mut Context<Self>) {
        let retry_ids = self
            .catalog
            .as_ref()
            .map(|catalog| {
                catalog
                    .sources
                    .iter()
                    .filter(|source| {
                        source.kind != SourceKind::Snapshot
                            && source.enabled
                            && matches!(
                                source.status,
                                SourceStatus::Failed(_) | SourceStatus::NeverRefreshed
                            )
                    })
                    .map(|source| source.id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.entered(cx);
        for id in retry_ids {
            self.refresh(id, cx);
        }
    }

    pub(super) fn is_refreshing(&self, id: SourceId) -> bool {
        self.manual.contains(&id)
    }

    pub(super) fn refresh_error(&self, id: SourceId) -> Option<SourceError> {
        self.manual_errors.get(&id).copied()
    }

    pub(super) fn is_downloading(&self) -> bool {
        self.downloading
    }

    pub(super) fn start_download(&mut self, cx: &mut Context<Self>) -> bool {
        if self.downloading {
            return false;
        }
        self.downloading = true;
        cx.notify();
        true
    }

    pub(super) fn finish_download(&mut self, cx: &mut Context<Self>) {
        self.downloading = false;
        cx.notify();
    }

    pub(super) fn entered(&mut self, cx: &mut Context<Self>) {
        self.read(cx);
        self.refresh_due(cx);
    }

    pub(super) fn read(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        if self.reading {
            self.changed = true;
            return;
        }
        self.reading = true;
        let work = cx
            .background_executor()
            .spawn(async move { backend.catalog() });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |service, cx| {
                service.reading = false;
                if std::mem::take(&mut service.changed) {
                    service.read(cx);
                    return;
                }
                match result {
                    Ok(catalog) => {
                        service.catalog = Some(Arc::new(catalog));
                        service.error = None;
                    }
                    Err(error) => {
                        service.catalog = None;
                        service.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn refresh_due(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        if self.checking_due {
            return;
        }
        self.checking_due = true;
        let work = cx
            .background_executor()
            .spawn(async move { backend.refresh_due() });
        cx.spawn(async move |entity, cx| {
            let refreshed = work.await;
            let _ = entity.update(cx, |service, cx| {
                service.checking_due = false;
                if refreshed != 0 {
                    service.read(cx);
                    service.refresh_due(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn refresh(&mut self, id: SourceId, cx: &mut Context<Self>) {
        let Some(backend) = self.backend() else {
            return;
        };
        if !self.manual.insert(id) {
            return;
        }
        self.manual_errors.remove(&id);
        let work = cx
            .background_executor()
            .spawn(async move { backend.refresh(id) });
        cx.spawn(async move |entity, cx| {
            let result = work.await;
            let _ = entity.update(cx, |service, cx| {
                service.manual.remove(&id);
                if let Err(error @ SourceError::Busy) = result {
                    service.manual_errors.insert(id, error);
                }
                service.read(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
