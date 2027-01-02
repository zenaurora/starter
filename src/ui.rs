mod clipboard_panel;
mod error_dialog;
mod launcher_commands;
mod lifecycle;
mod monitor_panel;
mod preview;
mod proxy_panel;
mod reminder_panel;
mod results_view;
mod search_scope;
mod settings_host;
mod software_host;
mod software_panel;
mod task_terminal;
#[cfg(test)]
mod tests;
mod uninstall_host;
mod uninstall_task;
mod updates_host;
mod wallpapers;
mod workbench;

use crate::{
    appearance,
    icons::Icons,
    platform::{self, Event as ShellEvent, Shell},
    settings::{self, Settings},
    worker,
};
use error_dialog::ErrorDialog;
use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_kit::TestSupportExt;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
};
use starter::{
    catalog::Catalog,
    clipboard,
    config::{self, Config},
    history::History,
    monitor, opening, reminders,
    search::{self, Candidate, Kind, Mode, Query},
    system_commands::{self, Action as BuiltinAction, Power},
    uninstall,
    updates::{self, Status as UpdateStatus},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

// 普通搜索界面失去窗口激活后，先等 150 ms 再复核是否隐藏。
// 原生窗口激活、Space 切换等过程可能短暂报告未激活，立即隐藏容易造成闪烁。
// timer 的等待会让出执行权，不会阻塞 UI 线程；实际复核时间还取决于调度。
const ACTIVATION_LOSS_GRACE: Duration = Duration::from_millis(150);

// Owns screen selection; panel entities and operation payloads remain cached separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ActiveView {
    #[default]
    Launcher,
    Settings,
    Workbench,
    Proxy,
    SoftwareUpdates,
    UninstallTask,
    PowerConfirmation,
    Reminder,
    UninstallConfirmation,
    ErrorDialog,
    ClipboardPreview,
}

#[derive(Debug, PartialEq, Eq)]
enum WindowAction {
    Hide,
    Close,
    Quit,
}

// These shortcuts take precedence over settings, dialogs and IME composition.
// With no tray or hotkey, a hidden launcher could be impossible to reopen.
fn window_action(key: &str, modifiers: Modifiers, shell_ready: bool) -> Option<WindowAction> {
    if !modifiers.platform || modifiers.shift || modifiers.alt {
        return None;
    }
    match key {
        "q" if !modifiers.control => Some(WindowAction::Quit),
        "w" if shell_ready => Some(WindowAction::Hide),
        "w" => Some(WindowAction::Close),
        _ => None,
    }
}

