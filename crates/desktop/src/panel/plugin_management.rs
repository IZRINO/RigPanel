use std::{cell::RefCell, collections::HashMap, path::PathBuf, sync::Arc};

use gpui_kit::{component::input::InputState, *};
use rigpanel_platform::plugin_management::{
    self as plugins, DirectGrantPreview, ImportDisposition, ImportPreview, ManagedPlugin,
    ManagementError, OfflineOptions, OfflineReport, OfflineResult, OfflineSnapshot,
    PermissionChange, PluginFile, PluginList, TemplateRequest,
};
use rigpanel_platform::plugin_sources::{SourceId, SourcePreview, SourceRow};
use rigpanel_platform::{DeviceCategory, PowerSource};
use rigpanel_presentation as text;

use super::{
    debug_output::{DebugOutput, DebugTicket, OfflineOperation},
    direct_consent,
    plugin_sources::SourceService,
};

mod native;
mod sources;
mod view;

use sources::SourceForm;
#[cfg(test)]
pub(super) use sources::SourcesPage;
#[cfg(not(test))]
use sources::SourcesPage;
#[cfg(test)]
pub(crate) use view::source_view::CatalogBannerPaint;

actions!(rigpanel, [BackFromPlugins, RefreshPlugins]);

pub(super) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", BackFromPlugins, Some("RigPanelPlugins")),
        KeyBinding::new("f5", RefreshPlugins, Some("RigPanelPlugins")),
    ]);
}

