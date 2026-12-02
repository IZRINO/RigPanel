use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use gpui_kit::{component::input::InputState, *};
use rigpanel_platform::plugin_management::{
    self as plugins, ImportDisposition, ImportPreview, ManagedPlugin, ManagementError,
    PermissionChange, PluginFile, PluginList, TemplateRequest,
};
use rigpanel_platform::{DeviceCategory, PowerSource};
use rigpanel_presentation as text;

mod native;
mod view;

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
}

pub(super) struct PluginManagement {
    focus: FocusHandle,
    import_focus: FocusHandle,
    cancel_focus: FocusHandle,
    results: Option<PluginList>,
    screen: Option<Screen>,
    busy: Option<&'static str>,
    feedback: Option<Feedback>,
}

impl EventEmitter<PluginManagementEvent> for PluginManagement {}

enum Screen {
    Import(Arc<ImportPreview>),
    Permissions(ManagedPlugin, PermissionChange),
    Delete(PluginFile),
    Template(TemplateForm),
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
    Feedback(Feedback),
    Changed(Feedback, Result<PluginList, ManagementError>),
    Cancelled,
}

impl Outcome {
    fn changed(feedback: Feedback) -> Self {
        Self::Changed(feedback, plugins::list())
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
    pub(super) fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut page = Self {
            focus,
            import_focus: cx.focus_handle(),
            cancel_focus: cx.focus_handle(),
            results: None,
            screen: None,
            busy: None,
            feedback: None,
        };
        page.reload(window, cx);
        page
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        if let Some(screen) = self.screen.take() {
            self.feedback = None;
            let restore = if matches!(screen, Screen::Import(_)) {
                &self.import_focus
            } else {
                &self.focus
            };
            restore.focus(window, cx);
            cx.notify();
        } else {
            cx.emit(PluginManagementEvent::Close);
        }
    }

    fn show(&mut self, screen: Screen, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Some(screen);
        self.feedback = None;
        self.cancel_focus.focus(window, cx);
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
                    Ok(Outcome::Listed(list)) => view.results = Some(list),
                    Ok(Outcome::Preview(preview)) => {
                        view.show(Screen::Import(Arc::new(preview)), window, cx);
                    }
                    Ok(Outcome::Changed(mut feedback, list)) => {
                        view.screen = None;
                        view.results = match list {
                            Ok(list) => Some(list),
                            Err(err) => {
                                feedback
                                    .detail
                                    .push_str(&format!("\n未能刷新插件列表。{err}"));
                                None
                            }
                        };
                        view.feedback = Some(feedback);
                        view.focus.focus(window, cx);
                        cx.emit(PluginManagementEvent::CatalogChanged);
                    }
                    Ok(Outcome::Feedback(feedback)) => view.feedback = Some(feedback),
                    Ok(Outcome::Cancelled) => {}
                    Err(error) => view.feedback = Some(Feedback::error(failure, error)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen.is_none() {
            self.start(
                "正在读取插件列表…",
                "未能读取插件列表",
                || plugins::list().map(Outcome::Listed).map_err(message),
                window,
                cx,
            );
        }
    }

    fn choose_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_with_selection(
            "正在选择并检查插件…",
            "未能预览插件",
            Selection::Package,
            |path| {
                plugins::preview_import(&path)
                    .map(Outcome::Preview)
                    .map_err(message)
            },
            window,
            cx,
        );
    }