pub struct Launcher {
    input: Entity<InputState>,
    settings: Option<Entity<Settings>>,
    settings_subscription: Option<Subscription>,
    // Preserve a cached main view while Settings is open (the workbench can stay mounted).
    settings_return_view: Option<ActiveView>,
    workbench: Option<Entity<workbench::Workbench>>,
    proxy: proxy_panel::Host,
    active_view: ActiveView,
    workbench_subscription: Option<Subscription>,
    software_panel: Option<Entity<software_panel::SoftwarePanel>>,
    software_inventory: std::sync::Arc<starter::software_updates::Inventory>,
    software_subscription: Option<Subscription>,
    error_dialog: Option<Entity<ErrorDialog>>,
    error_dialog_subscription: Option<Subscription>,
    icons: Icons,
    // Rendered rows use this prefix frequently; resolve it once per launcher
    // instead of querying the environment and formatting a path for every row.
    home_display: String,
    config: Config,
    config_path: PathBuf,
    wallpaper_timer: Option<Task<()>>,
    // 持有托盘、全局快捷键管理器等系统资源，不是终端或命令行 shell。
    // Some 表示系统外壳已建立；None 时 hide() 会直接返回，避免窗口隐藏后难以再次呼出。
    // Some 不保证每个快捷键都注册成功，具体绑定仍可能有单独的警告。
    shell: Option<Shell>,
    history: History,
    clipboard_entries: Vec<clipboard::Entry>,
    clipboard_root: PathBuf,
    clipboard_preview: clipboard_panel::PreviewState,
    clipboard_worker: async_channel::Sender<clipboard::Command>,
    clipboard_restore_pending: bool,
    clipboard_hide_after_restore: bool,
    clipboard_error: Option<String>,
    uninstall_targets: Vec<uninstall::Target>,
    uninstall_confirmation: Option<uninstall::Target>,
    uninstall_busy: bool,
    uninstall_task: Option<Entity<uninstall_task::TaskPanel>>,
    uninstall_task_subscription: Option<Subscription>,
    power_confirmation: Option<Power>,
    power_busy: bool,
    reminder_entries: Vec<reminders::Entry>,
    reminder_worker: async_channel::Sender<reminders::Command>,
    reminder_panel: Option<Entity<reminder_panel::ReminderPanel>>,
    reminder_subscription: Option<Subscription>,
    reminder_draft: Option<reminders::Draft>,
    reminder_pending: bool,
    reminder_feedback: Option<String>,
    notification_warning: Option<String>,
    dashboard: monitor_panel::Dashboard,
    monitor_snapshot: Option<Arc<monitor::Snapshot>>,
    // Derived from the snapshot, query, and sort; reused across render passes.
    monitor_ranked: Arc<[usize]>,
    monitor_worker: Option<std::sync::mpsc::Sender<bool>>,
    monitor_sampling: bool,
    monitor_sort: monitor::Sort,
    monitor_selected: Option<String>,
    monitor_scroll: UniformListScrollHandle,
    monitor_actions: Option<monitor_panel::Actions>,
    dialog_focus: FocusHandle,
    catalog: Catalog,
    candidates: Vec<Candidate>,
    results: Vec<Candidate>,
    selected: usize,
    query: Query,
    generation: u64,
    catalog_generation: u64,
    worker: async_channel::Sender<worker::Command>,
    cancelled: Arc<AtomicBool>,
    scroll: UniformListScrollHandle,
    status: String,
    // Starter 维护的“已展开”逻辑状态。show()/打开设置等入口设为 true，hide() 设为 false。
    // 隐藏只是收起窗口，Launcher 实体、托盘和后台服务仍可继续存在。
    // 它不查询系统，也不保证窗口此刻已显示、位于当前 Space 或拿到了键盘焦点。
    // 因此 visible == true 与 window.is_window_active() == false 可以同时成立。
    visible: bool,
    // 窗口显示/隐藏与激活处理的代号，用来使过期的延迟隐藏请求失效。
    // 任务保存创建时的代号，醒来后只有代号仍一致，才允许继续检查是否隐藏。
    // 递增不会立刻终止旧任务；旧任务仍会醒来，但比较不通过就不会操作窗口。
    activation_generation: u64,
    window_base_size: Option<Size<Pixels>>,
    window_applied_size: Option<Size<Pixels>>,
    searching: bool,
    choosing_scope: bool,
    file_cache_timer: Option<Task<()>>,
    update_status: UpdateStatus,
    update_release: Option<(String, Vec<updates::Asset>)>,
    update_cancelled: Arc<AtomicBool>,
    _subscriptions: Vec<Subscription>,
    _tasks: Vec<Task<()>>,
}

/// External resources are injected once. Preview and tests use disconnected
/// senders and start neither native services nor background workers.
struct Services {
    shell: Option<Shell>,
    worker: async_channel::Sender<worker::Command>,
    icons: Icons,
    reminder_worker: async_channel::Sender<reminders::Command>,
    clipboard_worker: async_channel::Sender<clipboard::Command>,
    clipboard_root: PathBuf,
    monitor_worker: Option<std::sync::mpsc::Sender<bool>>,
}

