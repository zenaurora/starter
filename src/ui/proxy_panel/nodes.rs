//! Input entities exist only for the lifetime of the form. Stored secrets
//! are never copied into them, even when the user reveals a replacement.
use super::*;
use starter::proxy::{Node, NodeDetails, NodeDraft, Protocol};

type Field = Entity<InputState>;

pub(super) struct Editor {
    id: Option<String>,
    protocol: Protocol,
    tls: bool,
    websocket: bool,
    can_set_transport: bool,
    managed: bool,
    pub(super) name: Field,
    server: Field,
    port: Field,
    cipher: Field,
    user: Field,
    secret: Field,
    sni: Field,
    ws_path: Field,
    ws_host: Field,
}

impl Editor {
    fn new(node: Option<&Node>, window: &mut Window, cx: &mut App) -> Self {
        let details = node
            .and_then(|n| n.details.clone())
            .unwrap_or_else(|| NodeDetails {
                cipher: "aes-128-gcm".into(),
                can_set_transport: true,
                port: 443,
                ..Default::default()
            });
        let keep = if node.is_some() {
            "留空保持原值"
        } else {
            "请输入"
        };
        let mut field = |value: String, placeholder: &'static str, secret: bool| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value)
                    .placeholder(placeholder)
                    .masked(secret)
            })
        };
        Self {
            id: node.map(|n| n.id.clone()),
            protocol: details.protocol,
            tls: details.tls,
            websocket: details.websocket,
            can_set_transport: details.can_set_transport,
            managed: details.managed,
            name: field(
                node.map(|n| n.name.clone()).unwrap_or_default(),
                "节点名称",
                false,
            ),
            server: field(details.server, "域名或 IP 地址", false),
            port: field(details.port.to_string(), "1 – 65535", false),
            cipher: field(details.cipher, "例如 aes-128-gcm", false),
            sni: field(details.sni, "可选", false),
            user: field(String::new(), keep, true),
            secret: field(String::new(), keep, true),
            ws_path: field(
                String::new(),
                if node.is_some() { keep } else { "默认 /" },
                true,
            ),
            ws_host: field(
                String::new(),
                if node.is_some() { keep } else { "可选" },
                true,
            ),
        }
    }

    fn draft(&self, cx: &App) -> NodeDraft {
        let value = |field: &Field| field.read(cx).value().to_string();
        NodeDraft {
            id: self.id.clone(),
            name: value(&self.name),
            details: NodeDetails {
                protocol: self.protocol,
                tls: self.tls,
                websocket: self.websocket,
                can_set_transport: self.can_set_transport,
                server: value(&self.server),
                port: value(&self.port).trim().parse().unwrap_or_default(),
                cipher: value(&self.cipher),
                sni: value(&self.sni),
                managed: self.managed,
            },
            user: value(&self.user),
            secret: value(&self.secret),
            ws_path: value(&self.ws_path),
            ws_host: value(&self.ws_host),
        }
    }
}

