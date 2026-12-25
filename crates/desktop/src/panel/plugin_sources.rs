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

const MAX_RETRY_CONCURRENCY: usize = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
enum RetryPlan {
    Skip,
    Start,
    Entered,
    Refresh(Vec<SourceId>),
}

/// Keeps the last visible catalog available while refreshes and disk reads run
/// separately. No view has to wait on the network to read this state.
#[derive(Default)]
pub(super) struct SourceService {
    backend: Option<PluginSources>,
    catalog: Option<Arc<Catalog>>,
    error: Option<SourceError>,
    starting: bool,
    reading: bool,
    changed: bool,
    checking_due: bool,
    manual: HashSet<SourceId>,
    manual_errors: HashMap<SourceId, SourceError>,
    downloading: bool,
}

impl SourceService {
    fn begin_start(&mut self) -> bool {
        if self.starting || self.backend.is_some() {
            return false;
        }
        self.starting = true;
        self.error = None;
        true
    }

    fn plan_retry(&mut self) -> RetryPlan {
        if self.is_loading() {
            return RetryPlan::Skip;
        }
        if self.backend.is_none() {
            return RetryPlan::Start;
        }
        self.error = None;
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
                    .take(MAX_RETRY_CONCURRENCY)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if retry_ids.is_empty() {
            RetryPlan::Entered
        } else {
            RetryPlan::Refresh(retry_ids)
        }
    }

    pub(super) fn start(
        &mut self,
        open: impl FnOnce() -> Result<PluginSources, SourceError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.begin_start() {
            return;
        }
        cx.notify();
        let executor = cx.background_executor().clone();
        let open = executor.spawn(async move { open() });
        cx.spawn(async move |entity, cx| {
            let result = open.await;
            let active = entity.update(cx, |service, cx| {
                service.starting = false;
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

    pub(super) fn is_loading(&self) -> bool {
        self.starting || self.reading || self.checking_due || !self.manual.is_empty()
    }

    pub(super) fn retry(
        &mut self,
        open: impl FnOnce() -> Result<PluginSources, SourceError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        match self.plan_retry() {
            RetryPlan::Skip => {}
            RetryPlan::Start => self.start(open, cx),
            RetryPlan::Entered => {
                self.entered(cx);
                cx.notify();
            }
            RetryPlan::Refresh(ids) => {
                for id in ids {
                    self.refresh(id, cx);
                }
            }
        }
    }

    pub(super) fn is_refreshing(&self, id: SourceId) -> bool {
        self.manual.contains(&id)
    }

    pub(super) fn active_manual_refreshes(&self) -> Vec<SourceId> {
        self.manual.iter().copied().collect()
    }

    pub(super) fn refresh_sources(&mut self, ids: &[SourceId], cx: &mut Context<Self>) {
        let remaining = MAX_RETRY_CONCURRENCY.saturating_sub(self.manual.len());
        let mut started = 0;
        for &id in ids {
            if started >= remaining {
                break;
            }
            if !self.manual.contains(&id) {
                self.refresh(id, cx);
                started += 1;
            }
        }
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
        cx.notify();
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
        cx.notify();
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
                cx.notify();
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rigpanel_platform::plugin_sources::{
        Catalog, PluginSources, SourceError, SourceId, SourceKind, SourceRow, SourceStatus,
        protocol::{HttpResponse, HttpTransport, ProtocolError, Url},
    };

    use super::{RetryPlan, SourceService};

    struct OfflineTransport;

    impl HttpTransport for OfflineTransport {
        fn get(&self, _url: &Url, _etag: Option<&str>) -> Result<HttpResponse, ProtocolError> {
            Err(ProtocolError::Network)
        }
    }

    fn source_id(raw: u64) -> SourceId {
        serde_json::from_str(&raw.to_string()).expect("valid source id")
    }

    fn network_row(id: u64, enabled: bool, status: SourceStatus) -> SourceRow {
        SourceRow {
            id: source_id(id),
            kind: if id == 1 {
                SourceKind::Official
            } else {
                SourceKind::ThirdParty
            },
            url: Some(format!("https://source-{id}.example/index.json")),
            enabled,
            status,
            last_verified: None,
        }
    }

    #[test]
    fn start_guard_prevents_reentrant_open_and_clears_previous_error() {
        let mut service = SourceService::default();
        assert!(!service.is_loading());
        assert_eq!(service.plan_retry(), RetryPlan::Start);

        assert!(service.begin_start());
        assert!(service.is_loading());
        assert!(service.error().is_none());
        // Duplicate start or retry while initial open is in flight must be rejected.
        assert!(!service.begin_start());
        assert_eq!(service.plan_retry(), RetryPlan::Skip);

        // Simulated open failure exposes error and allows a single clean retry.
        service.starting = false;
        service.error = Some(SourceError::Storage);
        assert!(!service.is_loading());
        assert_eq!(service.plan_retry(), RetryPlan::Start);

        assert!(service.begin_start());
        assert!(service.is_loading());
        assert!(service.error().is_none());
        assert!(!service.begin_start());
    }

    #[test]
    fn retry_plan_avoids_refresh_due_competition_clears_error_and_blocks_reentry() {
        let isolated = crate::panel::home::tests::IsolatedDataDir::new();
        let snapshot_dir = isolated.path().join("missing-snapshot");
        let backend = PluginSources::fixture_with_data_dir(
            isolated.data_dir(),
            &snapshot_dir,
            Arc::new(OfflineTransport),
            || 10_000,
        )
        .expect("open isolated fixture backend");

        let mut service = SourceService {
            backend: Some(backend.clone()),
            ..SourceService::default()
        };
        // Once backend is open, start() must never spawn a duplicate background loop.
        assert!(!service.begin_start());

        // When catalog() failed (catalog == None, error == Some), retry clears the
        // stale error and falls back to `Entered` (read + refresh_due).
        service.error = Some(SourceError::Storage);
        assert_eq!(service.plan_retry(), RetryPlan::Entered);
        assert!(service.error().is_none());

        // When failed / never-refreshed network sources exist, retry refreshes ONLY
        // those sources (capped at 2) instead of also calling `refresh_due`, avoiding
        // slot self-competition and spurious `SourceError::Busy`.
        service.error = Some(SourceError::Storage);
        service.catalog = Some(Arc::new(Catalog {
            sources: vec![
                network_row(1, true, SourceStatus::Failed(SourceError::Storage)),
                network_row(2, true, SourceStatus::NeverRefreshed),
                network_row(3, true, SourceStatus::Failed(SourceError::Storage)),
                network_row(4, false, SourceStatus::Failed(SourceError::Storage)),
                SourceRow {
                    id: source_id(0),
                    kind: SourceKind::Snapshot,
                    url: None,
                    enabled: true,
                    status: SourceStatus::Failed(SourceError::SnapshotFiles),
                    last_verified: None,
                },
            ],
            candidates: Vec::new(),
        }));
        let plan = service.plan_retry();
        assert!(service.error().is_none());
        assert_eq!(plan, RetryPlan::Refresh(vec![source_id(1), source_id(2)]));

        // Once manual refresh is in flight, is_loading() is true and duplicate clicks
        // are ignored.
        service.manual.insert(source_id(1));
        assert!(service.is_loading());
        assert_eq!(service.plan_retry(), RetryPlan::Skip);

        // Verify the real backend accepts manual refresh after an offline refresh_due
        // without reporting `SourceError::Busy`.
        assert_eq!(backend.refresh_due(), 1);
        let result = backend.refresh(source_id(1));
        assert_ne!(result, Err(SourceError::Busy));
    }
}
