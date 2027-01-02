//! Native, transient control surface. Keeps view state and input focus here,
//! while the same worker serves the launcher and the menu when this is closed.
mod apps;
mod batch;
mod checks;
mod configuration;
mod connections;
mod criteria;
mod dashboard;
mod dns;
mod examples;
mod host;
mod lists;
mod nodes;
mod plan;
mod policies;
mod preferences;
mod routing;
mod services;
mod timing;

use crate::icons::Icons;
use gpui::{prelude::FluentBuilder, *};
use gpui_kit::{
    TestSupportExt,
    assets::IconName,
    component::{
        ActiveTheme, Disableable, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Input, InputEvent, InputState},
        switch::Switch,
    },
};
pub(super) use host::Host;
use starter::proxy::{DelayTargets, Group, GroupKind, Match, Refresh, Rule};
use starter::{
    catalog::Application,
    proxy::{AppMode, AppRule, Bytes, Command, Import, Mode, Run, Snapshot, Target, Traffic},
};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Home,
    Nodes,
    Sources,
    Apps,
    Rules,
    Connections,
    Usage,
    Settings,
}

impl Page {
    const ALL: [Self; 8] = [
        Self::Home,
        Self::Nodes,
        Self::Sources,
        Self::Apps,
        Self::Rules,
        Self::Connections,
        Self::Usage,
        Self::Settings,
    ];