impl Panel {
    pub(super) fn edit_node(
        &mut self,
        id: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let node = if let Some(id) = id {
            let Some(node) = self
                .state
                .nodes
                .iter()
                .find(|n| n.id == id && n.details.is_some())
            else {
                self.fail("节点已更新，请重新选择", cx);
                return;
            };
            Some(node)
        } else {
            None
        };
        let editor = Editor::new(node, window, cx);
        if self.page != Page::Nodes {
            self.go(Page::Nodes, window, cx);
        }
        self.editor = Some(editor);
        self.confirm = None;
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn add_node_button(&self, cx: &Context<Self>) -> Button {
        Button::new("node-new")
            .icon(IconName::Plus)
            .label("手动添加")
            .disabled(self.state.busy)
            .on_click(cx.listener(|this, _, window, cx| this.edit_node(None, window, cx)))
    }

    pub(super) fn node_form(&self, form: &Editor, cx: &Context<Self>) -> AnyElement {
        let protocol = form.protocol;
        let deleting = self.confirm.as_deref() == Some("delete-node");
        let editing = form.id.is_some();
        let mut body = div()
            .id("node-editor")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .pb_4()
            .px_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        Button::new("edit-cancel")
                            .small()
                            .ghost()
                            .icon(IconName::ChevronLeft)
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .child(if editing {
                                format!("编辑节点  ·  {}", protocol.label())
                            } else {
                                "手动添加节点".into()
                            }),
                    )
                    .when_some(form.id.clone(), |d, id| {
                        d.child(
                            Button::new("delete-node")
                                .small()
                                .ghost()
                                .disabled(self.saving || self.state.busy)
                                .label(if deleting {
                                    "确认删除"
                                } else {
                                    "删除节点"
                                })
                                .text_color(cx.theme().danger)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if deleting {
                                        this.saving = true;
                                        this.send(Command::DeleteNode(id.clone()), cx);
                                    } else {
                                        this.confirm = Some("delete-node".into());
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("save-node")
                            .small()
                            .primary()
                            .label("保存节点")
                            .disabled(self.saving || self.state.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(editor) = &this.editor {
                                    let draft = editor.draft(cx);
                                    this.saving = true;
                                    this.send(Command::SaveNode(Box::new(draft)), cx);
                                }
                            })),
                    ),
            );
        if !editing {
            body = body.child(div().flex().flex_shrink_0().gap_1().flex_wrap().children(
                Protocol::ALL.map(|p| {
                    Button::new(("protocol", p as usize))
                        .small()
                        .ghost()
                        .label(p.label())
                        .when(p == protocol, |b| {
                            b.bg(cx.theme().accent).text_color(cx.theme().primary)
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(editor) = &mut this.editor
                                && editor.protocol != p
                            {
                                editor.protocol = p;
                                editor.tls = !matches!(
                                    p,
                                    Protocol::Shadowsocks | Protocol::Http | Protocol::Socks5
                                );
                                editor.websocket = false;
                                // An old credential must not silently become the
                                // password for a different protocol.
                                for field in [
                                    &editor.user,
                                    &editor.secret,
                                    &editor.ws_path,
                                    &editor.ws_host,
                                ] {
                                    field.update(cx, |field, cx| field.set_value("", window, cx));
                                }
                                cx.notify();
                            }
                        }))
                }),
            ));
        }
        let row = || div().w_full().flex().gap_4().flex_shrink_0();
        let input = |label: &'static str, field: &Field, secret: bool| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(muted(label, cx))
                .child(Input::new(field).when(secret, |i| i.mask_toggle()))
        };
        body = body.child(
            row()
                .child(input("名称", &form.name, false))
                .child(input("服务器", &form.server, false))
                .child(div().w(px(110.)).child(input("端口", &form.port, false))),
        );
        if let Some(key) = protocol.secret_key() {
            let mut credentials = row();
            if protocol == Protocol::Shadowsocks {
                credentials = credentials.child(input("加密方式", &form.cipher, false));
            }
            if let Some(id) = protocol.user_key() {
                credentials = credentials.child(input(
                    if id == "uuid" {
                        "UUID"
                    } else {
                        "用户名（可选）"
                    },
                    &form.user,
                    true,
                ));
            }
            let label = if key == "uuid" {
                "UUID"
            } else if matches!(protocol, Protocol::Http | Protocol::Socks5) {
                "密码（可选）"
            } else {
                "密码"
            };
            body = body.child(credentials.child(input(label, &form.secret, true)));
        }
        if protocol.supports_tls() {
            let switch = row()
                .items_center()
                .child("TLS")
                .child(
                    Switch::new("node-tls")
                        .checked(form.tls)
                        .disabled(!protocol.optional_tls())
                        .on_change(cx.listener(|this, on, _, cx| {
                            if let Some(editor) = &mut this.editor {
                                editor.tls = *on;
                            }
                            cx.notify();
                        })),
                )
                .when(form.can_set_transport && protocol.supports_ws(), |d| {
                    d.child(div().ml_5().child("WebSocket")).child(
                        Switch::new("node-ws")
                            .checked(form.websocket)
                            .on_change(cx.listener(|this, on, _, cx| {
                                if let Some(editor) = &mut this.editor {
                                    editor.websocket = *on;
                                }
                                cx.notify();
                            })),
                    )
                });
            body = body.child(switch);
            if form.tls {
                body = body.child(input("服务器名称（SNI）", &form.sni, false).flex_none());
            }
            if form.websocket && form.can_set_transport && protocol.supports_ws() {
                body = body.child(
                    row()
                        .child(input("WebSocket 路径", &form.ws_path, true))
                        .child(input("Host", &form.ws_host, true)),
                );
            }
        }
        let hint = if form.managed {
            "更新订阅会覆盖该节点的本地修改。留空的凭据和未列出的参数保持不变。"
        } else if editing {
            "留空的凭据和未列出的高级参数保持不变。"
        } else {
            "保存前会用 Concord 检查节点配置。也可以在「订阅配置」导入完整的分享链接。"
        };
        body.child(muted(hint, cx)).into_any_element()
    }
}