impl Launcher {
    fn initial(
        input: Entity<InputState>,
        config: Config,
        config_path: PathBuf,
        history: History,
        services: Services,
        cx: &mut Context<Self>,
    ) -> Self {
        let Services {
            shell,
            worker,
            icons,
            reminder_worker,
            clipboard_worker,
            clipboard_root,
            monitor_worker,
        } = services;
        Self {
            input,
            settings: None,
            settings_subscription: None,
            settings_return_view: None,
            workbench: None,
            proxy: Default::default(),
            active_view: ActiveView::Launcher,
            workbench_subscription: None,
            software_panel: None,
            software_inventory: Default::default(),
            software_subscription: None,
            error_dialog: None,
            error_dialog_subscription: None,
            icons,
            home_display: dirs::home_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            config,
            config_path,
            wallpaper_timer: None,
            shell,
            history,
            clipboard_entries: Vec::new(),
            clipboard_root,
            clipboard_preview: Default::default(),
            clipboard_worker,
            clipboard_restore_pending: false,
            clipboard_hide_after_restore: false,
            clipboard_error: None,
            uninstall_targets: Vec::new(),
            uninstall_confirmation: None,
            uninstall_busy: false,
            uninstall_task: None,
            uninstall_task_subscription: None,
            power_confirmation: None,
            power_busy: false,
            reminder_entries: Vec::new(),
            reminder_worker,
            reminder_panel: None,
            reminder_subscription: None,
            reminder_draft: None,
            reminder_pending: false,
            reminder_feedback: None,
            notification_warning: None,
            dashboard: Default::default(),
            monitor_snapshot: None,
            monitor_ranked: Arc::from([]),
            monitor_worker,
            monitor_sampling: false,
            monitor_sort: monitor::Sort::default(),
            monitor_selected: None,
            monitor_scroll: UniformListScrollHandle::new(),
            monitor_actions: None,
            dialog_focus: cx.focus_handle(),
            catalog: Catalog::default(),
            candidates: Vec::new(),
            results: Vec::new(),
            selected: 0,
            query: Query::parse(""),
            generation: 0,
            catalog_generation: 0,
            worker,
            cancelled: Arc::new(AtomicBool::new(false)),
            scroll: UniformListScrollHandle::new(),
            status: String::new(),
            visible: true,
            activation_generation: 0,
            window_base_size: None,
            window_applied_size: None,
            searching: false,
            choosing_scope: false,
            file_cache_timer: None,
            update_status: UpdateStatus::Idle,
            update_release: None,
            update_cancelled: Arc::new(AtomicBool::new(false)),
            _subscriptions: Vec::new(),
            _tasks: Vec::new(),
        }
    }

