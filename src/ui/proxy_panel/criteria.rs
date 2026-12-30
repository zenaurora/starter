//! Visual selectors for the exact categories supplied to Concord. Only the
//! code or set name is persisted; Chinese descriptions are a search aid.
use super::*;
use starter::proxy::{Behavior, RuleSet, SetSource, regions, sites};

const COMMON_IP: &[&str] = &[
    "CN", "HK", "US", "JP", "SG", "TW", "LAN", "GB", "DE", "KR", "FR", "CA", "AU",
];
const COMMON_SITES: &[(&str, &str)] = &[
    ("openai", "ChatGPT · OpenAI"),
    ("telegram", "Telegram"),
    ("steam", "Steam 游戏"),
    ("apple", "Apple · 苹果"),
    ("cn", "中国大陆站点"),
    ("geolocation-!cn", "海外站点"),
    ("google", "Google · 谷歌"),
    ("github", "GitHub"),
    ("youtube", "YouTube"),
    ("netflix", "Netflix"),
    ("anthropic", "Claude · Anthropic"),
    ("category-ai-!cn", "海外 AI 服务"),
    ("category-ads-all", "广告"),
    ("microsoft", "Microsoft · 微软"),
    ("google-gemini", "Gemini"),
];

pub(super) fn describe(kind: Match, value: &str) -> String {
    let name = match kind.base() {
        Match::GeoIp => regions()
            .find(|(code, _)| code.eq_ignore_ascii_case(value))
            .map(|(_, name)| name),
        Match::GeoSite => COMMON_SITES
            .iter()
            .find(|(code, _)| code.eq_ignore_ascii_case(value))
            .map(|(_, name)| *name),
        _ => None,
    };
    name.filter(|n| !n.eq_ignore_ascii_case(value))
        .map_or_else(|| value.into(), |n| format!("{n}  ·  {value}"))
}

pub(super) struct SetEditor {
    pub name: Entity<InputState>,
    entry: Entity<InputState>,
    web: Entity<InputState>,
    kind: Behavior,
    mode: InputMode,
    entries: Arc<Vec<String>>,
    existing: bool,
    from_url: bool,
    file: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InputMode {
    Local,
    Web,
    File,
}

impl Panel {
    pub(super) fn select_kind(
        &mut self,
        index: Option<usize>,
        kind: Match,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = index
            .and_then(|i| self.state.prefs.network_rules.get(i))
            .filter(|r| r.kind.base() == kind.base())
            .map(|r| r.value.clone())
            .unwrap_or_default();
        self.value.update(cx, |field, cx| {
            field.set_placeholder(kind.example(), window, cx);
            field.set_value(value, window, cx);
        });
        self.step = Step::Rule(index, kind);
        if matches!(kind.base(), Match::GeoIp | Match::GeoSite | Match::RuleSet) {
            self.choose_criterion(index, kind, window, cx);
        } else {
            self.focus(window, cx);
            cx.notify();
        }
    }

    pub(super) fn choose_criterion(
        &mut self,
        index: Option<usize>,
        kind: Match,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.criteria = match kind.base() {
            Match::GeoIp => {
                let mut all = regions()
                    .map(|(code, label)| (code.into(), label.into()))
                    .collect::<Vec<(String, String)>>();
                all.sort_by_key(|(code, _)| {
                    COMMON_IP
                        .iter()
                        .position(|&popular| popular == code)
                        .unwrap_or(1000)
                });
                all
            }
            Match::GeoSite => {
                let mut all = sites()
                    .iter()
                    .map(|code| {
                        let label = COMMON_SITES
                            .iter()
                            .find(|(id, _)| id == code)
                            .map_or("站点分类", |(_, label)| *label);
                        (code.clone(), label.to_owned())
                    })
                    .collect::<Vec<_>>();
                all.sort_by_key(|(code, _)| {
                    COMMON_SITES
                        .iter()
                        .position(|(popular, _)| popular == code)
                        .unwrap_or(1000)
                });
                all
            }
            _ => self
                .state
                .prefs
                .rule_sets
                .iter()
                .map(|set| {
                    (
                        set.name.clone(),
                        format!("{} · {} 条", set.behavior.label(), set.entries.len()),
                    )
                })
                .collect(),
        };
        self.step = Step::Choose(index, kind);
        self.reset_search(String::new(), window, cx);
    }

    pub(super) fn pick_criterion(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Step::Choose(index, kind) = self.step
            && let Some((key, _)) = self.criteria.get(i)
        {
            self.value
                .update(cx, |field, cx| field.set_value(key.clone(), window, cx));
            self.step = Step::Rule(index, kind);
            self.reset_search(String::new(), window, cx);
            self.search.update(cx, |field, cx| field.focus(window, cx));
        }
    }