    // Shortcuts match the visual sidebar order (⌘1..⌘8).
    const SHORTCUTS: [Self; 8] = Self::ALL;
    fn title(self) -> &'static str {
        match self {
            Self::Home => "总览",
            Self::Nodes => "代理节点",
            Self::Sources => "订阅配置",
            Self::Apps => "应用代理",
            Self::Rules => "网络规则",
            Self::Connections => "实时连接",
            Self::Usage => "流量统计",
            Self::Settings => "代理设置",
        }
    }
    fn icon(self) -> IconName {
        match self {
            Self::Home => IconName::LayoutDashboard,
            Self::Nodes => IconName::Globe,
            Self::Sources => IconName::FolderOpen,
            Self::Apps => IconName::AppWindow,
            Self::Rules => IconName::Network,
            Self::Connections => IconName::Activity,
            Self::Usage => IconName::ChartPie,
            Self::Settings => IconName::Settings2,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
enum Step {
    #[default]
    List,
    Assign(PathBuf),
    Rule(Option<usize>, Match),
    Choose(Option<usize>, Match),
    Sets,
    Batch,
    Retarget,
    Examples,
    Profiles,
    Review,
    Dns,
    Checks,
    Report(String),
    Group(Group),
    Source(String, Refresh),
    Preview(String, Arc<starter::proxy::Plan>, bool),
    Unmatched,
    Probe {
        seconds: u8,
        unified: bool,
    },
    Connection(u64),
    Closing(Vec<u64>),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Rank {
    #[default]
    Apps,
    Nodes,
    Dates,
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Period {
    #[default]
    Today,
    Week,
    Month,
    All,
}

enum Event {
    Close,
    Send(Command),
}

pub(super) struct Panel {
    state: Arc<Snapshot>,
    traffic: Arc<Traffic>,
    apps: Vec<Application>,
    icons: Icons,
    page: Page,
    step: Step,
    editor: Option<nodes::Editor>,
    set_editor: Option<criteria::SetEditor>,
    criteria: Vec<(String, String)>,
    set_return: Option<(Option<usize>, Match)>,
    allow_remote: bool,
    choosing_source: bool,
    search: Entity<InputState>,
    url: Entity<InputState>,
    port: Entity<InputState>,
    value: Entity<InputState>,
    saving: bool,
    focus: FocusHandle,
    _inputs: Vec<Subscription>,
    rows: Vec<usize>,
    cursor: usize,
    scroll: UniformListScrollHandle,
    by_delay: bool,
    batch: batch::Selection,
    checks: checks::Checks,
    examples: examples::Preview,
    review: routing::Review,
    dns: Option<dns::Editor>,
    connection_view: connections::View,
    configured_only: bool,
    app_query: String,
    app_draft: apps::Draft,
    rank: Rank,
    period: Period,
    usage_day: Option<chrono::NaiveDate>,
    reveal_password: bool,
    confirm: Option<String>,
    notice: Option<String>,
    error: Option<String>,
}

impl EventEmitter<Event> for Panel {}

impl Panel {
    fn new(
        state: Arc<Snapshot>,
        traffic: Arc<Traffic>,
        apps: Vec<Application>,
        icons: Icons,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索节点、协议或来源"));
        let url = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("订阅地址或节点链接")
        });
        let port =
            cx.new(|cx| InputState::new(window, cx).default_value(state.prefs.port.to_string()));
        let value = cx.new(|cx| InputState::new(window, cx));
        let inputs = vec![
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Change => this.filter(cx),
                InputEvent::PressEnter { .. } => this.activate(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&url, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    if matches!(this.step, Step::Source(..)) {
                        this.save_source(cx);
                    } else {
                        this.import_url(window, cx);
                    }
                }
            }),
            cx.subscribe(&port, |this, _, event, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.save_port(cx);
                }
            }),
        ];
        Self {
            state,
            traffic,
            apps,
            icons,
            page: Page::Home,
            step: Step::default(),
            editor: None,
            set_editor: None,
            criteria: Vec::new(),
            set_return: None,
            allow_remote: false,
            choosing_source: false,
            search,
            url,
            port,
            value,
            saving: false,
            focus: cx.focus_handle(),
            _inputs: inputs,
            rows: vec![],
            cursor: 0,
            scroll: UniformListScrollHandle::new(),
            by_delay: false,
            batch: batch::Selection::default(),
            checks: checks::Checks::default(),
            examples: examples::Preview::default(),
            review: routing::Review::default(),
            dns: None,
            connection_view: connections::View::default(),
            configured_only: false,
            app_query: String::new(),
            app_draft: apps::Draft::default(),
            rank: Rank::default(),
            period: Period::default(),
            usage_day: None,
            reveal_password: false,
            confirm: None,
            notice: None,
            error: None,
        }
    }

    fn open(&mut self, page: Page, query: String, window: &mut Window, cx: &mut Context<Self>) {
        if (self.page == Page::Connections) != (page == Page::Connections) {
            cx.emit(Event::Send(Command::WatchConnections(
                page == Page::Connections,
            )));
        }
        self.page = page;
        self.dns = None;
        self.review = routing::Review::default();
        self.batch = batch::Selection::default();
        self.checks = checks::Checks::default();
        self.connection_view = connections::View::default();
        self.set_editor = None;
        self.criteria.clear();
        self.set_return = None;
        self.allow_remote = false;
        self.choosing_source = false;
        if page == Page::Apps && !query.is_empty() {
            self.configured_only = false;
        }
        self.usage_day = None;
        self.step = Step::List;
        self.editor = None;
        self.saving = false;
        self.confirm = None;
        self.reveal_password = false;
        self.notice = None;
        self.error = None;
        self.url.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_masked(true, window, cx);
            input.set_placeholder("订阅地址或节点链接", window, cx);
        });
        self.reset_search(query, window, cx);
    }

    fn go(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.open(page, String::new(), window, cx);
    }

    fn finish_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.step, Step::Assign(_)) {
            let app_query = std::mem::take(&mut self.app_query);
            self.step = Step::List;
            self.saving = false;
            self.error = None;
            self.confirm = None;
            self.reset_search(app_query, window, cx);
        } else {
            self.go(self.page, window, cx);
        }
    }

    fn reset_search(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = match (&self.step, self.page) {
            (Step::List, Page::Apps) => "搜索应用、模式或出口",
            (Step::Choose(..), _) => "搜索地区、站点分类或规则集",
            (_, Page::Connections) => "搜索进程、域名或节点",
            _ => "搜索节点、协议或来源",
        };
        self.search.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value(query, window, cx);
        });
        self.filter(cx);
        self.focus(window, cx);
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = &self.set_editor {
            editor.name.update(cx, |input, cx| input.focus(window, cx));
        } else if let Some(editor) = &self.editor {
            editor.name.update(cx, |field, cx| field.focus(window, cx));
        } else if matches!(
            self.step,
            Step::Group(_)
                | Step::Rule(..)
                | Step::Source(..)
                | Step::Profiles
                | Step::Probe { .. }
        ) {
            self.value.update(cx, |field, cx| field.focus(window, cx));
        } else if self.uses_search() {
            self.search.update(cx, |input, cx| input.focus(window, cx));
        } else if self.page == Page::Sources && self.step == Step::List {
            self.url.update(cx, |input, cx| input.focus(window, cx));
        } else {
            window.focus(&self.focus, cx);
        }
    }

    fn uses_search(&self) -> bool {
        if matches!(self.step, Step::Assign(_)) {
            return self.app_draft.uses_proxy();
        }
        self.editor.is_none()
            && !self.choosing_source
            && self.set_editor.is_none()
            && !matches!(
                self.step,
                Step::Connection(_)
                    | Step::Sets
                    | Step::Batch
                    | Step::Examples
                    | Step::Profiles
                    | Step::Review
                    | Step::Checks
                    | Step::Report(_)
            )
            && (matches!(self.page, Page::Nodes | Page::Connections | Page::Apps)
                || self.page == Page::Rules && self.step != Step::List)
    }

    fn receive(&mut self, state: Arc<Snapshot>, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.prefs.port != state.prefs.port {
            self.port.update(cx, |field, cx| {
                field.set_value(state.prefs.port.to_string(), window, cx)
            });
        }
        if state.lan != self.state.lan {
            self.reveal_password = false;
        }
        let changed = self.state.revision != state.revision;
        self.notice = state.message.clone();
        self.error = None;
        self.state = state;
        if changed {
            self.batch.prune(&self.state);
        }
        if self.saving && !self.state.busy && (changed || self.state.error.is_some()) {
            self.saving = false;
            if self.state.error.is_none() {
                if self.step == Step::Profiles {
                    self.open_profiles(window, cx);
                } else if self.set_editor.take().is_some() {
                    self.step = Step::Sets;
                    self.focus(window, cx);
                } else {
                    self.finish_step(window, cx);
                }
            }
        }
        self.rebuild(cx);
        cx.notify();
    }

    fn traffic(&mut self, traffic: Arc<Traffic>, cx: &mut Context<Self>) {
        self.traffic = traffic;
        if self.page == Page::Connections {
            self.rebuild(cx);
        }
        cx.notify();
    }

    pub(super) fn set_apps(&mut self, apps: Vec<Application>, cx: &mut Context<Self>) {
        self.apps = apps;
        self.rebuild(cx);
        cx.notify();
    }

    fn send(&mut self, command: Command, cx: &mut Context<Self>) {
        self.confirm = None;
        self.error = None;
        self.notice = None;
        cx.emit(Event::Send(command));
        cx.notify();
    }

    fn fail(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        cx.notify();
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.confirm.take().is_some()
            || matches!(self.step, Step::Report(_)) && self.checks.selection.take().is_some()
        {
            cx.notify();
        } else if self.set_editor.take().is_some() {
            self.error = None;
            self.saving = false;
            self.focus(window, cx);
            cx.notify();
        } else if self.choosing_source {
            self.choosing_source = false;
            self.focus(window, cx);
            cx.notify();
        } else if self.step == Step::Sets
            && let Some((index, kind)) = self.set_return.take()
        {
            self.choose_criterion(index, kind, window, cx);
        } else if let Step::Choose(index, kind) = self.step {
            self.step = Step::Rule(index, kind);
            self.reset_search(String::new(), window, cx);
        } else if matches!(
            self.step,
            Step::Batch | Step::Checks | Step::Report(_) | Step::Retarget
        ) {
            self.leave_batch_step(window, cx);
        } else if self.step == Step::Review {
            self.open_profiles(window, cx);
        } else if self.usage_day.take().is_some() {
            self.rank = Rank::Dates;
            cx.notify();
        } else if self.editor.take().is_some() {
            self.saving = false;
            self.error = None;
            self.focus(window, cx);
            cx.notify();
        } else if matches!(self.step, Step::Connection(_) | Step::Closing(_)) {
            self.step = Step::List;
            self.focus(window, cx);
            cx.notify();
        } else if self.step == Step::List && self.batch.active {
            self.toggle_batch(cx);
        } else if self.step != Step::List {
            self.finish_step(window, cx);
        } else if self.uses_search() && !self.search.read(cx).value().is_empty() {
            self.reset_search(String::new(), window, cx);
        } else {
            cx.emit(Event::Close);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        if key == "escape" {
            self.back(window, cx);
        } else if event.keystroke.modifiers.platform
            && key == "enter"
            && matches!(self.step, Step::Assign(_))
        {
            self.save_app(cx);
        } else if event.keystroke.modifiers.platform
            && key == "r"
            && (self.dashboard_visible() || matches!(self.step, Step::Report(_)))
        {
            self.test_visible_services(cx);
        } else if event.keystroke.modifiers.platform && key == "f" && self.uses_search() {
            self.search.update(cx, |input, cx| input.focus(window, cx));
        } else if event.keystroke.modifiers.platform
            && let Ok(index) = key.parse::<usize>()
            && let Some(page) = Page::SHORTCUTS.get(index.wrapping_sub(1))
        {
            self.go(*page, window, cx);
        } else if self.uses_search() && matches!(key, "up" | "down") && !self.rows.is_empty() {
            self.cursor = if key == "up" {
                self.cursor.saturating_sub(1)
            } else {
                (self.cursor + 1).min(self.rows.len() - 1)
            };
            self.scroll
                .scroll_to_item(self.cursor, ScrollStrategy::Nearest);
            cx.notify();
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn sidebar(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let run = self.state.run;
        let running = run != Run::Off;
        div()
            .w(px(176.))
            .h_full()
            .flex_shrink_0()
            .bg(theme.muted)
            .border_r_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .p_3()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(52.))
                    .gap_1()
                    .mb_2()
                    .child(
                        Button::new("proxy-back")
                            .ghost()
                            .icon(IconName::ChevronLeft)
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("网络代理"),
                    ),
            )
            .children(Page::ALL.map(|page| {
                let active = self.page == page;
                div()
                    .id(("proxy-page", page as usize))
                    .test_support()
                    .w_full()
                    .h(px(37.))
                    .rounded_md()
                    .flex()
                    .gap_3()
                    .px_3()
                    .items_center()
                    .cursor_pointer()
                    .when(active, |el| {
                        el.bg(theme.accent)
                            .text_color(theme.primary)
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!active, |el| el.hover(|el| el.bg(theme.accent)))
                    .child(Icon::new(page.icon()).with_size(px(16.)))
                    .child(div().flex_1().child(page.title()))
                    .when(page == Page::Nodes && !self.state.nodes.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .child(self.state.nodes.len().to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.go(page, window, cx)))
            }))
            .child(div().flex_1())
            .child(
                div()
                    .mx_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_3()
                    .pb_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(self.state.recovery_pending, |d| {
                        d.child(
                            Button::new("proxy-recover")
                                .small()
                                .label("重试恢复网络设置")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.send(Command::Run(Run::Off), cx)
                                })),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child("系统代理")
                            .child(
                                Switch::new("proxy-system")
                                    .checked(run == Run::System)
                                    .disabled(self.state.busy && !running)
                                    .on_change(cx.listener(|this, checked, window, cx| {
                                        if *checked && this.state.nodes.is_empty() {
                                            this.go(Page::Sources, window, cx);
                                            this.fail("开启前请先添加节点", cx);
                                        } else {
                                            this.send(
                                                Command::Run(if *checked {
                                                    Run::System
                                                } else {
                                                    Run::Off
                                                }),
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_color(theme.muted_foreground)
                            .text_size(px(12.))
                            .child(div().size(px(7.)).rounded_full().bg(if running {
                                theme.success
                            } else {
                                theme.muted_foreground
                            }))
                            .child(match run {
                                Run::Off => "内核已停止",
                                Run::Local => "仅本地代理",
                                Run::System => "系统代理运行中",
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(format!("127.0.0.1:{}", self.state.prefs.port)),
                    ),
            )
            .into_any_element()
    }

    fn dashboard_visible(&self) -> bool {
        self.page == Page::Home
            && self.step == Step::List
            && self.editor.is_none()
            && self.state.selected().is_some()
    }

    fn step_label(&self) -> Option<&'static str> {
        if self.set_editor.is_some() {
            return Some("编辑规则集");
        }
        if self.dns.is_some() {
            return Some("DNS 与 Hosts");
        }
        if self.choosing_source {
            return Some("选择订阅来源");
        }
        if self.editor.is_some() {
            return Some("编辑节点");
        }
        match &self.step {
            Step::List => None,
            Step::Assign(_) => Some("分流设置"),
            Step::Rule(None, _) => Some("新建规则"),
            Step::Rule(Some(_), _) => Some("编辑规则"),
            Step::Choose(_, _) => Some("选择匹配目标"),
            Step::Sets => Some("规则集"),
            Step::Batch => Some("批量操作"),
            Step::Retarget => Some("切换目标"),
            Step::Examples => Some("推荐方案"),
            Step::Profiles => Some("分流方案"),
            Step::Review => Some("确认修改"),
            Step::Dns => Some("DNS 与 Hosts"),
            Step::Checks => Some("批量检测"),
            Step::Report(_) => Some("服务与诊断"),
            Step::Group(_) => Some("策略组"),
            Step::Source(_, _) => Some("订阅设置"),
            Step::Preview(_, _, _) => Some("预览方案"),
            Step::Unmatched => Some("未匹配流量"),
            Step::Probe { .. } => Some("延迟测试设置"),
            Step::Connection(_) => Some("连接详情"),
            Step::Closing(_) => Some("关闭连接"),
        }
    }

    fn header(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let breadcrumb = self.step_label();
        div()
            .w_full()
            .h(px(68.))
            .flex_shrink_0()
            .flex()
            .gap_2()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(21.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(breadcrumb.is_some(), |el| {
                                el.text_color(theme.muted_foreground)
                                    .font_weight(FontWeight::MEDIUM)
                            })
                            .child(self.page.title()),
                    )
                    .when_some(breadcrumb, |row, label| {
                        row.child(
                            Icon::new(IconName::ChevronRight)
                                .with_size(px(15.))
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_size(px(17.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(label),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .p(px(3.))
                    .gap(px(2.))
                    .rounded_lg()
                    .bg(if self.dashboard_visible() {
                        theme.border.opacity(0.5)
                    } else {
                        theme.muted
                    })
                    .children(Mode::ALL.map(|mode| {
                        Button::new(("proxy-mode", mode as usize))
                            .small()
                            .ghost()
                            .w(px(54.))
                            .label(mode.label())
                            .disabled(self.state.busy)
                            .when(self.state.prefs.mode == mode, |b| {
                                b.bg(theme.background).text_color(theme.primary)
                            })
                            .on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.send(Command::Mode(mode), cx)
                                }),
                            )
                    })),
            )
            .into_any_element()
    }

    fn footer(&self, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let error = self
            .error
            .as_ref()
            .or(self.state.error.as_ref())
            .or(self.traffic.error.as_ref());
        let down = format!("↓ {}/s", bytes(self.traffic.rate.down));
        let up = format!("↑ {}/s", bytes(self.traffic.rate.up));
        div()
            .w_full()
            .flex()
            .items_center()
            .gap_3()
            .min_h(px(40.))
            .py_2()
            .flex_shrink_0()
            .border_t_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(error.is_some(), |el| el.text_color(theme.danger))
                    .child(error.or(self.notice.as_ref()).cloned().unwrap_or_else(|| {
                        if self.state.busy {
                            return "正在处理…".into();
                        }
                        if self.state.testing {
                            return "测速进行中…".into();
                        }
                        match self.state.prefs.mode {
                            Mode::Direct => "直连模式 · 所有接入的连接直连".into(),
                            Mode::Global => "全局模式 · 所有接入的连接走当前节点".into(),
                            Mode::Rule => format!(
                                "规则模式 · 未匹配流量 → {}",
                                self.state.target_label(&self.state.prefs.unmatched)
                            ),
                        }
                    })),
            )
            .when(error.is_none(), |el| el.child(down).child(up))
            .into_any_element()
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let body = if let Some(editor) = &self.set_editor {
            self.set_form(editor, cx)
        } else if let Some(editor) = &self.dns {
            self.dns_page(editor, cx)
        } else if self.step == Step::Profiles {
            self.profiles_page(cx)
        } else if self.step == Step::Review {
            self.review_page(cx)
        } else if self.step == Step::Examples {
            self.examples_page(cx)
        } else if self.step == Step::Batch {
            self.batch_page(cx)
        } else if self.step == Step::Checks {
            self.checks_page(cx)
        } else if let Step::Report(ref id) = self.step {
            self.report_page(id, viewport, cx)
        } else if self.step == Step::Sets {
            self.sets_page(cx)
        } else if self.choosing_source {
            self.member_sources(cx)
        } else if let Step::Choose(_, kind) = self.step {
            self.criteria_page(kind, cx)
        } else if let Step::Connection(id) = self.step {
            self.connection_details(id, cx)
        } else if let Some(editor) = &self.editor {
            self.node_form(editor, cx)
        } else {
            match self.page {
                Page::Home => self.home(viewport, cx),
                Page::Nodes | Page::Connections | Page::Rules | Page::Apps => {
                    self.list(viewport.width < px(820.), cx)
                }
                Page::Sources => self.sources(cx),
                Page::Usage => self.usage(cx),
                Page::Settings => self.settings(cx),
            }
        };
        let theme = cx.theme();
        div()
            .id("proxy-panel")
            .test_support()
            .size_full()
            .overflow_hidden()
            .flex()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key_down))
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(14.))
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .px_5()
                    .when(self.dashboard_visible(), |el| el.bg(theme.muted))
                    .child(self.header(cx))
                    .child(div().flex_1().min_h_0().child(body))
                    .child(self.footer(cx)),
            )
    }
}

fn local_date(seconds: i64, format: &str) -> Option<String> {
    chrono::DateTime::from_timestamp(seconds, 0).map(|date| {
        date.with_timezone(&chrono::Local)
            .format(format)
            .to_string()
    })
}

fn bytes(value: u64) -> String {
    let mut size = value as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        if size < 1024. {
            break;
        }
        size /= 1024.;
        unit = next;
    }
    if unit == "B" {
        format!("{value} B")
    } else {
        format!("{size:.1} {unit}")
    }
}

// The row, keyboard cursor and selected node all have their own background.
// Give the actual click target a distinct hover and pressed state on all three.
fn action_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let theme = cx.theme();
    Button::new(id)
        .small()
        .custom(
            ButtonCustomVariant::new(cx)
                .foreground(theme.foreground)
                .hover(theme.primary)
                .hover_foreground(theme.primary_foreground)
                .active(theme.primary_active),
        )
        .active(|state| state.text_color(theme.primary_foreground))
        .bg(theme.background)
        .border_1()
        .border_color(theme.border)
        .rounded(px(8.))
        .cursor_pointer()
        .h(px(30.))
}

fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_size(px(12.))
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn empty(text: &'static str, cx: &App) -> Div {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

#[cfg(test)]
mod tests;
