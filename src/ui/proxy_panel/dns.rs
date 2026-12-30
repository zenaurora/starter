//! Edit DNS in a draft. Moving between server types does not write the vault,
//! and adding a server never sends a probe or changes macOS preferences.
use super::*;
use starter::proxy::Dns;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Main,
    Direct,
    Proxy,
    Fallback,
    Hosts,
}
impl Section {
    const ALL: [(Self, &'static str); 5] = [
        (Self::Main, "主 DNS"),
        (Self::Direct, "直连"),
        (Self::Proxy, "节点域名"),
        (Self::Fallback, "备用"),
        (Self::Hosts, "Hosts"),
    ];
    fn hint(self) -> &'static str {
        match self {
            Self::Main => "常规解析使用这些服务器。加密 DNS 的服务器域名由系统引导解析。",
            Self::Direct => "直连请求的解析服务器。留空时沿用主 DNS。",
            Self::Proxy => "解析代理节点自身的域名。留空时沿用主 DNS。",
            Self::Fallback => "主解析结果需要备用解析时使用。仅填写可信的解析服务。",
            Self::Hosts => "将完整域名映射到单个 IP。修改域名或 IP 后点添加可替换同名项。",
        }
    }
}

pub(super) struct Editor {
    draft: Dns,
    section: Section,
    server: Entity<InputState>,
    host: Entity<InputState>,
    ip: Entity<InputState>,
}
impl Editor {
    fn addresses(&mut self) -> &mut Vec<String> {
        match self.section {
            Section::Main => &mut self.draft.main,
            Section::Direct => &mut self.draft.direct,
            Section::Proxy => &mut self.draft.proxy,
            Section::Fallback => &mut self.draft.fallback,
            Section::Hosts => unreachable!("Hosts are keyed by name"),
        }
    }
    fn add(&mut self, window: &mut Window, cx: &mut Context<Panel>) -> anyhow::Result<()> {
        if self.section == Section::Hosts {
            let host = self.host.read(cx).value().trim().to_ascii_lowercase();
            Dns::validate_host(&host)?;
            let ip = self
                .ip
                .read(cx)
                .value()
                .trim()
                .parse()
                .map_err(|_| anyhow::anyhow!("请输入 IPv4 或 IPv6 地址"))?;
            self.draft.hosts.insert(host, ip);
            self.host.update(cx, |f, cx| f.set_value("", window, cx));
            self.ip.update(cx, |f, cx| f.set_value("", window, cx));
        } else {
            let server = self.server.read(cx).value().trim().to_string();
            Dns::validate_server(&server)?;
            let addresses = self.addresses();
            if !addresses.contains(&server) {
                anyhow::ensure!(addresses.len() < 8, "每类最多设置 8 台 DNS 服务器");
                addresses.push(server);
            }
            self.server.update(cx, |f, cx| f.set_value("", window, cx));
        }
        Ok(())
    }
}