    pub(super) fn criterion_input(
        &self,
        index: Option<usize>,
        kind: Match,
        cx: &Context<Self>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.value).cleanable(true)),
            )
            .when(
                matches!(kind.base(), Match::GeoIp | Match::GeoSite | Match::RuleSet),
                |d| {
                    d.child(
                        Button::new("criterion-list")
                            .label("从列表选择")
                            .small()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_criterion(index, kind, window, cx)
                            })),
                    )
                },
            )
            .when(matches!(kind.base(), Match::GeoIp | Match::RuleSet), |d| {
                d.child(muted("仅已有 IP", cx)).child(
                    Switch::new("no-resolve")
                        .checked(kind.no_resolve())
                        .on_change(cx.listener(move |this, on, _, cx| {
                            let next = match (kind.base(), *on) {
                                (Match::GeoIp, true) => Match::GeoIpNoResolve,
                                (Match::RuleSet, true) => Match::RuleSetNoResolve,
                                (kind, _) => kind,
                            };
                            this.step = Step::Rule(index, next);
                            cx.notify();
                        })),
                )
            })
    }

    pub(super) fn criteria_page(&self, kind: Match, cx: &Context<Self>) -> AnyElement {
        let info = match kind.base() {
            Match::GeoIp => "按目标 IP 所属地区匹配。常用地区排在前面。",
            Match::GeoSite => "按目标域名所属分类匹配。数据随应用安装，无需联网。",
            _ => "选择一份本地规则集。更新内容后，引用它的规则会同步生效。",
        };
        let page = div()
            .size_full()
            .pb_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.back_button(cx))
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!(
                                "选择 {}   ·   {}",
                                kind.base().label(),
                                self.rows.len()
                            )),
                    )
                    .when(kind.is_set(), |d| {
                        d.child(
                            Button::new("manage-sets")
                                .small()
                                .label("管理规则集")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.manage_sets(window, cx)),
                                ),
                        )
                    }),
            )
            .child(muted(info, cx))
            .child(
                Input::new(&self.search)
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).with_size(px(15.))),
            );
        if self.rows.is_empty() {
            let message = if kind.is_set() && self.criteria.is_empty() {
                "请在「管理规则集」里新建规则集"
            } else if kind == Match::GeoSite && self.criteria.is_empty() {
                "缺少 GeoSite 数据，请重新安装"
            } else {
                "未找到匹配项"
            };
            return page.child(empty(message, cx)).into_any_element();
        }
        page.child(
            uniform_list(
                "criteria-list",
                self.rows.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    range
                        .filter_map(|i| {
                            let at = *this.rows.get(i)?;
                            let (key, label) = this.criteria.get(at)?;
                            let chosen = this.value.read(cx).value().as_str() == key;
                            Some(
                                div()
                                    .id(("criterion", at))
                                    .test_support()
                                    .h(px(42.))
                                    .w_full()
                                    .px_3()
                                    .flex()
                                    .items_center()
                                    .gap_3()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|row| row.bg(cx.theme().accent))
                                    .when(i == this.cursor || chosen, |d| d.bg(cx.theme().muted))
                                    .child(div().flex_1().min_w_0().truncate().child(key.clone()))
                                    .child(muted(label.clone(), cx))
                                    .child(
                                        Icon::new(if chosen {
                                            IconName::Check
                                        } else {
                                            IconName::ChevronRight
                                        })
                                        .with_size(px(15.))
                                        .text_color(cx.theme().primary),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.pick_criterion(at, window, cx)
                                    })),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .flex_1()
            .min_h_0()
            .w_full(),
        )
        .into_any_element()
    }

    pub(super) fn manage_sets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_return = match self.step {
            Step::Choose(i, kind) => Some((i, kind)),
            _ => None,
        };
        self.step = Step::Sets;
        self.confirm = None;
        self.reset_search(String::new(), window, cx);
    }

    fn edit_set(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = index.and_then(|i| self.state.prefs.rule_sets.get(i));
        let kind = saved.map(|s| s.behavior).unwrap_or_default();
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("规则集名称")
                .default_value(saved.map(|s| s.name.clone()).unwrap_or_default())
        });
        let entry = cx.new(|cx| InputState::new(window, cx).placeholder(kind.example()));
        let web = cx.new(|cx| InputState::new(window, cx).placeholder("公开的 HTTPS 规则集直链"));
        self.set_editor = Some(SetEditor {
            name,
            entry,
            web,
            kind,
            mode: InputMode::Local,
            entries: saved.map(|s| s.entries.clone()).unwrap_or_default(),
            existing: saved.is_some(),
            from_url: saved.is_some_and(RuleSet::remote),
            file: None,
        });
        self.confirm = None;
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn sets_page(&self, cx: &Context<Self>) -> AnyElement {
        let busy = self.state.busy || self.saving;
        let mut page = div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .pb_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.back_button(cx))
                    .child(div().flex_1().child("规则集"))
                    .child(
                        Button::new("set-add")
                            .primary()
                            .label("新建规则集")
                            .small()
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.edit_set(None, window, cx)),
                            ),
                    ),
            )
            .child(muted(
                "保存后在网络规则中选择 Rule-Set 并指定出口。远程更新需要手动触发。",
                cx,
            ));
        if self.state.prefs.rule_sets.is_empty() {
            return page
                .child(empty("同一组域名或 IP 网段可以共用一个出口", cx))
                .into_any_element();
        }
        let mut list = div()
            .id("saved-sets")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for (i, set) in self.state.prefs.rule_sets.iter().enumerate() {
            let count = self
                .state
                .prefs
                .network_rules
                .iter()
                .filter(|r| r.kind.is_set() && r.value == set.name)
                .count();
            let name = set.name.clone();
            let label = set.host().unwrap_or_else(|| "本地".into());
            let info = format!(
                "{} · {} 项 · {} 条引用 · {}",
                set.behavior.label(),
                set.entries.len(),
                count,
                label
            );
            let confirm = format!("set-{i}");
            let deleting = self.confirm.as_deref() == Some(&confirm);
            let edit = name.clone();
            let kind = set.behavior;
            list = list.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .py_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(lists::two_lines(name.clone(), info, cx))
                    .when(set.remote(), |d| {
                        d.child(
                            Button::new(("set-refresh", i))
                                .small()
                                .ghost()
                                .icon(IconName::RefreshCw)
                                .tooltip("更新，失败时保留上个版本")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send(
                                        Command::SaveSet(edit.clone(), kind, SetSource::Refresh),
                                        cx,
                                    )
                                })),
                        )
                    })
                    .child(
                        Button::new(("set-edit", i))
                            .small()
                            .ghost()
                            .label("编辑")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.edit_set(Some(i), window, cx)
                            })),
                    )
                    .child(
                        Button::new(("set-delete", i))
                            .small()
                            .ghost()
                            .disabled(busy || count > 0)
                            .tooltip("请先移除所有规则引用")
                            .label(if deleting { "确认删除" } else { "删除" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if deleting {
                                    this.send(Command::DeleteSet(name.clone()), cx);
                                } else {
                                    this.confirm = Some(confirm.clone());
                                    cx.notify();
                                }
                            })),
                    ),
            );
        }
        page = page.child(list);
        page.into_any_element()
    }

    fn add_entries(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.set_editor else {
            return;
        };
        let lines = text.lines().map(str::to_owned).collect();
        match RuleSet::local("草稿", editor.kind, lines) {
            Ok(set) => {
                let entries = Arc::make_mut(&mut editor.entries);
                let mut used: std::collections::HashSet<_> = entries.iter().cloned().collect();
                entries.extend(
                    set.entries
                        .iter()
                        .filter(|s| used.insert((*s).clone()))
                        .cloned(),
                );
                editor.entry.update(cx, |f, cx| f.set_value("", window, cx));
                self.error = None;
                cx.notify();
            }
            Err(e) => self.fail(format!("{e:#}"), cx),
        }
    }

    fn save_set(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.set_editor else {
            return;
        };
        let name = editor.name.read(cx).value().trim().to_owned();
        if !editor.existing && self.state.prefs.rule_sets.iter().any(|s| s.name == name) {
            self.fail("名称已存在，请编辑原有规则集或更改名称", cx);
            return;
        }
        let source = match editor.mode {
            InputMode::Local => {
                let mut entries = editor.entries.as_ref().clone();
                entries.extend(editor.entry.read(cx).value().lines().map(str::to_owned));
                SetSource::Inline(entries)
            }
            InputMode::Web => SetSource::Web(editor.web.read(cx).value().trim().into()),
            InputMode::File => {
                let Some(path) = editor.file.clone() else {
                    self.fail("请先选择文件", cx);
                    return;
                };
                SetSource::File(path)
            }
        };
        self.saving = true;
        self.send(Command::SaveSet(name, editor.kind, source), cx);
    }

    fn select_set_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.set_editor else {
            return;
        };
        let key = editor.name.entity_id();
        let files = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("载入规则集".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = files.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(editor) = &mut this.set_editor
                    && editor.name.entity_id() == key
                {
                    match result {
                        Ok(Ok(Some(paths))) => editor.file = paths.into_iter().next(),
                        Ok(Ok(None)) => {}
                        _ => this.fail("无法打开文件选择器", cx),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn set_form(&self, editor: &SetEditor, cx: &Context<Self>) -> AnyElement {
        let web = editor.mode == InputMode::Web;
        let mut page = div()
            .size_full()
            .pb_3()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.back_button(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&editor.name).disabled(editor.existing)),
                    )
                    .child(
                        Button::new("set-save")
                            .primary()
                            .small()
                            .label(if web {
                                "下载并保存"
                            } else {
                                "保存规则集"
                            })
                            .disabled(self.state.busy || self.saving)
                            .on_click(cx.listener(|this, _, _, cx| this.save_set(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(muted("内容", cx).w(px(52.)))
                    .children(Behavior::ALL.map(|kind| {
                        Button::new(("set-behavior", kind as usize))
                            .small()
                            .ghost()
                            .label(kind.label())
                            .when(editor.kind == kind, |b| {
                                b.bg(cx.theme().accent).text_color(cx.theme().primary)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(e) = &mut this.set_editor {
                                    e.kind = kind;
                                    e.entry.update(cx, |field, cx| {
                                        field.set_placeholder(kind.example(), window, cx)
                                    });
                                }
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(muted("来源", cx).w(px(52.)))
                    .children(
                        [
                            (InputMode::Local, "逐项添加"),
                            (InputMode::File, "本地文件"),
                            (InputMode::Web, "远程地址"),
                        ]
                        .map(|(mode, label)| {
                            Button::new(("set-mode", mode as usize))
                                .small()
                                .ghost()
                                .label(label)
                                .when(editor.mode == mode, |b| {
                                    b.bg(cx.theme().accent).text_color(cx.theme().primary)
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(e) = &mut this.set_editor {
                                        e.mode = mode;
                                    }
                                    cx.notify();
                                }))
                        }),
                    ),
            );
        match editor.mode {
            InputMode::Web => {
                page = page.child(Input::new(&editor.web)).child(muted(
                    "只用可信的公开直链。支持文本、Delin、YAML 和 MRS。下载成功才更换本地副本。",
                    cx,
                ))
            }
            InputMode::File => {
                page = page
                    .child(Button::new("set-file").label("选择规则文件").on_click(
                        cx.listener(|this, _, window, cx| this.select_set_file(window, cx)),
                    ))
                    .child(muted(
                        editor
                            .file
                            .as_deref()
                            .and_then(|p| p.file_name())
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| {
                                "支持逐行文本、Delin、Clash YAML 与 MRS，最多 6 MiB".into()
                            }),
                        cx,
                    ))
            }
            InputMode::Local => {
                let hint = if editor.from_url {
                    "手动保存会改成本地规则集，停止跟踪原地址。"
                } else {
                    match editor.kind {
                        Behavior::Domain => "输入域名。前缀 +. 包含子域名。可从剪贴板逐行添加。",
                        Behavior::IpCidr => "每项一个 IPv4 或 IPv6 网段，可从剪贴板逐行添加。",
                        Behavior::Classical => {
                            "每行一个条件，不含出口。可使用 DOMAIN、IP-CIDR、GEOIP、GEOSITE 等。"
                        }
                    }
                };
                let total = editor.entries.len();
                page = page
                    .child(muted(hint, cx))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .child(div().min_w_0().flex_1().child(Input::new(&editor.entry)))
                            .child(Button::new("set-insert").small().label("添加").on_click(
                                cx.listener(|this, _, window, cx| {
                                    if let Some(e) = &this.set_editor {
                                        let text = e.entry.read(cx).value().to_string();
                                        this.add_entries(text, window, cx);
                                    }
                                }),
                            ))
                            .child(
                                Button::new("set-insert-clipboard")
                                    .small()
                                    .label("批量粘贴")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(text) =
                                            cx.read_from_clipboard().and_then(|c| c.text())
                                        {
                                            this.add_entries(text, window, cx);
                                        }
                                    })),
                            ),
                    )
                    .child(muted(format!("已添加 {total} 项"), cx))
                    .child(
                        uniform_list(
                            "set-entries",
                            total,
                            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .filter_map(|i| {
                                        let text =
                                            this.set_editor.as_ref()?.entries.get(i)?.clone();
                                        Some(
                                            div()
                                                .w_full()
                                                .flex()
                                                .items_center()
                                                .h(px(39.))
                                                .border_b_1()
                                                .border_color(cx.theme().border)
                                                .child(
                                                    div().flex_1().min_w_0().truncate().child(text),
                                                )
                                                .child(
                                                    Button::new(("set-remove-entry", i))
                                                        .small()
                                                        .ghost()
                                                        .icon(IconName::Trash)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                if let Some(e) =
                                                                    &mut this.set_editor
                                                                    && i < e.entries.len()
                                                                {
                                                                    Arc::make_mut(&mut e.entries)
                                                                        .remove(i);
                                                                    cx.notify();
                                                                }
                                                            },
                                                        )),
                                                ),
                                        )
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .flex_1()
                        .min_h_0()
                        .w_full(),
                    );
            }
        }
        page.into_any_element()
    }
}