    fn apply_import(
        &mut self,
        preview: Arc<ImportPreview>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start(
            "正在保存插件…",
            "未能保存插件",
            move || {
                let feedback = match plugins::commit_import(&preview).map_err(message)? {
                    ImportDisposition::New => Feedback::success("插件已导入", ""),
                    ImportDisposition::Replace { .. } => {
                        Feedback::success("插件已替换", "旧授权已失效。如需使用设备，请重新授权。")
                    }
                    ImportDisposition::AlreadyImported => {
                        Feedback::success("已导入相同插件", "现有插件与授权均已保留。")
                    }
                };
                Ok(Outcome::changed(feedback))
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
            PermissionChange::Allow => "插件操作已授权",
            PermissionChange::RevokeSettings => "已撤销设置权限",
            PermissionChange::RevokeAll => "已撤销全部权限",
        };
        self.start(
            "正在更新插件权限…",
            "未能更新插件权限",
            move || {
                plugins::set_permissions(&plugin, change).map_err(message)?;
                Ok(Outcome::changed(Feedback::success(done, "")))
            },
            window,
            cx,
        );
    }

    fn delete(&mut self, file: PluginFile, window: &mut Window, cx: &mut Context<Self>) {
        self.start(
            "正在删除插件…",
            "未能删除插件",
            move || match plugins::delete(&file) {
                Ok(()) => Ok(Outcome::changed(Feedback::success("插件已删除", ""))),
                Err(error @ ManagementError::DeletePackageAfterRevocation) => Ok(Outcome::changed(
                    Feedback::error("未能删除插件", message(error)),
                )),
                Err(error) => Err(message(error)),
            },
            window,
            cx,
        );
    }

    fn open_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(
            "正在打开插件目录…",
            "未能打开插件目录",
            || {
                let dir = plugins::plugin_directory().map_err(message)?;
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
        self.start(
            "正在生成模板…",
            "未能生成模板",
            move || {
                let path = plugins::create_template(&request).map_err(message)?;
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let detail =
                    format!("已生成 {name} 及 rigpanel.d.luau。填好模板中的设备信息后，刷新列表。");
                let feedback = match native::open(&path) {
                    Ok(()) => Feedback::success("插件模板已创建", detail),
                    Err(err) => Feedback::success("插件模板已创建", format!("{detail}\n{err}")),
                };
                Ok(Outcome::changed(feedback))
            },
            window,
            cx,
        );
    }

    fn check(&mut self, plugin: ManagedPlugin, window: &mut Window, cx: &mut Context<Self>) {
        self.start(
            "正在离线校验…",
            "离线校验未通过",
            move || {
                let result = check_worker(&plugin).map_err(offline_message)?;
                let capabilities = result
                    .capabilities
                    .iter()
                    .map(|&id| text::capability(id))
                    .collect::<Vec<_>>()
                    .join("、");
                let detail = format!(
                    "{} 的脚本已通过检查。声明功能为{capabilities}。",
                    result.plugin_id
                );
                Ok(Outcome::Feedback(Feedback::success("离线校验通过", detail)))
            },
            window,
            cx,
        );
    }

    fn test(&mut self, plugin: ManagedPlugin, window: &mut Window, cx: &mut Context<Self>) {
        self.start_with_selection(
            "正在选择夹具并运行离线测试…",
            "未能运行离线测试",
            Selection::Fixture,
            move |path| {
                let test = test_worker(&plugin, &path).map_err(offline_message)?;
                let total = test.cases.len();
                let failures: Vec<_> = test
                    .cases
                    .into_iter()
                    .filter_map(|case| {
                        let failure = case.outcome.err()?;
                        Some(format!(
                            "{}（{}）：{}",
                            text::capability(case.capability),
                            failure.phase.label(),
                            text::offline_plugin_error(failure.error)
                        ))
                    })
                    .collect();
                let feedback = if failures.is_empty() {
                    Feedback::success(
                        "离线测试通过",
                        format!("{} 的 {total} 项用例全部通过。", test.plugin_id),
                    )
                } else {
                    Feedback::error(
                        "离线测试未通过",
                        format!(
                            "{} 的 {total} 项用例中有 {} 项失败。\n{}",
                            test.plugin_id,
                            failures.len(),
                            failures.join("\n")
                        ),
                    )
                };
                Ok(Outcome::Feedback(feedback))
            },
            window,
            cx,
        );
    }

    fn copy_fingerprint(&mut self, hash: &str, cx: &mut Context<Self>) {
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
        error => error.to_string(),
    }
}

fn check_worker(plugin: &ManagedPlugin) -> Result<plugins::OfflineCheck, ManagementError> {
    #[cfg(test)]
    if let Some(worker) = std::env::var_os("RIGPANEL_SMOKE_WORKER") {
        return plugins::check_with_worker(plugin, Path::new(&worker));
    }
    plugins::check(plugin)
}

fn test_worker(
    plugin: &ManagedPlugin,
    fixture: &Path,
) -> Result<plugins::OfflineTest, ManagementError> {
    #[cfg(test)]
    if let Some(worker) = std::env::var_os("RIGPANEL_SMOKE_WORKER") {
        return plugins::test_with_worker(plugin, fixture, Path::new(&worker));
    }
    plugins::test(plugin, fixture)
}