impl Panel {
    pub(super) fn edit_dns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dns = Some(Editor {
            draft: self.state.prefs.dns.clone(),
            section: Section::Main,
            server: cx.new(|cx| {
                InputState::new(window, cx).placeholder("IP、tcp://、tls:// 或 https:// 地址")
            }),
            host: cx.new(|cx| InputState::new(window, cx).placeholder("api.example.org")),
            ip: cx.new(|cx| InputState::new(window, cx).placeholder("192.0.2.10")),
        });
        self.step = Step::Dns;
        self.focus(window, cx);
        cx.notify();
    }

    fn save_dns(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.dns else { return };
        if [&editor.server, &editor.host, &editor.ip]
            .iter()
            .any(|f| !f.read(cx).value().trim().is_empty())
        {
            self.fail("有尚未添加的内容，请先点添加或清空输入框", cx);
        } else if let Err(e) = editor.draft.validate() {
            self.fail(e.to_string(), cx);
        } else {
            self.saving = true;
            self.send(Command::Dns(editor.draft.clone()), cx);
        }
    }

    pub(super) fn dns_page(&self, editor: &Editor, cx: &Context<Self>) -> AnyElement {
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
                    .flex_shrink_0()
                    .child(self.back_button(cx))
                    .child(div().flex_1().child("DNS 与 Hosts"))
                    .child(
                        Button::new("dns-save")
                            .small()
                            .primary()
                            .label("保存")
                            .disabled(self.saving || self.state.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.save_dns(cx))),
                    ),
            )
            .child(muted(
                "仅配置 Concord 的解析请求，不修改系统 DNS、系统 Hosts 或开放 DNS 端口。",
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .flex_shrink_0()
                    .child("启用自定义解析")
                    .child(
                        Switch::new("dns-on")
                            .checked(editor.draft.enabled)
                            .on_change(cx.listener(|this, on, _, cx| {
                                if let Some(e) = &mut this.dns {
                                    e.draft.enabled = *on;
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child("解析 IPv6")
                    .child(
                        Switch::new("dns-ipv6")
                            .checked(editor.draft.ipv6)
                            .on_change(cx.listener(|this, on, _, cx| {
                                if let Some(e) = &mut this.dns {
                                    e.draft.ipv6 = *on;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .children(Section::ALL.map(|(section, label)| {
                        let count = match section {
                            Section::Main => editor.draft.main.len(),
                            Section::Direct => editor.draft.direct.len(),
                            Section::Proxy => editor.draft.proxy.len(),
                            Section::Fallback => editor.draft.fallback.len(),
                            Section::Hosts => editor.draft.hosts.len(),
                        };
                        Button::new(("dns-kind", section as usize))
                            .small()
                            .ghost()
                            .label(if count == 0 {
                                label.to_string()
                            } else {
                                format!("{label} {count}")
                            })
                            .when(section == editor.section, |b| {
                                b.bg(cx.theme().accent).text_color(cx.theme().primary)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(e) = &mut this.dns {
                                    e.section = section;
                                }
                                this.error = None;
                                cx.notify();
                            }))
                    })),
            )
            .child(muted(editor.section.hint(), cx));
        let mut fields = div().flex().items_center().gap_2().flex_shrink_0();
        if editor.section == Section::Hosts {
            fields = fields
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&editor.host).cleanable(true)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&editor.ip).cleanable(true)),
                );
        } else {
            fields = fields
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&editor.server).cleanable(true)),
                )
                .child(
                    Button::new("dns-system")
                        .small()
                        .ghost()
                        .label("系统解析")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(e) = &this.dns {
                                e.server
                                    .update(cx, |f, cx| f.set_value("system://", window, cx));
                            }
                        })),
                );
        }
        page = page.child(
            fields.child(
                Button::new("dns-add")
                    .small()
                    .label("添加")
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(e) = &mut this.dns {
                            this.error = e.add(window, cx).err().map(|err| err.to_string());
                            cx.notify();
                        }
                    })),
            ),
        );
        let values = match editor.section {
            Section::Main => &editor.draft.main,
            Section::Direct => &editor.draft.direct,
            Section::Proxy => &editor.draft.proxy,
            Section::Fallback => &editor.draft.fallback,
            Section::Hosts => &editor
                .draft
                .hosts
                .iter()
                .map(|(host, ip)| format!("{host}    →    {ip}"))
                .collect::<Vec<_>>(),
        };
        let rows = div()
            .id("dns-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(values.iter().enumerate().map(|(index, label)| {
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                    .child(
                        Button::new(("dns-remove", index))
                            .small()
                            .ghost()
                            .icon(IconName::Trash)
                            .tooltip("移除此项")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(e) = &mut this.dns else {
                                    return;
                                };
                                if e.section == Section::Hosts {
                                    if let Some(key) = e.draft.hosts.keys().nth(index).cloned() {
                                        e.draft.hosts.remove(&key);
                                    }
                                } else if index < e.addresses().len() {
                                    e.addresses().remove(index);
                                }
                                cx.notify();
                            })),
                    )
            }));
        page.child(rows).into_any_element()
    }
}
