//! Glue for the transient panel and the longer-lived menu/worker. Closing
//! the view releases search fields and connection details, not the session.
use super::{Button, ButtonVariants, Event, IconName, Page, Panel, Sizable};
use crate::{
    platform::{self, ProxyAction as Action},
    ui::{ActiveView, Launcher},
};
use gpui::*;
use starter::proxy::{self, Command, Controller, DelayTargets, Run, Snapshot, Traffic};
use std::sync::Arc;

#[derive(Default)]
pub(in crate::ui) struct Host {
    controller: Option<Controller>,
    state: Arc<Snapshot>,
    traffic: Arc<Traffic>,
    pub(in crate::ui) panel: Option<Entity<Panel>>,
    subscription: Option<Subscription>,
    previous: ActiveView,
    original_size: Option<Size<Pixels>>,
}

impl Launcher {
    /// Capture the bundle from the sampled row. The monitor may reorder
    /// or remove a process while its menu is open.
    pub(in crate::ui) fn monitor_proxy_button(
        &self,
        path: Option<&std::path::Path>,
        cx: &Context<Self>,
    ) -> Option<Button> {
        let path = path
            .filter(|p| {
                p.is_absolute()
                    && p.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            })?
            .to_owned();
        Some(
            Button::new("monitor-proxy")
                .w_full()
                .justify_start()
                .ghost()
                .small()
                .icon(IconName::Globe)
                .label("设置应用代理")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.monitor_actions = None;
                    this.open_proxy(Page::Apps, String::new(), window, cx);
                    if let Some(panel) = &this.proxy.panel {
                        panel.update(cx, |panel, cx| panel.assign(path.clone(), window, cx));
                    }
                })),
        )
    }

    fn sync_proxy_title(&mut self) {
        let state = &self.proxy.state;
        if let Some(shell) = &mut self.shell {
            let show = state.prefs.menu_speed && state.run != Run::Off;
            shell.set_proxy_speed(show.then_some(self.proxy.traffic.rate));
        }
    }

    pub(in crate::ui) fn start_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (controller, snapshots) = match proxy::start(self.config_path.with_file_name("proxy")) {
            Ok(pair) => pair,
            Err(error) => {
                Arc::make_mut(&mut self.proxy.state).error =
                    Some(format!("代理初始化失败：{error}"));
                return;
            }
        };
        let samples = controller.traffic.clone();
        self.proxy.controller = Some(controller);
        self._subscriptions.push(cx.on_app_quit(|this, _| {
            let done = this.proxy.controller.as_ref().map(Controller::shutdown);
            async move {
                if let Some(done) = done {
                    let _ = done.recv().await;
                }
            }
        }));
        self.track_task(cx.spawn_in(window, async move |this, cx| {
            while let Ok(state) = snapshots.recv().await {
                if this
                    .update_in(cx, |this, window, cx| {
                        if let Some(shell) = &mut this.shell
                            && let Err(error) = shell.sync_proxy(&state)
                        {
                            this.status = format!("代理菜单更新失败：{error}");
                        }
                        if this.proxy.state.protected != state.protected {
                            let _ = this.clipboard_worker.try_send(
                                starter::clipboard::Command::ProtectSubscriptions(
                                    state.protected.clone(),
                                ),
                            );
                        }
                        this.proxy.state = Arc::new(state);
                        this.sync_proxy_title();
                        if let Some(panel) = &this.proxy.panel {
                            panel.update(cx, |panel, cx| {
                                panel.receive(this.proxy.state.clone(), window, cx)
                            });
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        self.track_task(cx.spawn_in(window, async move |this, cx| {
            while let Ok(sample) = samples.recv().await {
                if this
                    .update_in(cx, |this, _, cx| {
                        this.proxy.traffic = sample.clone();
                        this.sync_proxy_title();
                        if let Some(panel) = &this.proxy.panel {
                            panel.update(cx, |panel, cx| panel.traffic(sample, cx));
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn send_proxy(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        let sent = self
            .proxy
            .controller
            .as_ref()
            .is_some_and(|c| c.send(command).is_ok());
        if !sent {
            Arc::make_mut(&mut self.proxy.state).error =
                Some("代理未运行，请重新打开 Starter".into());
            if let Some(panel) = &self.proxy.panel {
                panel.update(cx, |panel, cx| {
                    panel.receive(self.proxy.state.clone(), window, cx)
                });
            }
        }
    }

    /// Quick actions from the menu don't raise a hidden launcher. Text commands
    /// do show their results. An ambiguous node name always opens search.
    pub(in crate::ui) fn proxy_action(
        &mut self,
        action: Action,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (page, query, command) = match action {
            Action::Open => (Page::Home, String::new(), None),
            Action::Nodes => (Page::Nodes, String::new(), None),
            Action::Usage => (Page::Usage, String::new(), None),
            Action::Connections => (Page::Connections, String::new(), None),
            Action::Apps(query) => (Page::Apps, query, None),
            Action::Rules => (Page::Rules, String::new(), None),
            Action::Sources => (Page::Sources, String::new(), None),
            Action::Settings => (Page::Settings, String::new(), None),
            Action::Run(run) => (Page::Home, String::new(), Some(Command::Run(run))),
            Action::Mode(mode) => (Page::Home, String::new(), Some(Command::Mode(mode))),
            Action::Select(id) => (Page::Nodes, String::new(), Some(Command::Select(id))),
            Action::Test => (
                Page::Nodes,
                String::new(),
                Some(Command::Test(DelayTargets::All)),
            ),
            Action::Speed => (
                Page::Home,
                String::new(),
                self.proxy.state.prefs.selected.clone().map(Command::Speed),
            ),
            Action::Update => (Page::Sources, String::new(), Some(Command::Update(None))),
            Action::Find(query) => {
                let needle = query.to_lowercase();
                let mut matches = self
                    .proxy
                    .state
                    .nodes
                    .iter()
                    .filter(|node| node.name.to_lowercase().contains(&needle));
                let chosen = matches.next().filter(|_| matches.next().is_none());
                (
                    Page::Nodes,
                    query,
                    chosen.map(|node| Command::Select(node.id.clone())),
                )
            }
        };
        if show
            || command.is_none()
            || matches!(command, Some(Command::Test(_) | Command::Run(Run::System)))
                && self.proxy.state.nodes.is_empty()
        {
            self.open_proxy(page, query, window, cx);
        }
        if let Some(command) = command {
            self.send_proxy(command, window, cx);
        }
    }

    fn open_proxy(
        &mut self,
        page: Page,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_uninstall_task() || self.uninstall_busy || self.power_busy {
            return;
        }
        self.set_monitor_sampling(false);
        self.activation_generation = self.activation_generation.wrapping_add(1);
        self.visible = true;
        if self.active_view != ActiveView::Proxy {
            self.proxy.previous = self.active_view;
            if self.shell.is_some() {
                self.proxy.original_size = Some(window.bounds().size);
                let available = window
                    .display(cx)
                    .map(|d| d.visible_bounds().size)
                    .unwrap_or(size(px(980.), px(710.)));
                let target = size(
                    (available.width - px(32.)).clamp(px(720.), px(960.)),
                    (available.height - px(36.)).clamp(px(560.), px(660.)),
                );
                platform::resize_centered(window, target, cx);
            }
        }
        if self.shell.is_some() {
            platform::show(window, cx);
        }
        self.active_view = ActiveView::Proxy;
        if let Some(panel) = &self.proxy.panel {
            panel.update(cx, |p, cx| p.open(page, query, window, cx));
        } else {
            let state = self.proxy.state.clone();
            let traffic = self.proxy.traffic.clone();
            let apps = self.catalog.process_apps();
            let icons = self.icons.clone();
            let panel = cx.new(|cx| Panel::new(state, traffic, apps, icons, window, cx));
            self.proxy.subscription =
                Some(
                    cx.subscribe_in(&panel, window, |this, _, event, window, cx| match event {
                        Event::Close => this.close_proxy(window, cx),
                        Event::Send(command) => this.send_proxy(command.clone(), window, cx),
                    }),
                );
            panel.update(cx, |panel, cx| panel.open(page, query, window, cx));
            self.proxy.panel = Some(panel);
        }
        cx.notify();
    }

    pub(in crate::ui) fn close_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.proxy.panel.take().is_none() {
            return;
        }
        self.proxy.subscription = None;
        if let Some(controller) = &self.proxy.controller {
            let _ = controller.send(Command::WatchConnections(false));
        }
        if let Some(size) = self.proxy.original_size.take() {
            platform::resize_centered(window, size, cx);
        }
        self.active_view = self.proxy.previous;
        match self.active_view {
            ActiveView::Settings if let Some(settings) = &self.settings => {
                settings.update(cx, |s, cx| s.focus(window, cx))
            }
            ActiveView::Workbench if let Some(panel) = &self.workbench => {
                panel.update(cx, |p, cx| p.focus(window, cx))
            }
            ActiveView::SoftwareUpdates if let Some(panel) = &self.software_panel => {
                panel.update(cx, |p, cx| p.focus(window, cx))
            }
            _ => {
                self.return_to_launcher_view();
                self.input.update(cx, |input, cx| input.focus(window, cx));
                self.search(cx);
            }
        }
        cx.notify();
    }
}