    /// Forward worker messages on the UI thread until the channel or the
    /// owning window closes. The launcher stores the task to bound its lifetime.
    fn listen<T: 'static>(
        events: async_channel::Receiver<T>,
        window: &mut Window,
        cx: &mut Context<Self>,
        handle: fn(&mut Self, T, &mut Window, &mut Context<Self>),
    ) -> Task<()> {
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update_in(cx, |this, window, cx| handle(this, event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut error = None;
        let (config, config_path) = match config::load_or_create() {
            Ok(value) => value,
            Err(problem) => {
                error = Some(format!(
                    "配置读取失败：{problem:#}\n\n程序将使用默认设置运行。"
                ));
                (
                    Config::default(),
                    config::config_path().unwrap_or_else(|_| PathBuf::from("config.toml")),
                )
            }
        };
        appearance::apply(config.theme, &config, window, cx);
        let history_path = config_path.with_file_name("usage.json");
        let history = History::load(history_path.clone()).unwrap_or_else(|problem| {
            let msg = format!("使用记录读取失败：{problem:#}\n\n程序将使用空白历史记录。");
            if let Some(existing) = &mut error {
                existing.push_str("\n\n");
                existing.push_str(&msg);
            } else {
                error = Some(msg);
            }
            History::empty(history_path)
        });
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索应用、文件或命令，输入 / 查看全部")
        });
        input.update(cx, |state, cx| state.focus(window, cx));
        let input_focus = input.focus_handle(cx);
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { secondary, shift } => {
                    if *secondary {
                        this.reveal_selected(window, cx);
                    } else if *shift {
                        this.copy_selected(cx);
                    } else {
                        this.open_selected(window, cx);
                    }
                }
                _ => {}
            }),
            Self::observe_activation(window, cx),
            cx.on_focus(&input_focus, window, |_, _, cx| cx.notify()),
            cx.on_blur(&input_focus, window, |_, _, cx| cx.notify()),
        ];
        let (icons, icon_events) = Icons::new();
        let (worker, worker_events) = worker::start();
        let clipboard_root = config_path.with_file_name("clipboard");
        let (clipboard_worker, clipboard_events) =
            clipboard::start(clipboard_root.clone(), config.clipboard_history);
        let (reminder_worker, reminder_events) =
            reminders::start(config_path.with_file_name("reminders.json"));
        let (monitor_worker, monitor_events) = monitor::start();
        let (shell_sender, shell_events) = async_channel::unbounded();
        let setup = Shell::start(&config, shell_sender);
        let mut tasks = vec![
            Self::listen(reminder_events, window, cx, Self::reminder_event),
            Self::listen(clipboard_events, window, cx, Self::clipboard_event),
            Self::listen(monitor_events, window, cx, |this, snapshot, _, cx| {
                if this.monitor_sampling && this.visible && this.query.mode == Mode::Monitor {
                    this.receive_monitor_snapshot(snapshot);
                    cx.notify();
                }
            }),
            Self::listen(icon_events, window, cx, |this, icon, window, cx| {
                this.icons.insert(icon);
                for image in this.icons.trim(this.visible) {
                    cx.drop_image(image, Some(window));
                }
                if let Some(panel) = &this.software_panel {
                    panel.update(cx, |_, cx| cx.notify());
                }
                if let Some(panel) = &this.proxy.panel {
                    panel.update(cx, |_, cx| cx.notify());
                }
                cx.notify();
            }),
            Self::listen(worker_events, window, cx, |this, event, _, cx| {
                this.worker_event(event, cx)
            }),
            Self::listen(shell_events, window, cx, Self::shell_event),
        ];
        let shell = match setup {
            Ok(setup) => {
                if let Some(warning) = setup.warning {
                    error = Some(warning);
                }
                tasks.push(Self::listen(
                    setup.hotkey_events,
                    window,
                    cx,
                    |this, id, window, cx| {
                        if let Some(event) =
                            this.shell.as_ref().and_then(|shell| shell.event_for(id))
                        {
                            this.shell_event(event, window, cx);
                        }
                    },
                ));
                Some(setup.shell)
            }
            Err(problem) => {
                error = Some(format!("系统托盘初始化失败：{problem:#}。窗口会保持打开。"));
                None
            }
        };
        // Closing behaves like a launcher dismissal; the tray provides an explicit quit.
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            view.update(cx, |this, cx| {
                if this.shell.is_none() {
                    return true;
                }
                this.hide(window, cx);
                false
            })
            .unwrap_or(true)
        });

        let update_report = updates::take_report();
        if let Some(UpdateStatus::Failed(problem)) = &update_report {
            let message = format!("上次更新失败：{problem}\n\n已尝试恢复原应用。请在设置中重试。");
            if let Some(error) = &mut error {
                error.push_str(&format!("\n\n{message}"));
            } else {
                error = Some(message);
            }
        }
        let mut error_dialog = None;
        let mut error_dialog_subscription = None;
        if let Some(message) = error {
            let dialog = cx.new(|cx| ErrorDialog::new(message, window, cx));
            error_dialog_subscription =
                Some(
                    cx.subscribe_in(&dialog, window, |this, _, event, window, cx| match event {
                        error_dialog::Event::Close => {
                            this.error_dialog = None;
                            this.error_dialog_subscription = None;
                            this.active_view = ActiveView::Launcher;
                            this.focus_active_view(window, cx);
                            cx.notify();
                        }
                    }),
                );
            error_dialog = Some(dialog);
        }

        let services = Services {
            shell,
            worker,
            icons,
            reminder_worker,
            clipboard_worker,
            clipboard_root,
            monitor_worker: Some(monitor_worker),
        };
        let mut this = Self::initial(input, config, config_path, history, services, cx);
        if error_dialog.is_some() {
            this.active_view = ActiveView::ErrorDialog;
        }
        this.error_dialog = error_dialog;
        this.error_dialog_subscription = error_dialog_subscription;
        this.status = "正在读取应用列表…".into();
        this.update_status = update_report.unwrap_or_default();
        this._subscriptions = subscriptions;
        this._tasks = tasks;
        this.refresh_apps();
        this.start_proxy(window, cx);
        this.search(cx);
        this.schedule_wallpaper(window, cx);
        if this.config.auto_check_updates {
            this.check_updates(window, cx);
        }
        this.track_task(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(24 * 60 * 60))
                    .await;
                if this
                    .update_in(cx, |this, window, cx| {
                        if this.config.auto_check_updates {
                            this.check_updates(window, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        this
    }

    // Only an accepted request can supersede an in-flight scan. A full
    // channel otherwise makes the last deliverable catalog look stale.
    fn queue_catalog(&mut self, refresh: bool) -> bool {
        let generation = self.catalog_generation.wrapping_add(1);
        let command = if refresh {
            worker::Command::Refresh { generation }
        } else {
            worker::Command::Apps { generation }
        };
        if self.worker.try_send(command).is_err() {
            return false;
        }
        self.catalog_generation = generation;
        true
    }

    fn refresh_apps(&mut self) {
        self.queue_catalog(false);
    }

    fn refresh_all(&mut self, cx: &mut Context<Self>) {
        if self.queue_catalog(true) {
            self.status = "正在刷新应用与文件列表…".into();
            self.search(cx);
        } else {
            self.status = "刷新暂时繁忙，请稍后重试".into();
            cx.notify();
        }
    }

    fn worker_event(&mut self, event: worker::Event, cx: &mut Context<Self>) {
        match event {
            worker::Event::Apps {
                generation,
                catalog,
                uninstall_targets,
            } if generation == self.catalog_generation => {
                self.candidates = search::app_candidates(&catalog.apps, &self.config);
                self.catalog = catalog;
                if let Some(panel) = &self.proxy.panel {
                    panel.update(cx, |panel, cx| {
                        panel.set_apps(self.catalog.process_apps(), cx)
                    });
                }
                self.uninstall_targets = uninstall_targets;
                if let Some(settings) = &self.settings {
                    settings.update(cx, |settings, cx| {
                        settings.set_apps(self.catalog.apps.clone(), cx)
                    });
                }
                // Only the app list reads these candidates. Re-running `search` while
                // a Files/Content query is in flight would cancel the running disk
                // scan, clear the streamed results, reset the selection and replay the
                // identical query after another debounce delay.
                if matches!(self.query.mode, Mode::Apps | Mode::Uninstall) {
                    self.search(cx);
                } else {
                    // `recent` renders straight from `self.candidates`, so repaint.
                    cx.notify();
                }
            }
            worker::Event::Results {
                generation,
                candidates,
            } if generation == self.generation => {
                self.results.extend(candidates);
                cx.notify();
            }
            worker::Event::Done { generation, status } if generation == self.generation => {
                self.searching = false;
                self.status = status;
                cx.notify();
            }
            _ => {}
        }
    }

    fn open_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_software_panel();
        self.visible = true;
        self.activation_generation = self.activation_generation.wrapping_add(1);
        platform::show(window, cx);
        self.input.update(cx, |input, cx| {
            input.set_value("/monitor ", window, cx);
            input.focus(window, cx);
        });
        self.search(cx);
        self.sync_window_size(window, cx);
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_uninstall_task()
            || self.active_view == ActiveView::UninstallConfirmation
            || self.uninstall_busy
            || self.active_view == ActiveView::PowerConfirmation
            || self.power_busy
            || self.active_view == ActiveView::Reminder
        {
            return;
        }
        if self.query.mode == Mode::Clipboard {
            self.restore_clipboard(true, cx);
            return;
        }
        if self.query.mode == Mode::Monitor {
            self.open_monitor_actions(window, cx);
            return;
        }
        if self.query.mode == Mode::Uninstall {
            if let Some(candidate) = self.results.get(self.selected) {
                self.uninstall_confirmation = self
                    .uninstall_targets
                    .iter()
                    .find(|t| t.id == candidate.id)
                    .cloned();
                if self.uninstall_confirmation.is_some() {
                    self.active_view = ActiveView::UninstallConfirmation;
                }
                window.focus(&self.dialog_focus, cx);
                cx.notify();
            }
            return;
        }
        let Some(candidate) = self.results.get(self.selected).cloned() else {
            return;
        };
        if candidate.id == "reminder:create" {
            if let Some(draft) = self.reminder_draft.clone() {
                self.send_reminder(reminders::Command::Create(draft), cx);
            }
            return;
        }
        if candidate.kind == Kind::Reminder || candidate.id == "reminder:new" {
            let initial = if candidate.id == "reminder:new" {
                self.query.text.clone()
            } else {
                String::new()
            };
            self.open_reminders(&initial, window, cx);
            return;
        }
        if let Some(action) = system_commands::resolve(&candidate.id) {
            match action {
                BuiltinAction::Power(power) if power.requires_confirmation() => {
                    self.power_confirmation = Some(power);
                    self.active_view = ActiveView::PowerConfirmation;
                    window.focus(&self.dialog_focus, cx);
                    cx.notify();
                }
                BuiltinAction::Power(power) => self.execute_power(power, window, cx),
                BuiltinAction::Settings(setting) => match setting.open() {
                    Ok(()) => self.hide(window, cx),
                    Err(error) => {
                        self.status = format!("设置打开失败：{error:#}");
                        cx.notify();
                    }
                },
                BuiltinAction::Reminders => self.open_reminders("", window, cx),
                BuiltinAction::Search(mode) => self.select_mode(mode, window, cx),
                BuiltinAction::Preferences => self.open_settings(window, cx),
                BuiltinAction::Wallpapers => self.open_wallpapers(window, cx),
                BuiltinAction::ChangeWallpaper(step) => {
                    self.step_wallpaper(step, wallpapers::Trigger::Launcher, window, cx)
                }
                BuiltinAction::Monitor => self.open_monitor(window, cx),
                BuiltinAction::Proxy => {
                    let tail = system_commands::parse(&self.query.text)
                        .filter(|(action, _)| *action == BuiltinAction::Proxy)
                        .map_or("", |(_, tail)| tail);
                    let proxy_action = platform::ProxyAction::parse(tail);
                    let inline_toggle = matches!(
                        proxy_action,
                        platform::ProxyAction::Run(_) | platform::ProxyAction::Mode(_)
                    );
                    self.proxy_action(proxy_action, !inline_toggle, window, cx);
                }
                BuiltinAction::SoftwareUpdates => self.open_software_updates(window, cx),
                BuiltinAction::SoftwareUpdatesAll => self.open_software_updates_all(window, cx),
                BuiltinAction::Saved => self.open_workbench(workbench::Section::Saved, window, cx),
                BuiltinAction::Todos => self.open_workbench(workbench::Section::Todos, window, cx),
                BuiltinAction::Ports => self.open_workbench(workbench::Section::Ports, window, cx),
            }
            return;
        }
        let app = if candidate.kind == Kind::App {
            None
        } else {
            opening::application_for(
                &candidate.path,
                candidate.kind == Kind::Folder,
                &self.config,
            )
        };
        let result = opening::open(&candidate.path, app);
        self.finish_open(&candidate, result, window, cx);
    }

    fn finish_open(
        &mut self,
        candidate: &Candidate,
        result: anyhow::Result<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(problem) = result {
            self.status = format!("打开失败：{problem:#}");
            cx.notify();
            return;
        }
        if candidate.kind == Kind::App
            && self.query.mode == Mode::Apps
            && let Err(problem) = self.history.record_selection(
                &candidate.id,
                &self.query.text,
                std::iter::once(&candidate.title)
                    .chain(&candidate.aliases)
                    .map(String::as_str),
            )
        {
            self.status = format!("记录保存失败：{problem:#}");
        }
        self.hide(window, cx);
    }

    fn reveal_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.mode == Mode::Monitor {
            if self.monitor_actions.is_none() {
                self.reveal_monitor_selected(window, cx);
            }
            return;
        }
        if self.has_uninstall_task()
            || self.active_view == ActiveView::UninstallConfirmation
            || self.active_view == ActiveView::PowerConfirmation
            || self.power_busy
            || self.active_view == ActiveView::Reminder
        {
            return;
        }
        if let Some(candidate) = self.results.get(self.selected)
            && candidate.path.as_os_str().is_empty()
        {
            self.status = "这条记录没有可定位的文件".into();
            cx.notify();
            return;
        }
        if let Some(candidate) = self.results.get(self.selected) {
            match platform::reveal(&candidate.path) {
                Ok(()) => self.hide(window, cx),
                Err(problem) => {
                    self.status = format!("显示失败：{problem:#}");
                    cx.notify();
                }
            }
        }
    }

    fn copy_selected(&mut self, cx: &mut Context<Self>) {
        if self.query.mode == Mode::Monitor {
            if self.monitor_actions.is_none() {
                self.copy_monitor_selected(cx);
            }
            return;
        }
        if self.has_uninstall_task()
            || self.active_view == ActiveView::UninstallConfirmation
            || self.active_view == ActiveView::PowerConfirmation
            || self.power_busy
            || self.active_view == ActiveView::Reminder
        {
            return;
        }
        if self.query.mode == Mode::Clipboard {
            self.restore_clipboard(false, cx);
            return;
        }
        if let Some(candidate) = self.results.get(self.selected) {
            if candidate.path.as_os_str().is_empty() {
                self.status = "这项操作没有可复制的文件路径".into();
                cx.notify();
                return;
            }
            cx.write_to_clipboard(ClipboardItem::new_string(
                candidate.path.display().to_string(),
            ));
            self.status = "已复制路径".into();
            cx.notify();
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        // Layer 1: Global window actions always take precedence.
        if let Some(action) = window_action(&event.keystroke.key, modifiers, self.shell.is_some()) {
            cx.stop_propagation();
            match action {
                WindowAction::Quit => cx.quit(),
                WindowAction::Hide => self.hide(window, cx),
                WindowAction::Close => window.remove_window(),
            }
            return;
        }
        // Layer 2: Active full-screen panel or modal overlay delegation.
        if self.delegate_overlay_key_down(event, window, cx) {
            return;
        }
        // Layer 3: Launcher search bar and list navigation (respecting IME composition).
        let composing = self.input.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        });
        if composing {
            return;
        }
        if self.query.mode == Mode::Clipboard
            && !self.results.is_empty()
            && !event.is_held
            && ((event.keystroke.key == "y" && modifiers.platform)
                || (event.keystroke.key == "space"
                    && self.query.text.is_empty()
                    && self.input.read(cx).value().ends_with(' ')
                    && !modifiers.platform
                    && !modifiers.alt
                    && !modifiers.control))
        {
            self.expand_preview(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.query.mode == Mode::Monitor && self.monitor_key_down(event, window, cx) {
            return;
        }
        match event.keystroke.key.as_str() {
            "up" | "down" if !modifiers.alt && !modifiers.control && !modifiers.platform => {
                if !self.results.is_empty() {
                    self.selected = if event.keystroke.key == "down" {
                        (self.selected + 1).min(self.results.len() - 1)
                    } else {
                        self.selected.saturating_sub(1)
                    };
                    self.scroll
                        .scroll_to_item(self.selected, ScrollStrategy::Nearest);
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "escape" => {
                let value = self.input.read(cx).value();
                let next = if !self.query.text.is_empty() && self.query.mode != Mode::Apps {
                    self.query.mode.prefix()
                } else if !value.is_empty() {
                    ""
                } else {
                    self.hide(window, cx);
                    cx.stop_propagation();
                    return;
                };
                self.input
                    .update(cx, |input, cx| input.set_value(next, window, cx));
                self.search(cx);
                cx.stop_propagation();
            }
            "," if modifiers.platform || modifiers.control => {
                self.open_settings(window, cx);
                cx.stop_propagation();
            }
            "q" if modifiers.platform || modifiers.control => {
                cx.quit();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn delegate_overlay_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let modifiers = event.keystroke.modifiers;
        match self.active_view {
            ActiveView::SoftwareUpdates => {
                if (modifiers.platform || modifiers.control) && event.keystroke.key == "," {
                    self.open_settings(window, cx);
                    cx.stop_propagation();
                }
                return true;
            }
            ActiveView::UninstallTask => {
                if let Some(task) = &self.uninstall_task
                    && event.keystroke.key == "escape"
                    && task.read(cx).can_close()
                {
                    self.close_uninstall_task(window, cx);
                    cx.stop_propagation();
                }
                return true;
            }
            ActiveView::Settings
            | ActiveView::Proxy
            | ActiveView::Reminder
            | ActiveView::Workbench
            | ActiveView::ErrorDialog => return true,
            ActiveView::ClipboardPreview => {
                self.preview_key(event, window, cx);
                return true;
            }
            ActiveView::PowerConfirmation => {
                if let Some(power) = self.power_confirmation {
                    if event.keystroke.key == "escape" && !self.power_busy {
                        self.power_confirmation = None;
                        self.return_to_launcher_view();
                        self.focus_active_view(window, cx);
                        cx.notify();
                    } else if event.keystroke.key == "enter"
                        && (modifiers.platform || modifiers.control)
                        && !self.power_busy
                        && !event.is_held
                    {
                        self.execute_power(power, window, cx);
                    }
                    if event.keystroke.key != "tab" {
                        cx.stop_propagation();
                    }
                    return true;
                }
            }
            ActiveView::UninstallConfirmation => {
                if self.uninstall_confirmation.is_some() {
                    if event.keystroke.key == "escape" && !self.uninstall_busy {
                        self.uninstall_confirmation = None;
                        self.return_to_launcher_view();
                        self.focus_active_view(window, cx);
                        cx.notify();
                    }
                    // Enter cannot trigger a destructive operation from the search input.
                    if event.keystroke.key != "tab" {
                        cx.stop_propagation();
                    }
                    return true;
                }
            }
            ActiveView::Launcher => {}
        }
        if self.monitor_actions.is_some() {
            self.monitor_action_key_down(event, window, cx);
            return true;
        }
        if self.power_busy {
            cx.stop_propagation();
            return true;
        }
        false
    }

    fn render_panel(&self, child: impl IntoElement, cx: &Context<Self>) -> AnyElement {
        div()
            .size_full()
            .capture_key_down(cx.listener(Self::key_down))
            .child(child)
            .into_any_element()
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.update_cancelled.store(true, Ordering::Relaxed);
    }
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_window_size(window, cx);
        self.sync_preview(window, cx);
        match self.active_view {
            ActiveView::Launcher => {}
            ActiveView::Proxy => {
                if let Some(panel) = &self.proxy.panel {
                    return self.render_panel(panel.clone(), cx);
                }
            }
            ActiveView::Settings => {
                if let Some(settings) = &self.settings {
                    return self.render_panel(settings.clone(), cx);
                }
            }
            ActiveView::Workbench => {
                if let Some(panel) = &self.workbench {
                    return self.render_panel(panel.clone(), cx);
                }
            }
            ActiveView::SoftwareUpdates => {
                if let Some(panel) = &self.software_panel {
                    return self.render_panel(panel.clone(), cx);
                }
            }
            ActiveView::UninstallTask => {
                if let Some(task) = &self.uninstall_task {
                    return self.render_panel(task.clone(), cx);
                }
            }
            ActiveView::PowerConfirmation => {
                if self.power_confirmation.is_some() {
                    return self.power_dialog(cx);
                }
            }
            ActiveView::Reminder => {
                if let Some(panel) = &self.reminder_panel {
                    return self.render_panel(panel.clone(), cx);
                }
            }
            ActiveView::UninstallConfirmation => {
                if self.uninstall_confirmation.is_some() {
                    return self.uninstall_dialog(cx);
                }
            }
            ActiveView::ErrorDialog => {
                if let Some(dialog) = &self.error_dialog {
                    return self.render_panel(dialog.clone(), cx);
                }
            }
            ActiveView::ClipboardPreview => {
                if self.selected_entry().is_some() {
                    return self.preview_screen(cx);
                }
                self.close_preview(window, cx);
            }
        }
        if self.query.mode == Mode::Monitor {
            return self.monitor_screen(cx);
        }
        self.render_launcher(window, cx).into_any_element()
    }
}
