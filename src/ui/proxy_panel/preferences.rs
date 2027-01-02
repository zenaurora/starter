//! Listener, macOS, LAN and diagnostic preferences. An address or shell
//! snippet is copied only on request, never executed or applied to any app.
use super::*;
use starter::proxy::{Probe, USERNAME};

impl Panel {
    pub(super) fn save_port(&mut self, cx: &mut Context<Self>) {
        match self.port.read(cx).value().trim().parse::<u16>() {
            Ok(port) if port >= 1024 => self.send(Command::Port(port), cx),
            _ => self.fail("请输入 1024 到 65535 之间的端口号", cx),
        }
    }

    pub(super) fn settings(&self, cx: &Context<Self>) -> AnyElement {
        if let Step::Probe { seconds, unified } = self.step {
            return self.probe_form(seconds, unified, cx);
        }
        let running = self.state.run != Run::Off;
        let busy = self.state.busy;
        let has_nodes = !self.state.nodes.is_empty();
        let stop = self.state.run == Run::Local;
        let mut view = div()
            .id("proxy-settings")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .pb_3()
            .child(
                setting(
                    "本地代理",
                    "本机应用可手动连接 HTTP 或 SOCKS5，系统设置保持原样。",
                    cx,
                )
                .child(
                    Button::new("proxy-local")
                        .small()
                        .label(if stop {
                            "关闭本地代理"
                        } else {
                            "仅开启本地代理"
                        })
                        .disabled(!has_nodes || busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(Command::Run(if stop { Run::Off } else { Run::Local }), cx)
                        })),
                ),
            )
            .child(
                setting(
                    "混合端口",
                    "关闭代理后可以更换，HTTP 和 SOCKS5 共用此端口。",
                    cx,
                )
                .child(
                    div()
                        .w(px(98.))
                        .child(Input::new(&self.port).small().disabled(running || busy)),
                )
                .child(
                    Button::new("proxy-port-apply")
                        .small()
                        .label("应用")
                        .disabled(running || busy)
                        .on_click(cx.listener(|this, _, _, cx| this.save_port(cx))),
                ),
            )
            .child(
                setting(
                    "随 Starter 开启系统代理",
                    "登录时自动运行还需在 Starter 的启动设置中开启登录启动。",
                    cx,
                )
                .child(
                    Switch::new("proxy-auto-start")
                        .checked(self.state.prefs.auto_start)
                        .disabled(!has_nodes || busy)
                        .on_change(cx.listener(|this, value, _, cx| {
                            this.send(Command::AutoStart(*value), cx)
                        })),
                ),
            )
            .child(
                setting(
                    "DNS 与 Hosts",
                    "为内核配置主解析、直连、节点域名、备用 DNS 和本地映射。",
                    cx,
                )
                .child(
                    Button::new("proxy-dns")
                        .small()
                        .label(if self.state.prefs.dns.enabled {
                            "已启用 · 编辑"
                        } else {
                            "配置"
                        })
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| this.edit_dns(window, cx))),
                ),
            )
            .child(
                setting(
                    "菜单栏显示网速",
                    "代理运行时，在 Starter 图标旁显示实时下载和上传速率。",
                    cx,
                )
                .child(
                    Switch::new("proxy-menu-speed")
                        .checked(self.state.prefs.menu_speed)
                        .disabled(busy)
                        .on_change(cx.listener(|this, value, _, cx| {
                            this.send(Command::MenuSpeed(*value), cx)
                        })),
                ),
            )
            .child(
                setting(
                    "允许局域网连接",
                    "仅接受私有 IPv4 地址。局域网设备需要认证，规则模式下走当前节点。",
                    cx,
                )
                .child(
                    Switch::new("proxy-lan")
                        .checked(self.state.lan.is_some())
                        .disabled(!has_nodes || busy)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            if *checked {
                                this.confirm = Some("lan".into());
                                cx.notify();
                            } else {
                                this.send(Command::Lan(false), cx);
                            }
                        })),
                ),
            )
            .children(self.confirmation(cx));
        if let Some(lan) = &self.state.lan {
            let address = if lan.addresses.is_empty() {
                "暂未找到私有 IPv4 地址".into()
            } else {
                lan.addresses.join("    ")
            };
            let secret = if self.reveal_password {
                lan.password()
            } else {
                "••••••••••••"
            };
            view = view.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .bg(cx.theme().muted)
                    .rounded_md()
                    .p_3()
                    .my_2()
                    .child(div().child(address))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(format!("{USERNAME}   /   {secret}")),
                            )
                            .child(
                                Button::new("proxy-reveal")
                                    .ghost()
                                    .small()
                                    .icon(if self.reveal_password {
                                        IconName::EyeOff
                                    } else {
                                        IconName::Eye
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reveal_password = !this.reveal_password;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("proxy-rotate")
                                    .small()
                                    .label("重置密码")
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.send(Command::Lan(true), cx)
                                    })),
                            ),
                    )
                    .when(!running, |d| {
                        d.child(muted("启动本地或系统代理后才可以连接。", cx))
                    }),
            );
        }
        view.child(
            setting(
                "手动接入",
                "复制本机 HTTP 地址或当前终端会话可用的环境变量。",
                cx,
            )
            .child(
                Button::new("copy-proxy")
                    .small()
                    .label("复制地址")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_address(false, cx))),
            )
            .child(
                Button::new("copy-shell")
                    .small()
                    .label("终端命令")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_address(true, cx))),
            ),
        )
        .child(
            setting(
                "延迟测试",
                if self.state.prefs.probe.unified {
                    "统一延迟已开启。节点和策略组优先使用复用连接的响应时间。"
                } else {
                    "首次延迟包含建连。节点和策略组共用测试地址与超时。"
                },
                cx,
            )
            .child(
                Button::new("change-probe")
                    .small()
                    .label(format!("{} 秒 · 编辑", self.state.prefs.probe.seconds))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let probe = &this.state.prefs.probe;
                        this.step = Step::Probe {
                            seconds: probe.seconds,
                            unified: probe.unified,
                        };
                        this.confirm = None;
                        this.reveal_password = false;
                        this.value.update(cx, |field, cx| {
                            field.set_placeholder("测试地址", window, cx);
                            field.set_value(this.state.prefs.probe.url.clone(), window, cx);
                        });
                        this.focus(window, cx);
                        cx.notify();
                    })),
            ),
        )
        .child(
            muted(
                "Concord v0.1.1+3 定制版  ·  本机专用通道  ·  不接管未使用代理的流量",
                cx,
            )
            .mt_4(),
        )
        .into_any_element()
    }
}

