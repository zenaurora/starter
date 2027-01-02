//! The example bindings are a preview. Only paths selected by the user are
//! submitted, together with the reviewed revision, never a catalog index.
use super::*;
use starter::proxy::Example;

#[derive(Default)]
pub(super) struct Preview {
    revision: u64,
    choices: Vec<Choice>,
}
struct Choice {
    example: Example,
    path: Option<PathBuf>,
    hint: String,
    enabled: bool,
    picked: bool,
}

impl Panel {
    pub(super) fn review_examples(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let choices = Example::ALL
            .into_iter()
            .map(|example| {
                let mut matches = self.apps.iter().filter(|app| {
                    app.path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|name| name.eq_ignore_ascii_case(example.app()))
                        || app.name.eq_ignore_ascii_case(example.app())
                });
                let candidate = matches.next();
                let multiple = matches.next().is_some();
                let path = candidate.filter(|_| !multiple).map(|app| app.path.clone());
                let prior = path.as_ref().and_then(|p| self.assignment(p));
                let available = example.available(&self.state);
                let enabled = path.is_some() && available.is_ok();
                let hint = if multiple {
                    "发现多个版本，请在应用列表中单独配置".to_owned()
                } else if path.is_none() {
                    "未在启动器找到此应用".to_owned()
                } else {
                    match available {
                        Ok(n) => {
                            let prefix = if example.existing(&self.state).is_some() {
                                "复用已有组"
                            } else {
                                "新建"
                            };
                            let unit = if example == Example::Telegram {
                                "个子组"
                            } else {
                                "个可用节点"
                            };
                            let current = prior.map_or_else(String::new, |rule| {
                                format!(
                                    "   ·   当前 {}{}",
                                    self.state.target_label(&rule.target),
                                    if rule.paused { "（暂停）" } else { "" }
                                )
                            });
                            format!("{prefix}   ·   {n} {unit}{current}")
                        }
                        Err(error) => error.to_string(),
                    }
                };
                Choice {
                    example,
                    path,
                    hint,
                    enabled,
                    picked: enabled && prior.is_none(),
                }
            })
            .collect();
        self.examples = Preview {
            revision: self.state.revision,
            choices,
        };
        self.step = Step::Examples;
        self.focus(window, cx);
        cx.notify();
    }

    pub(super) fn examples_page(&self, cx: &Context<Self>) -> AnyElement {
        let count = self.examples.choices.iter().filter(|c| c.picked).count();
        let stale = self.examples.revision != self.state.revision;
        let mut page=div().id("examples-body").size_full().overflow_y_scroll().pb_4().flex().flex_col().gap_3()
            .child(div().flex().items_center().gap_2().flex_shrink_0().child(self.back_button(cx))
                .child(div().flex_1().child("应用分流方案"))
                .when(stale,|d|d.child(Button::new("examples-refresh").small().label("刷新预览")
                    .on_click(cx.listener(|this,_,window,cx|this.review_examples(window,cx)))))
                .child(Button::new("examples-apply").small().primary().label(format!("应用所选 · {count}"))
                    .disabled(stale||count==0||self.saving||self.state.busy)
                    .on_click(cx.listener(|this,_,_,cx|{
                        let bindings=this.examples.choices.iter().filter(|c|c.picked)
                            .filter_map(|c|Some((c.example,c.path.clone()?))).collect();
                        this.saving=true;
                        this.send(Command::ApplyExamples{revision:this.examples.revision,bindings},cx);
                    }))))
            .child(muted("地区按节点名称匹配，订阅更新时同步。已有应用默认不勾选，勾选后更新模式和出口，保留端口与暂停状态。",cx).flex_shrink_0());
        for (index, item) in self.examples.choices.iter().enumerate() {
            page = page.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .h(px(68.))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().w(px(92.)).child(item.example.app()))
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .with_size(px(16.))
                            .text_color(cx.theme().muted_foreground),
                    )
                    .child(lists::two_lines(
                        format!("{} · {}", item.example.mode().label(), item.example.name()),
                        item.hint.clone(),
                        cx,
                    ))
                    .child(
                        Switch::new(("example", index))
                            .checked(item.picked)
                            .disabled(!item.enabled || stale || self.saving)
                            .on_change(cx.listener(move |this, on, _, cx| {
                                if let Some(choice) = this.examples.choices.get_mut(index) {
                                    choice.picked = *on;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        page.child(muted("新建「默认代理」时会嵌套可用的香港、美国和日本组，按这个顺序选择首个可用组。在「代理节点」编辑它即可更改首选。",cx).flex_shrink_0())
            .child(muted("保存后仍保持当前代理状态。仅规则模式下接入代理的新连接按应用分流。",cx))
            .into_any_element()
    }
}