pub(super) enum PluginManagementEvent {
    Close,
    CatalogChanged,
    RefreshDevices,
    RetrySources,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PluginTab {
    Local,
    Sources,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PluginLaunch {
    pub(super) tab: PluginTab,
    pub(super) only_matches: bool,
    pub(super) start_import: bool,
}

impl PluginLaunch {
    pub(super) const fn local() -> Self {
        Self {
            tab: PluginTab::Local,
            only_matches: false,
            start_import: false,
        }
    }

    pub(super) const fn import_local() -> Self {
        Self {
            tab: PluginTab::Local,
            only_matches: false,
            start_import: true,
        }
    }

    pub(super) const fn sources(only_matches: bool) -> Self {
        Self {
            tab: PluginTab::Sources,
            only_matches,
            start_import: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum FocusTarget {
    Page,
    ImportButton,
    TemplateButton,
    DeleteLoaded(String),
    DeleteRejected(String),
    DirectButton(String),
    RevokeAll(String),
    CandidatePreview(String),
    AddSourceButton,
    EditSource(SourceId),
    RemoveSource(SourceId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InitialScreenFocus {
    CancelButton,
    TemplateDeviceName,
    SourceUrlInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ScreenKind {
    ImportLocal,
    ImportSource,
    Permissions,
    Delete,
    Template,
    SourceForm,
    RemoveSource,
}

pub(super) fn initial_focus_for(kind: ScreenKind) -> InitialScreenFocus {
    match kind {
        ScreenKind::Template => InitialScreenFocus::TemplateDeviceName,
        ScreenKind::SourceForm => InitialScreenFocus::SourceUrlInput,
        ScreenKind::ImportLocal
        | ScreenKind::ImportSource
        | ScreenKind::Permissions
        | ScreenKind::Delete
        | ScreenKind::RemoveSource => InitialScreenFocus::CancelButton,
    }
}

pub(super) fn return_focus_on_cancel(
    return_to: &FocusTarget,
    available: impl Fn(&FocusTarget) -> bool,
) -> FocusTarget {
    if available(return_to) {
        return_to.clone()
    } else {
        FocusTarget::Page
    }
}

pub(super) fn return_focus_on_complete(
    kind: ScreenKind,
    return_to: &FocusTarget,
    available: impl Fn(&FocusTarget) -> bool,
) -> FocusTarget {
    match kind {
        ScreenKind::Template => FocusTarget::TemplateButton,
        ScreenKind::SourceForm => {
            if available(return_to) {
                return_to.clone()
            } else {
                FocusTarget::Page
            }
        }
        ScreenKind::ImportLocal
        | ScreenKind::ImportSource
        | ScreenKind::Permissions
        | ScreenKind::Delete
        | ScreenKind::RemoveSource => FocusTarget::Page,
    }
}

pub(super) struct PluginManagement {
    focus: FocusHandle,
    cancel_focus: FocusHandle,
    focus_targets: RefCell<HashMap<FocusTarget, FocusHandle>>,
    return_focus: Option<FocusTarget>,
    results: Option<PluginList>,
    screen: Option<Screen>,
    busy: Option<&'static str>,
    feedback: Option<Feedback>,
    pending_import: bool,
    debug_output: Entity<DebugOutput>,
    fixture_paths: Entity<FixturePaths>,
    sources: Entity<SourceService>,
    platform_ctx: Option<rigpanel_platform::PlatformContext>,
    source_page: SourcesPage,
    tab: PluginTab,
    developer_mode: bool,
}

#[derive(Default)]
pub(super) struct FixturePaths(HashMap<String, RememberedFixture>);

struct RememberedFixture {
    installed_file: PluginFile,
    path: PathBuf,
}

impl FixturePaths {
    fn remember(&mut self, plugin: &ManagedPlugin, path: PathBuf) {
        self.0.insert(
            plugin.info.plugin_id.clone(),
            RememberedFixture {
                installed_file: plugin.file.clone(),
                path,
            },
        );
    }

    fn get(&self, id: &str) -> Option<&PathBuf> {
        self.0.get(id).map(|fixture| &fixture.path)
    }

    fn removed(&mut self, file: &PluginFile, id: Option<&str>, list: Option<&PluginList>) {
        self.0.retain(|remembered_id, fixture| {
            if Some(remembered_id.as_str()) != id && !fixture.installed_file.same_path(file) {
                return true;
            }
            list.is_some_and(|list| {
                list.external
                    .iter()
                    .any(|plugin| &plugin.info.plugin_id == remembered_id)
            })
        });
    }
}

impl EventEmitter<PluginManagementEvent> for PluginManagement {}

enum Screen {
    Import(ImportReview),
    Permissions(Box<ManagedPlugin>, PermissionChange),
    Delete(PluginFile, Option<String>),
    Template(TemplateForm),
    SourceForm(SourceForm),
    RemoveSource(SourceRow),
}

impl Screen {
    fn kind(&self) -> ScreenKind {
        match self {
            Self::Import(ImportReview::Local(_)) => ScreenKind::ImportLocal,
            Self::Import(ImportReview::Source(_)) => ScreenKind::ImportSource,
            Self::Permissions(..) => ScreenKind::Permissions,
            Self::Delete(..) => ScreenKind::Delete,
            Self::Template(..) => ScreenKind::Template,
            Self::SourceForm(..) => ScreenKind::SourceForm,
            Self::RemoveSource(..) => ScreenKind::RemoveSource,
        }
    }
}

#[derive(Clone)]
enum ImportReview {
    Local(Arc<ImportPreview>),
    Source(Arc<SourcePreview>),
}

impl ImportReview {
    fn import(&self) -> &ImportPreview {
        match self {
            Self::Local(preview) => preview,
            Self::Source(preview) => preview.import(),
        }
    }
}

struct TemplateForm {
    name: Entity<InputState>,
    vid: Entity<InputState>,
    pid: Entity<InputState>,
    category: usize,
    power: usize,
}

const CATEGORIES: [(DeviceCategory, &str); 4] = [
    (DeviceCategory::DacAmp, "解码耳放"),
    (DeviceCategory::AudioBox, "USB 音频盒"),
    (DeviceCategory::Mouse, "鼠标"),
    (DeviceCategory::Keyboard, "键盘"),
];
const POWER_SOURCES: [(PowerSource, &str); 2] = [
    (PowerSource::WiredOnly, "有线供电"),
    (PowerSource::Battery, "电池供电"),
];

impl TemplateForm {
    fn new(window: &mut Window, cx: &mut Context<PluginManagement>) -> Self {
        Self {
            name: cx.new(|cx| InputState::new(window, cx).placeholder("例如：NICEHCK PureAural")),
            vid: cx.new(|cx| InputState::new(window, cx).placeholder("例如：3302")),
            pid: cx.new(|cx| InputState::new(window, cx).placeholder("例如：4322")),
            category: 0,
            power: 0,
        }
    }

    fn request(&self, cx: &App) -> Result<TemplateRequest, &'static str> {
        let usb = |field: &Entity<InputState>| {
            let value = field.read(cx).value();
            let value = value.trim();
            (value.len() == 4 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then(|| u16::from_str_radix(value, 16).ok())
                .flatten()
                .filter(|&id| id != 0)
        };
        let name = self.name.read(cx).value();
        let name = name.trim();
        if name.is_empty() {
            return Err("请填写设备名称。");
        }
        Ok(TemplateRequest {
            device_name: name.into(),
            vendor_id: usb(&self.vid).ok_or("请输入非零的四位十六进制 VID。")?,
            product_id: usb(&self.pid).ok_or("请输入非零的四位十六进制 PID。")?,
            category: CATEGORIES[self.category].0,
            power_source: POWER_SOURCES[self.power].0,
        })
    }
}

struct Feedback {
    title: &'static str,
    detail: String,
    error: bool,
}

impl Feedback {
    fn success(title: &'static str, detail: impl Into<String>) -> Self {
        Self {
            title,
            detail: detail.into(),
            error: false,
        }
    }

    fn error(title: &'static str, detail: impl Into<String>) -> Self {
        Self {
            title,
            detail: detail.into(),
            error: true,
        }
    }
}

enum Outcome {
    Listed(PluginList),
    Preview(ImportPreview),
    DirectPreview(Box<DirectGrantPreview>),
    Changed(Feedback, Result<PluginList, ManagementError>),
    Deleted(
        PluginFile,
        Option<String>,
        Result<PluginList, ManagementError>,
    ),
    FixtureSelected(ManagedPlugin, PathBuf),
    Offline(DebugTicket, Box<OfflineRunResult>),
    SourceChanged(Feedback),
    Cancelled,
}

impl Outcome {
    fn changed(ctx: Option<&rigpanel_platform::PlatformContext>, feedback: Feedback) -> Self {
        let list = ctx
            .ok_or(ManagementError::LocalData)
            .and_then(plugins::list_with);
        Self::Changed(feedback, list)
    }
}

enum Selection {
    Package,
    Fixture,
}

impl Selection {
    fn prompt(self, cx: &App) -> Task<Result<Option<PathBuf>, String>> {
        #[cfg(test)]
        if std::env::var_os("RIGPANEL_NATIVE_SMOKE").as_deref() == Some(std::ffi::OsStr::new("1"))
            && let Some(file) = std::env::var_os(match self {
                Self::Package => "RIGPANEL_SMOKE_IMPORT_PATH_FILE",
                Self::Fixture => "RIGPANEL_SMOKE_FIXTURE_PATH_FILE",
            })
        {
            return cx.background_executor().spawn(async move {
                let path = std::fs::read_to_string(file).map_err(|err| err.to_string())?;
                let path = path
                    .trim_start_matches('\u{feff}')
                    .trim_end_matches(['\r', '\n']);
                Ok((!path.is_empty()).then(|| PathBuf::from(path)))
            });
        }

        let prompt = match self {
            Self::Package => "选择插件文件",
            Self::Fixture => "选择 JSON 夹具",
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.foreground_executor().spawn(async move {
            let result = paths
                .await
                .map_err(|_| "未收到文件选择结果。请重试。".to_owned())?;
            result
                .map(|paths| paths.and_then(|paths| paths.into_iter().next()))
                .map_err(|err| format!("无法选择文件。{err}"))
        })
    }
}

impl PluginManagement {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        debug_output: Entity<DebugOutput>,
        fixture_paths: Entity<FixturePaths>,
        sources: Entity<SourceService>,
        platform_ctx: Option<rigpanel_platform::PlatformContext>,
        connected: Vec<(u16, u16)>,
        launch: PluginLaunch,
        developer_mode: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.observe_in(&sources, window, |view, _, window, cx| {
            view.source_catalog_changed(window, cx);
        })
        .detach();
        sources.update(cx, |service, cx| service.entered(cx));
        let mut page = Self {
            focus,
            cancel_focus: cx.focus_handle(),
            focus_targets: RefCell::new(HashMap::new()),
            return_focus: None,
            results: None,
            screen: None,
            busy: None,
            feedback: None,
            pending_import: launch.tab == PluginTab::Local && launch.start_import,
            debug_output,
            fixture_paths,
            sources,
            platform_ctx,
            source_page: SourcesPage::for_launch(connected, launch),
            tab: launch.tab,
            developer_mode,
        };
        page.reload_local(window, cx);
        page
    }

    pub(super) fn set_developer_mode(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.developer_mode != enabled {
            self.developer_mode = enabled;
            cx.notify();
        }
    }

    pub(super) fn blocks_exit(&self) -> bool {
        self.busy.is_some()
            || self
                .source_page
                .download
                .as_ref()
                .is_some_and(|download| !download.cancelled)
    }

    pub(super) fn cancel_before_leave(&mut self, cx: &mut Context<Self>) {
        self.cancel_source_download(cx);
    }

    pub(super) fn target_focus(&self, target: FocusTarget, cx: &mut Context<Self>) -> FocusHandle {
        self.focus_targets
            .borrow_mut()
            .entry(target)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn target_available(&self, target: &FocusTarget, cx: &App) -> bool {
        match target {
            FocusTarget::Page
            | FocusTarget::ImportButton
            | FocusTarget::TemplateButton
            | FocusTarget::AddSourceButton => true,
            FocusTarget::DeleteLoaded(id)
            | FocusTarget::DirectButton(id)
            | FocusTarget::RevokeAll(id) => self
                .results
                .as_ref()
                .is_some_and(|list| list.external.iter().any(|p| &p.info.plugin_id == id)),
            FocusTarget::DeleteRejected(name) => self.results.as_ref().is_some_and(|list| {
                list.rejected
                    .iter()
                    .any(|p| p.file.can_delete() && p.file.name().to_string_lossy() == *name)
            }),
            FocusTarget::CandidatePreview(key) => {
                self.sources.read(cx).catalog().is_some_and(|catalog| {
                    catalog.candidates.iter().any(|c| {
                        format!(
                            "{}:{}:{}",
                            c.source.id,
                            c.entry().plugin_id,
                            c.entry().version
                        ) == *key
                    })
                })
            }
            FocusTarget::EditSource(id) | FocusTarget::RemoveSource(id) => self
                .sources
                .read(cx)
                .catalog()
                .is_some_and(|catalog| catalog.sources.iter().any(|s| s.id == *id)),
        }
    }

    fn focus_target(&self, target: FocusTarget, window: &mut Window, cx: &mut Context<Self>) {
        if target == FocusTarget::Page || !self.target_available(&target, cx) {
            self.focus.focus(window, cx);
        } else {
            self.target_focus(target, cx).focus(window, cx);
        }
    }

    fn prune_focus_targets(&self, cx: &App) {
        let active_return = self.return_focus.as_ref();
        self.focus_targets
            .borrow_mut()
            .retain(|target, _| active_return == Some(target) || self.target_available(target, cx));
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        if let Some(_screen) = self.screen.take() {
            self.feedback = None;
            let return_to = self.return_focus.take().unwrap_or(FocusTarget::Page);
            let target = return_focus_on_cancel(&return_to, |t| self.target_available(t, cx));
            self.focus_target(target, window, cx);
            cx.notify();
        } else if self
            .source_page
            .download
            .as_ref()
            .is_some_and(|download| !download.cancelled)
        {
            self.cancel_source_download(cx);
        } else if self.tab == PluginTab::Sources {
            self.switch_tab(PluginTab::Local, cx);
            self.focus.focus(window, cx);
        } else {
            cx.emit(PluginManagementEvent::Close);
        }
    }

    fn switch_tab(&mut self, tab: PluginTab, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.screen.is_some() || self.tab == tab {
            return;
        }
        self.cancel_source_download(cx);
        self.feedback = None;
        self.tab = tab;
        if self.tab == PluginTab::Sources {
            self.sources.update(cx, |service, cx| service.entered(cx));
        }
        cx.notify();
    }

    fn show(
        &mut self,
        screen: Screen,
        return_to: FocusTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = screen.kind();
        let input_focus = match &screen {
            Screen::Template(form) => Some(form.name.clone()),
            Screen::SourceForm(form) => Some(form.url.clone()),
            _ => None,
        };
        self.screen = Some(screen);
        self.return_focus = Some(return_to);
        self.feedback = None;
        match initial_focus_for(kind) {
            InitialScreenFocus::CancelButton => self.cancel_focus.focus(window, cx),
            InitialScreenFocus::TemplateDeviceName | InitialScreenFocus::SourceUrlInput => {
                if let Some(input) = input_focus {
                    input.update(cx, |state, cx| state.focus(window, cx));
                }
            }
        }
        cx.notify();
    }

    fn start(
        &mut self,
        pending: &'static str,
        failure: &'static str,
        work: impl FnOnce() -> Result<Outcome, String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_task(
            pending,
            failure,
            |cx| cx.background_executor().spawn(async move { work() }),
            window,
            cx,
        );
    }

    fn start_with_selection(
        &mut self,
        pending: &'static str,
        failure: &'static str,
        selection: Selection,
        work: impl FnOnce(PathBuf) -> Result<Outcome, String> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_task(
            pending,
            failure,
            |cx| {
                let path = selection.prompt(cx);
                let executor = cx.background_executor().clone();
                async move {
                    let Some(path) = path.await? else {
                        return Ok(Outcome::Cancelled);
                    };
                    executor.spawn(async move { work(path) }).await
                }
            },
            window,
            cx,
        );
    }

    fn start_task<F>(
        &mut self,
        pending: &'static str,
        failure: &'static str,
        work: impl FnOnce(&App) -> F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = Result<Outcome, String>> + 'static,
    {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(pending);
        self.feedback = None;
        let work = work(cx);
        cx.spawn_in(window, async move |page, cx| {
            let result = work.await;
            let _ = page.update_in(cx, |view, window, cx| {
                view.busy = None;
                match result {
                    Ok(Outcome::Listed(list)) => {
                        view.results = Some(list);
                        if std::mem::take(&mut view.pending_import) {
                            view.choose_import(window, cx);
                        }
                    }
                    Ok(Outcome::Preview(preview)) => {
                        view.show(
                            Screen::Import(ImportReview::Local(Arc::new(preview))),
                            FocusTarget::ImportButton,
                            window,
                            cx,
                        );
                    }
                    Ok(Outcome::DirectPreview(preview)) => {
                        view.confirm_direct(*preview, window, cx);
                    }
                    Ok(Outcome::Changed(feedback, list)) => {
                        view.catalog_changed(feedback, list, window, cx);
                    }
                    Ok(Outcome::Deleted(file, id, list)) => {
                        view.fixture_paths.update(cx, |paths, _| {
                            paths.removed(&file, id.as_deref(), list.as_ref().ok());
                        });
                        view.catalog_changed(Feedback::success("插件已删除", ""), list, window, cx);
                    }
                    Ok(Outcome::FixtureSelected(plugin, path)) => {
                        view.fixture_paths
                            .update(cx, |paths, _| paths.remember(&plugin, path.clone()));
                        view.run_offline(OfflineRun::Test(plugin, path), window, cx);
                    }
                    Ok(Outcome::Offline(ticket, result)) => {
                        let OfflineRunResult {
                            first,
                            test,
                            feedback,
                        } = *result;
                        view.debug_output.update(cx, |output, cx| {
                            if output.finish_offline(ticket, first, test) {
                                cx.notify();
                            }
                        });
                        view.feedback = Some(feedback);
                    }
                    Ok(Outcome::SourceChanged(feedback)) => {
                        let completed = view.screen.take().map(|s| s.kind());
                        let return_to = view.return_focus.take().unwrap_or(FocusTarget::Page);
                        view.feedback = Some(feedback);
                        view.sources.update(cx, |service, cx| service.entered(cx));
                        let next_focus = completed.map_or(FocusTarget::Page, |kind| {
                            return_focus_on_complete(kind, &return_to, |t| {
                                view.target_available(t, cx)
                            })
                        });
                        view.focus_target(next_focus, window, cx);
                    }
                    Ok(Outcome::Cancelled) => {}
                    Err(error) => {
                        view.pending_import = false;
                        view.feedback = Some(Feedback::error(failure, error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn catalog_changed(
        &mut self,
        mut feedback: Feedback,
        list: Result<PluginList, ManagementError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let completed = self.screen.take().map(|s| s.kind());
        let return_to = self.return_focus.take().unwrap_or(FocusTarget::Page);
        self.results = match list {
            Ok(list) => Some(list),
            Err(err) => {
                feedback
                    .detail
                    .push_str(&format!("\n未能刷新插件列表。{err}"));
                None
            }
        };
        self.prune_focus_targets(cx);
        self.feedback = Some(feedback);
        self.sources.update(cx, |service, cx| service.read(cx));
        let next_focus = completed.map_or(FocusTarget::Page, |kind| {
            return_focus_on_complete(kind, &return_to, |t| self.target_available(t, cx))
        });
        self.focus_target(next_focus, window, cx);
        cx.emit(PluginManagementEvent::CatalogChanged);
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen.is_none() && self.tab == PluginTab::Sources {
            self.sources.update(cx, |service, cx| service.entered(cx));
            cx.emit(PluginManagementEvent::RefreshDevices);
        } else {
            self.reload_local(window, cx);
        }
    }

    fn reload_local(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen.is_none() {
            let ctx = self.platform_ctx.clone();
            self.start(
                "正在读取插件列表…",
                "未能读取插件列表",
                move || {
                    let ctx = ctx
                        .as_ref()
                        .ok_or(ManagementError::LocalData)
                        .map_err(message)?;
                    plugins::list_with(ctx)
                        .map(Outcome::Listed)
                        .map_err(message)
                },
                window,
                cx,
            );
        }
    }

    fn choose_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.platform_ctx.clone();
        self.start_with_selection(
            "正在选择并检查插件…",
            "未能预览插件",
            Selection::Package,
            move |path| {
                let ctx = ctx
                    .as_ref()
                    .ok_or(ManagementError::LocalData)
                    .map_err(message)?;
                plugins::preview_import_with(ctx, &path)
                    .map(Outcome::Preview)
                    .map_err(message)
            },
            window,
            cx,
        );
    }

    fn apply_import(&mut self, preview: ImportReview, window: &mut Window, cx: &mut Context<Self>) {
        let backend = self.sources.read(cx).backend();
        let ctx = self.platform_ctx.clone();
        self.start(
            "正在保存插件…",
            "未能保存插件",
            move || {
                let result = match preview {
                    ImportReview::Local(preview) => {
                        let ctx = ctx
                            .as_ref()
                            .ok_or(ManagementError::LocalData)
                            .map_err(message)?;
                        plugins::commit_import_with(ctx, &preview).map_err(message)
                    }
                    ImportReview::Source(preview) => backend
                        .ok_or("插件源不可用，请返回后重试。")?
                        .confirm(&preview)
                        .map_err(|error| error.to_string()),
                }?;
                let feedback = match result {
                    ImportDisposition::New => Feedback::success("插件已导入", ""),
                    ImportDisposition::Replace { .. } => {
                        Feedback::success("插件已替换", "旧授权已失效。如需使用设备，请重新授权。")
                    }
                    ImportDisposition::AlreadyImported => {
                        Feedback::success("已导入相同插件", "现有插件与授权均已保留。")
                    }
                };
                Ok(Outcome::changed(ctx.as_ref(), feedback))
            },
            window,
            cx,
        );
    }

    fn permission_change(
        &mut self,
        plugin: ManagedPlugin,
        change: PermissionChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let done = match change {
            PermissionChange::RevokeAll => "已撤销全部权限",
        };
        let ctx = self.platform_ctx.clone();
        self.start(
            "正在更新插件权限…",
            "未能更新插件权限",
            move || {
                let ctx = ctx
                    .as_ref()
                    .ok_or(ManagementError::LocalData)
                    .map_err(message)?;
                plugins::set_permissions_with(ctx, &plugin, change).map_err(message)?;
                Ok(Outcome::changed(Some(ctx), Feedback::success(done, "")))
            },
            window,
            cx,
        );
    }

    fn choose_direct(
        &mut self,
        plugin: &ManagedPlugin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = plugin.info.plugin_id.clone();
        let hash = plugin.info.content_sha256.clone();
        let ctx = self.platform_ctx.clone();
        self.start(
            "正在核对控制权限范围…",
            "未能核对控制权限",
            move || {
                let ctx = ctx
                    .as_ref()
                    .ok_or(ManagementError::LocalData)
                    .map_err(message)?;
                plugins::preview_direct_grant_with(ctx, &id, &hash)
                    .map(|preview| Outcome::DirectPreview(Box::new(preview)))
                    .map_err(message)
            },
            window,
            cx,
        );
    }

    fn confirm_direct(
        &mut self,
        preview: DirectGrantPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = cx.weak_entity();
        let grant = preview.clone();
        let plugin_id = preview.plugin.plugin_id.clone();
        let ctx = self.platform_ctx.clone();
        direct_consent::open(
            preview,
            move |selected, window, cx| {
                let Some(selected) = selected else {
                    let plugin_id = plugin_id.clone();
                    let _ = page.update(cx, |view, cx| {
                        view.focus_target(FocusTarget::DirectButton(plugin_id), window, cx);
                    });
                    return;
                };
                let grant = grant.clone();
                let ctx = ctx.clone();
                let _ = page.update(cx, |view, cx| {
                    view.start(
                        "正在更新设备控制权限…",
                        "未能更新设备控制权限",
                        move || {
                            let ctx = ctx
                                .as_ref()
                                .ok_or(ManagementError::LocalData)
                                .map_err(message)?;
                            plugins::set_direct_permissions_with(ctx, &grant, selected)
                                .map_err(message)?;
                            Ok(Outcome::changed(
                                Some(ctx),
                                Feedback::success("设备控制权限已更新", ""),
                            ))
                        },
                        window,
                        cx,
                    );
                });
            },
            window,
            cx,
        );
    }

    fn delete(
        &mut self,
        file: PluginFile,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ctx = self.platform_ctx.clone();
        self.start(
            "正在删除插件…",
            "未能删除插件",
            move || {
                let ctx = ctx
                    .as_ref()
                    .ok_or(ManagementError::LocalData)
                    .map_err(message)?;
                match plugins::delete_with(ctx, &file) {
                    Ok(()) => Ok(Outcome::Deleted(file, id, plugins::list_with(ctx))),
                    Err(error @ ManagementError::DeletePackageAfterRevocation) => {
                        Ok(Outcome::changed(
                            Some(ctx),
                            Feedback::error("未能删除插件", message(error)),
                        ))
                    }
                    Err(error) => Err(message(error)),
                }
            },
            window,
            cx,
        );
    }

    fn open_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ctx = self.platform_ctx.clone();
        self.start(
            "正在打开插件目录…",
            "未能打开插件目录",
            move || {
                let ctx = ctx
                    .as_ref()
                    .ok_or(ManagementError::LocalData)
                    .map_err(message)?;
                let dir = plugins::plugin_directory_with(ctx).map_err(message)?;
                native::open(&dir)?;
                Ok(Outcome::Cancelled)
            },
            window,
            cx,
        );
    }

    fn create_template(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Screen::Template(form)) = &self.screen else {
            return;
        };
        let request = match form.request(cx) {
            Ok(request) => request,
            Err(message) => {
                self.feedback = Some(Feedback::error("请检查模板资料", message));
                cx.notify();
                return;
            }
        };
        let ctx = self.platform_ctx.clone();
        self.start(
            "正在生成模板…",
            "未能生成模板",
            move || {
                let ctx = ctx
                    .as_ref()
                    .ok_or(ManagementError::LocalData)
                    .map_err(message)?;
                let path = plugins::create_template_with(ctx, &request).map_err(message)?;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let detail =
                    format!("已生成 {name} 及 rigpanel.d.luau。填好模板中的设备信息后，刷新列表。");
                let feedback = match native::open(&path) {
                    Ok(()) => Feedback::success("插件模板已创建", detail),
                    Err(err) => Feedback::success("插件模板已创建", format!("{detail}\n{err}")),
                };
                Ok(Outcome::changed(Some(ctx), feedback))
            },
            window,
            cx,
        );
    }

    fn check(&mut self, plugin: ManagedPlugin, window: &mut Window, cx: &mut Context<Self>) {
        self.run_offline(OfflineRun::Check(plugin), window, cx);
    }

    fn test(&mut self, plugin: ManagedPlugin, window: &mut Window, cx: &mut Context<Self>) {
        self.start_with_selection(
            "正在选择夹具…",
            "未能运行离线测试",
            Selection::Fixture,
            move |path| Ok(Outcome::FixtureSelected(plugin, path)),
            window,
            cx,
        );
    }

    fn rerun(&mut self, plugin: ManagedPlugin, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self
            .fixture_paths
            .read(cx)
            .get(&plugin.info.plugin_id)
            .cloned()
        {
            self.run_offline(OfflineRun::Rerun(plugin, path), window, cx);
        }
    }

    fn run_offline(&mut self, run: OfflineRun, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let (operation, pending) = match &run {
            OfflineRun::Check(_) => (OfflineOperation::Check, "正在离线校验…"),
            OfflineRun::Test(..) => (OfflineOperation::Test, "正在运行离线测试…"),
            OfflineRun::Rerun(..) => (OfflineOperation::Rerun, "正在重载并重跑…"),
        };
        let (ticket, level) = self.debug_output.update(cx, |output, cx| {
            let selection = output.start_offline(operation);
            cx.notify();
            selection
        });
        let ctx = self.platform_ctx.clone();
        self.start(
            pending,
            "离线操作未完成",
            move || {
                Ok(Outcome::Offline(
                    ticket,
                    Box::new(run.execute(ctx.as_ref(), level)),
                ))
            },
            window,
            cx,
        );
    }

    fn copy_fingerprint(&mut self, hash: &str, cx: &mut Context<Self>) {
        #[cfg(test)]
        if std::env::var_os("RIGPANEL_NATIVE_SMOKE").as_deref() == Some(std::ffi::OsStr::new("1"))
            && let Some(path) = std::env::var_os("RIGPANEL_SMOKE_FINGERPRINT_CLIPBOARD_FILE")
        {
            let value = hash.to_owned();
            cx.background_executor()
                .spawn(async move {
                    use std::{io::Write, path::Path};

                    let path = Path::new(&path);
                    let mut probe = tempfile::NamedTempFile::new_in(
                        path.parent()
                            .expect("smoke fingerprint clipboard probe directory"),
                    )
                    .expect("create smoke fingerprint clipboard probe");
                    probe
                        .write_all(value.as_bytes())
                        .expect("write smoke fingerprint clipboard probe");
                    probe
                        .persist(path)
                        .expect("replace smoke fingerprint clipboard probe");
                })
                .detach();
            self.feedback = Some(Feedback::success("已复制完整 SHA-256 指纹", ""));
            cx.notify();
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(hash.to_owned()));
        self.feedback = Some(Feedback::success("已复制完整 SHA-256 指纹", ""));
        cx.notify();
    }
}

fn message(err: ManagementError) -> String {
    err.to_string()
}

fn offline_message(err: ManagementError) -> String {
    match err {
        ManagementError::Module(error) | ManagementError::Operation(error) => {
            text::offline_plugin_error(error).into()
        }
        ManagementError::ReadFixture | ManagementError::FixtureTooLarge => {
            format!("{err}。请重新选择 JSON 夹具。")
        }
        error => error.to_string(),
    }
}

type Report = Result<OfflineReport, ManagementError>;

enum OfflineRun {
    Check(ManagedPlugin),
    Test(ManagedPlugin, PathBuf),
    Rerun(ManagedPlugin, PathBuf),
}

struct OfflineRunResult {
    first: Report,
    test: Option<Report>,
    feedback: Feedback,
}

impl OfflineRun {
    fn execute(
        self,
        ctx: Option<&rigpanel_platform::PlatformContext>,
        log_level: plugins::LogLevel,
    ) -> OfflineRunResult {
        match self {
            Self::Check(plugin) => {
                let first = ctx
                    .ok_or(ManagementError::LocalData)
                    .and_then(|ctx| plugins::managed_snapshot_with(ctx, &plugin, None))
                    .and_then(|snapshot| check_worker(&snapshot, log_level));
                let feedback = match &first {
                    Ok(OfflineReport {
                        result: OfflineResult::Checked(result),
                        ..
                    }) => {
                        let capabilities = result
                            .capabilities
                            .iter()
                            .map(|&id| text::capability(id).to_owned())
                            .chain(
                                result
                                    .settings
                                    .iter()
                                    .map(|key| format!("setting.{}", key.id)),
                            )
                            .collect::<Vec<_>>()
                            .join("、");
                        Feedback::success(
                            "离线校验通过",
                            format!(
                                "{} 的脚本已通过检查。支持的功能为{capabilities}。",
                                result.plugin_id
                            ),
                        )
                    }
                    report => Feedback::error("离线校验未通过", offline_failure(report)),
                };
                OfflineRunResult {
                    first,
                    test: None,
                    feedback,
                }
            }
            Self::Test(plugin, path) => {
                let first = ctx
                    .ok_or(ManagementError::LocalData)
                    .and_then(|ctx| plugins::managed_snapshot_with(ctx, &plugin, Some(&path)))
                    .and_then(|snapshot| test_worker(&snapshot, log_level));
                let feedback = test_feedback(&first, None);
                OfflineRunResult {
                    first,
                    test: None,
                    feedback,
                }
            }
            Self::Rerun(plugin, path) => {
                let (version, snapshot) = match ctx
                    .ok_or(ManagementError::LocalData)
                    .and_then(|ctx| plugins::reload_snapshot_with(ctx, &plugin, &path))
                {
                    Ok((version, snapshot)) => {
                        (version.unwrap_or_else(|| "未声明".into()), snapshot)
                    }
                    Err(error) => {
                        return OfflineRunResult {
                            first: Err(error),
                            test: None,
                            feedback: Feedback::error("重载并重跑未通过", offline_message(error)),
                        };
                    }
                };
                let first = check_worker(&snapshot, log_level);
                if matches!(
                    &first,
                    Ok(OfflineReport {
                        result: OfflineResult::Checked(_),
                        ..
                    })
                ) {
                    let test = test_worker(&snapshot, log_level);
                    let feedback = test_feedback(&test, Some(&version));
                    OfflineRunResult {
                        first,
                        test: Some(test),
                        feedback,
                    }
                } else {
                    let detail = offline_failure(&first);
                    OfflineRunResult {
                        first,
                        test: None,
                        feedback: Feedback::error(
                            "重载并重跑未通过",
                            format!("版本 {version} 校验失败。{detail}"),
                        ),
                    }
                }
            }
        }
    }
}

fn offline_failure(report: &Report) -> String {
    offline_message(match report {
        Ok(OfflineReport {
            result: OfflineResult::Failed(error),
            ..
        }) => (*error).into(),
        Err(error) => *error,
        _ => ManagementError::OfflineResponse,
    })
}

fn test_feedback(report: &Report, version: Option<&str>) -> Feedback {
    let succeeded = if version.is_some() {
        "重载并重跑通过"
    } else {
        "离线测试通过"
    };
    let failed = if version.is_some() {
        "重载并重跑未通过"
    } else {
        "离线测试未通过"
    };
    let prefix = version.map_or_else(String::new, |version| format!("版本 {version}。"));
    let Ok(OfflineReport {
        result: OfflineResult::Tested(test),
        ..
    }) = report
    else {
        return Feedback::error(failed, format!("{prefix}{}", offline_failure(report)));
    };
    let total = test.cases.len();
    let failures: Vec<_> = test
        .cases
        .iter()
        .filter_map(|case| {
            let failure = case.outcome().err()?;
            let key = case.key();
            let name = match &key {
                rigpanel_platform::SettingKey::Standard(id) => text::capability(*id).into(),
                _ => key.display_name(),
            };
            Some(format!(
                "{}（{}）：{}",
                name,
                failure.phase.label(),
                text::offline_plugin_error(failure.error)
            ))
        })
        .collect();
    if failures.is_empty() {
        Feedback::success(
            succeeded,
            format!("{prefix}{} 的 {total} 项用例全部通过。", test.plugin_id),
        )
    } else {
        Feedback::error(
            failed,
            format!(
                "{prefix}{} 的 {total} 项用例中有 {} 项失败。\n{}",
                test.plugin_id,
                failures.len(),
                failures.join("\n")
            ),
        )
    }
}

fn check_worker(snapshot: &OfflineSnapshot, level: plugins::LogLevel) -> Report {
    #[cfg(test)]
    if let Some(worker) = std::env::var_os("RIGPANEL_SMOKE_WORKER") {
        return snapshot.check_with_worker(level, std::path::Path::new(&worker));
    }
    snapshot.check(level, None)
}

fn test_worker(snapshot: &OfflineSnapshot, log_level: plugins::LogLevel) -> Report {
    let options = OfflineOptions {
        log_level,
        trace: true,
    };
    #[cfg(test)]
    if let Some(worker) = std::env::var_os("RIGPANEL_SMOKE_WORKER") {
        return snapshot.test_with_worker(options, std::path::Path::new(&worker));
    }
    snapshot.test(options, None)
}

#[cfg(test)]
mod tests {
    use super::{
        FocusTarget, InitialScreenFocus, ScreenKind, initial_focus_for, return_focus_on_cancel,
        return_focus_on_complete,
    };

    #[test]
    fn initial_focus_lands_on_cancel_for_destructive_screens_and_device_name_for_template() {
        assert_eq!(
            initial_focus_for(ScreenKind::Delete),
            InitialScreenFocus::CancelButton
        );
        assert_eq!(
            initial_focus_for(ScreenKind::RemoveSource),
            InitialScreenFocus::CancelButton
        );
        assert_eq!(
            initial_focus_for(ScreenKind::ImportLocal),
            InitialScreenFocus::CancelButton
        );
        assert_eq!(
            initial_focus_for(ScreenKind::ImportSource),
            InitialScreenFocus::CancelButton
        );
        assert_eq!(
            initial_focus_for(ScreenKind::Permissions),
            InitialScreenFocus::CancelButton
        );
        assert_eq!(
            initial_focus_for(ScreenKind::Template),
            InitialScreenFocus::TemplateDeviceName
        );
        assert_eq!(
            initial_focus_for(ScreenKind::SourceForm),
            InitialScreenFocus::SourceUrlInput
        );
    }

    #[test]
    fn cancel_restores_trigger_focus_when_entry_exists_and_falls_back_to_page_when_missing() {
        let delete_btn = FocusTarget::DeleteLoaded("example.demo".into());
        assert_eq!(
            return_focus_on_cancel(&delete_btn, |_| true),
            FocusTarget::DeleteLoaded("example.demo".into())
        );
        assert_eq!(
            return_focus_on_cancel(&delete_btn, |_| false),
            FocusTarget::Page
        );
    }

    #[test]
    fn template_completion_and_cancel_both_restore_template_entry_focus() {
        let entry = FocusTarget::TemplateButton;
        assert_eq!(
            return_focus_on_cancel(&entry, |t| *t == FocusTarget::TemplateButton),
            FocusTarget::TemplateButton
        );
        assert_eq!(
            return_focus_on_complete(ScreenKind::Template, &entry, |_| true),
            FocusTarget::TemplateButton
        );
    }

    #[test]
    fn delete_completion_returns_to_page_while_delete_cancel_returns_to_plugin_delete_button() {
        let loaded_delete = FocusTarget::DeleteLoaded("example.demo".into());
        assert_eq!(
            return_focus_on_cancel(&loaded_delete, |t| *t == loaded_delete),
            loaded_delete
        );
        assert_eq!(
            return_focus_on_complete(ScreenKind::Delete, &loaded_delete, |_| false),
            FocusTarget::Page
        );

        let rejected_delete = FocusTarget::DeleteRejected("broken.rgp.luau".into());
        assert_eq!(
            return_focus_on_cancel(&rejected_delete, |t| *t == rejected_delete),
            rejected_delete
        );
        assert_eq!(
            return_focus_on_complete(ScreenKind::Delete, &rejected_delete, |_| false),
            FocusTarget::Page
        );
    }
}