fn setting(title: &'static str, detail: &'static str, cx: &App) -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .py_4()
        .border_b_1()
        .border_color(cx.theme().border)
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().font_weight(FontWeight::MEDIUM).child(title))
                .child(muted(detail, cx)),
        )
}

impl Panel {
    fn copy_address(&mut self, terminal: bool, cx: &mut Context<Self>) {
        let addr = format!("127.0.0.1:{}", self.state.prefs.port);
        let content = if terminal {
            format!(
                "export http_proxy=http://{addr} https_proxy=http://{addr} all_proxy=socks5h://{addr} \
                 HTTP_PROXY=http://{addr} HTTPS_PROXY=http://{addr} ALL_PROXY=socks5h://{addr}"
            )
        } else {
            format!("http://{addr}")
        };
        cx.write_to_clipboard(ClipboardItem::new_string(content));
        self.error = None;
        self.notice = Some(
            if self.state.run == Run::Off {
                "已复制，开启本地或系统代理后可用"
            } else if terminal {
                "终端命令已复制，粘贴后在当前会话生效"
            } else {
                "已复制本机 HTTP 代理地址"
            }
            .into(),
        );
        cx.notify();
    }

    fn probe_form(&self, seconds: u8, unified: bool, cx: &Context<Self>) -> AnyElement {
        let reset = Button::new("probe-reset")
            .small()
            .label("恢复默认")
            .on_click(cx.listener(|this, _, window, cx| {
                let probe = Probe::default();
                this.step = Step::Probe {
                    seconds: probe.seconds,
                    unified: probe.unified,
                };
                this.value
                    .update(cx, |field, cx| field.set_value(probe.url, window, cx));
                cx.notify();
            }));
        let save = Button::new("probe-save")
            .primary()
            .small()
            .label("保存")
            .disabled(self.state.busy || self.saving)
            .on_click(cx.listener(move |this, _, window, cx| {
                let probe = Probe {
                    url: this.value.read(cx).value().trim().to_owned(),
                    seconds,
                    unified,
                };
                if let Err(e) = probe.validate() {
                    this.fail(e.to_string(), cx);
                    return;
                }
                if probe == this.state.prefs.probe {
                    this.finish_step(window, cx);
                    return;
                }
                this.saving = true;
                this.send(Command::Probe(probe), cx);
            }));
        let header = div()
            .flex()
            .gap_2()
            .items_center()
            .child(
                Button::new("probe-back")
                    .small()
                    .ghost()
                    .icon(IconName::ChevronLeft)
                    .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
            )
            .child(div().flex_1().child("延迟测试"))
            .child(reset)
            .child(save);
        let durations = (1usize..=8).map(|n| {
            Button::new(("timeout", n))
                .small()
                .ghost()
                .label(format!("{n} 秒"))
                .when(n == usize::from(seconds), |b| {
                    b.bg(cx.theme().accent).text_color(cx.theme().primary)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.step = Step::Probe {
                        seconds: n as u8,
                        unified,
                    };
                    cx.notify();
                }))
        });
        let tip = "请选择可信、响应小的网页。请勿输入订阅链接。";
        let info =
            "节点、策略组和分段测速共用测试地址。服务状态访问实际站点，网速另用 Cloudflare。";
        div()
            .size_full()
            .px_1()
            .flex()
            .flex_col()
            .gap_3()
            .child(header.flex_shrink_0())
            .child(
                div()
                    .id("probe-fields")
                    .overflow_y_scroll()
                    .min_h_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        setting(
                            "统一延迟",
                            if unified {
                                "首次请求后，优先计同一连接上第二次请求的耗时。"
                            } else {
                                "只测首次请求，包括代理建连和目标网站握手。"
                            },
                            cx,
                        )
                        .child(
                            Switch::new("probe-unified")
                                .checked(unified)
                                .on_change(cx.listener(move |this, value, _, cx| {
                                    this.step = Step::Probe {
                                        seconds,
                                        unified: *value,
                                    };
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(muted("测试地址", cx))
                    .child(div().flex_shrink_0().child(Input::new(&self.value)))
                    .child(muted(tip, cx).flex_shrink_0())
                    .child(muted("超时时间", cx))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .gap_1()
                            .flex_wrap()
                            .children(durations),
                    )
                    .child(muted(info, cx).flex_shrink_0()),
            )
            .into_any_element()
    }
}
