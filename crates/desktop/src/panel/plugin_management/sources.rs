use rigpanel_platform::plugin_sources::{
    Catalog, DownloadCancellation, Selection as SourceSelection, SourceAction, SourceId,
    SourceKind, SourceRow,
};

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Candidates,
    Settings,
}

pub(in super::super) struct SourcesPage {
    pub(super) section: Section,
    pub(super) connected: Vec<(u16, u16)>,
    pub(in super::super) only_matches: bool,
    pub(super) page: usize,
    pub(super) download: Option<Download>,
}

impl SourcesPage {
    pub(super) fn new(connected: Vec<(u16, u16)>, only_matches: bool) -> Self {
        Self {
            section: Section::Candidates,
            connected,
            only_matches,
            page: 0,
            download: None,
        }
    }

    pub(in super::super) fn for_launch(connected: Vec<(u16, u16)>, launch: PluginLaunch) -> Self {
        Self::new(
            connected,
            launch.tab == PluginTab::Sources && launch.only_matches,
        )
    }

    #[cfg(test)]
    pub(in super::super) fn visible_candidates<'a>(
        &self,
        catalog: &'a Catalog,
    ) -> Vec<(bool, &'a rigpanel_platform::plugin_sources::Candidate)> {
        let mut visible = catalog
            .candidates
            .iter()
            .map(|candidate| (candidate.matches(&self.connected), candidate))
            .filter(|(matches, _)| *matches || !self.only_matches)
            .collect::<Vec<_>>();
        visible.sort_by_key(|(matches, candidate)| {
            (!*matches, !candidate.update, &candidate.entry().plugin_id)
        });
        visible
    }
}

pub(super) struct Download {
    source: SourceId,
    candidate_key: String,
    selection: SourceSelection,
    signal: DownloadCancellation,
    pub(super) cancelled: bool,
}

impl Drop for Download {
    fn drop(&mut self) {
        self.signal.cancel();
    }
}

pub(super) struct SourceForm {
    pub(super) id: Option<SourceId>,
    pub(super) url: Entity<InputState>,
    pub(super) official_mirror: bool,
}

impl PluginManagement {
    pub(in super::super) fn set_connected(
        &mut self,
        connected: &[(u16, u16)],
        cx: &mut Context<Self>,
    ) {
        if self.source_page.connected != connected {
            self.source_page.connected = connected.to_vec();
            self.source_page.page = 0;
            cx.notify();
        }
    }

    pub(super) fn source_catalog_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(catalog) = self.sources.read(cx).catalog() {
            let current = |selection| offered(&catalog, selection);
            let expired_download = self
                .source_page
                .download
                .as_ref()
                .is_some_and(|download| !download.cancelled && !current(&download.selection));
            let expired_review = matches!(
                &self.screen,
                Some(Screen::Import(ImportReview::Source(preview))) if !current(preview.selection())
            );
            if expired_download || (self.busy.is_none() && expired_review) {
                self.cancel_source_download(cx);
                if expired_review {
                    self.screen = None;
                    self.return_focus = None;
                    self.focus.focus(window, cx);
                }
                self.feedback = Some(Feedback::error(
                    "所选插件包已不可用",
                    "插件源目录已变更，请从当前目录重新选择。",
                ));
            }
        }
        cx.notify();
    }

    pub(super) fn start_source_download(
        &mut self,
        source: SourceId,
        candidate_key: String,
        selection: SourceSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() || self.screen.is_some() || self.source_page.download.is_some() {
            return;
        }
        let Some(backend) = self.sources.read(cx).backend() else {
            return;
        };
        if !self
            .sources
            .update(cx, |service, cx| service.start_download(cx))
        {
            return;
        }
        let signal = DownloadCancellation::default();
        self.source_page.download = Some(Download {
            source,
            candidate_key,
            selection: selection.clone(),
            signal: signal.clone(),
            cancelled: false,
        });
        self.feedback = None;

        let work = cx
            .background_executor()
            .spawn(async move { backend.preview_cancellable(&selection, &signal) });
        let sources = self.sources.clone();
        cx.spawn_in(window, async move |page, cx| {
            let result = work.await;
            // Release the slot even if the user closed the plugin page.
            sources.update(cx, |service, cx| service.finish_download(cx));
            let _ = page.update_in(cx, |view, window, cx| {
                let download = view.source_page.download.take();
                let Some(download) = download.filter(|download| !download.cancelled) else {
                    cx.notify();
                    return;
                };
                match result {
                    Ok(preview) => view.show(
                        Screen::Import(ImportReview::Source(Arc::new(preview))),
                        FocusTarget::CandidatePreview(download.candidate_key.clone()),
                        window,
                        cx,
                    ),
                    Err(error) => {
                        view.feedback = Some(Feedback::error("未能预览插件包", error.to_string()));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cancel_source_download(&mut self, cx: &mut Context<Self>) {
        if let Some(download) = &mut self.source_page.download
            && !download.cancelled
        {
            download.cancelled = true;
            download.signal.cancel();
            cx.notify();
        }
    }

    pub(super) fn show_source_form(
        &mut self,
        row: Option<&SourceRow>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_source_download(cx);
        let value = row.and_then(|row| row.url.clone()).unwrap_or_default();
        let return_to = row.map_or(FocusTarget::AddSourceButton, |row| {
            FocusTarget::EditSource(row.id)
        });
        let form = SourceForm {
            id: row.map(|row| row.id),
            official_mirror: row.is_some_and(|row| row.kind == SourceKind::OfficialMirror),
            url: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("https://example.com/index.json")
                    .default_value(value)
            }),
        };
        self.show(Screen::SourceForm(form), return_to, window, cx);
    }

    pub(super) fn save_source_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Screen::SourceForm(form)) = &self.screen else {
            return;
        };
        let url = form.url.read(cx).value().trim().to_owned();
        let official_mirror = form.official_mirror;
        let change = match form.id {
            Some(id) => SourceAction::Edit {
                id,
                url,
                official_mirror,
            },
            None => SourceAction::Add {
                url,
                official_mirror,
            },
        };
        self.change_source(change, "插件源已保存", window, cx);
    }

    pub(super) fn change_source(
        &mut self,
        change: SourceAction,
        success: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.sources.read(cx).backend() else {
            return;
        };
        let changed_source = match &change {
            SourceAction::Add { .. } => None,
            SourceAction::Edit { id, .. }
            | SourceAction::SetEnabled { id, .. }
            | SourceAction::Remove { id } => Some(*id),
        };
        if self
            .source_page
            .download
            .as_ref()
            .is_some_and(|download| changed_source == Some(download.source))
        {
            self.cancel_source_download(cx);
        }
        self.start(
            "正在保存插件源…",
            "未能保存插件源",
            move || {
                backend.change(change).map_err(|error| error.to_string())?;
                Ok(Outcome::SourceChanged(Feedback::success(success, "")))
            },
            window,
            cx,
        );
    }
}

fn offered(catalog: &Catalog, selection: &SourceSelection) -> bool {
    catalog
        .candidates
        .iter()
        .any(|candidate| candidate.problem.is_none() && &candidate.selection == selection)
}
