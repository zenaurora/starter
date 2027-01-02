use super::*;
use clipboard::Preview;
use gpui_kit::base::Disableable;

const ZOOMS: [f32; 6] = [0., 0.5, 1., 1.5, 2., 4.];
const PAGE_BYTES: usize = 8192;
const FILES_PER_PAGE: usize = 25;

#[derive(Default)]
pub(super) struct PreviewState {
    id: Option<String>,
    image: Option<Result<Arc<RenderImage>, String>>,
    loading: Option<Task<()>>,
    zoom: usize,
    page: usize,
    scroll: ScrollHandle,
    drag: Option<Point<Pixels>>,
}

fn text_page(text: &str, page: usize) -> &str {
    let start = text.ceil_char_boundary(page * PAGE_BYTES);
    let end = text.ceil_char_boundary((page + 1) * PAGE_BYTES);
    &text[start..end]
}

impl Launcher {
    pub(super) fn clipboard_results(&mut self) {
        self.results = clipboard::search(&self.clipboard_entries, &self.query.text);
        self.status = self.clipboard_error.clone().unwrap_or_else(|| {
            format!(
                "{} 条历史 · {} · 图片、文件、链接、文本",
                self.clipboard_entries.len(),
                if self.config.clipboard_history {
                    "正在记录"
                } else {
                    "记录已暂停"
                }
            )
        });
    }

    pub(super) fn clipboard_event(
        &mut self,
        event: clipboard::Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            clipboard::Event::Snapshot(entries) => {
                let selected = self.results.get(self.selected).map(|c| c.id.clone());
                self.clipboard_entries = entries;
                self.clipboard_error = None;
                if self.query.mode == Mode::Clipboard {
                    self.clipboard_results();
                    let retained =
                        selected.and_then(|id| self.results.iter().position(|c| c.id == id));
                    if retained.is_none() && self.active_view == ActiveView::ClipboardPreview {
                        self.close_preview(window, cx);
                    }
                    self.selected = retained
                        .unwrap_or_else(|| self.selected.min(self.results.len().saturating_sub(1)));
                    self.scroll
                        .scroll_to_item(self.selected, ScrollStrategy::Nearest);
                }
            }
            clipboard::Event::Restored => {
                self.clipboard_restore_pending = false;
                self.status = "已复制，可粘贴到其他应用".into();
                if self.clipboard_hide_after_restore {
                    self.hide(window, cx);
                }
            }
            clipboard::Event::Cleared => {
                if let Some(settings) = &self.settings {
                    settings.update(cx, |settings, cx| {
                        settings.clipboard_message = Some("剪贴板历史已清空".into());
                        cx.notify();
                    });
                }
            }
            clipboard::Event::Failed(error) => {
                self.clipboard_restore_pending = false;
                self.clipboard_error = Some(error.clone());
                if self.query.mode == Mode::Clipboard {
                    self.status = error.clone();
                }
                if let Some(settings) = &self.settings {
                    settings.update(cx, |settings, cx| {
                        settings.error = Some(error);
                        cx.notify();
                    });
                }
            }
        }
        cx.notify();
    }

    pub(super) fn restore_clipboard(&mut self, hide: bool, cx: &mut Context<Self>) {
        if self.clipboard_restore_pending {
            return;
        }
        if let Some(candidate) = self.results.get(self.selected) {
            if self
                .clipboard_worker
                .try_send(clipboard::Command::Restore(candidate.id.clone()))
                .is_ok()
            {
                self.clipboard_restore_pending = true;
                self.clipboard_hide_after_restore = hide;
                self.status = "正在恢复剪贴板…".into();
            } else {
                self.status = "剪贴板历史未运行，请重启后重试".into();
            }
            cx.notify();
        }
    }

    pub(super) fn selected_entry(&self) -> Option<&clipboard::Entry> {
        let selected = self.results.get(self.selected)?;
        self.clipboard_entries
            .iter()
            .find(|entry| entry.id == selected.id)
    }

    pub(super) fn release_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(Ok(image)) = self.clipboard_preview.image.take() {
            cx.drop_image(image, Some(window));
        }
        self.clipboard_preview = PreviewState::default();
    }

    pub(super) fn sync_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = if self.visible
            && self.query.mode == Mode::Clipboard
            && matches!(
                self.active_view,
                ActiveView::Launcher | ActiveView::ClipboardPreview
            ) {
            self.selected_entry()
        } else {
            None
        };
        if entry.map(|entry| &entry.id) == self.clipboard_preview.id.as_ref() {
            return;
        }
        let entry = entry.cloned();
        self.release_preview(window, cx);
        let Some(entry) = entry else { return };
        self.clipboard_preview.id = Some(entry.id.clone());
        if !matches!(entry.preview(), Preview::Image) {
            return;
        }
        let root = self.clipboard_root.clone();
        let id = entry.id.clone();
        self.clipboard_preview.loading = Some(cx.spawn_in(window, async move |this, cx| {
            // Skip originals scrolled past by holding the arrow keys.
            cx.background_executor()
                .timer(Duration::from_millis(85))
                .await;
            let image = cx
                .background_executor()
                .spawn(async move {
                    let mut bitmap = entry
                        .preview_image(&root)
                        .map_err(|error| error.to_string())?;
                    for pixel in bitmap.as_chunks_mut::<4>().0 {
                        pixel.swap(0, 2);
                    }
                    Ok(Arc::new(RenderImage::new(vec![image::Frame::new(bitmap)])))
                })
                .await;
            let _ = this.update_in(cx, |this, _, cx| {
                if this.clipboard_preview.id.as_ref() == Some(&id) {
                    this.clipboard_preview.image = Some(image);
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn expand_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_entry().is_none() {
            return;
        }
        self.active_view = ActiveView::ClipboardPreview;
        window.focus(&self.dialog_focus, cx);
        cx.notify();
    }

    pub(super) fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clipboard_preview.zoom = 0;
        self.clipboard_preview.scroll = ScrollHandle::new();
        self.return_to_launcher_view();
        self.input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn step_preview(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.selected = if forward {
            (self.selected + 1).min(self.results.len().saturating_sub(1))
        } else {
            self.selected.saturating_sub(1)
        };
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn zoom_preview(&mut self, zoom: usize, cx: &mut Context<Self>) {
        let Some(Ok(image)) = &self.clipboard_preview.image else {
            return;
        };
        let old = ZOOMS[self.clipboard_preview.zoom];
        let zoom = zoom.min(ZOOMS.len() - 1);
        let next = ZOOMS[zoom];
        let view = self.clipboard_preview.scroll.bounds().size;
        let offset = self.clipboard_preview.scroll.offset();
        let size = image.size(0);
        // Preserve the point under the center even when one dimension fits.
        let centered = |width: Pixels, offset: Pixels, pixels: DevicePixels| {
            let extent = px(pixels.0 as f32);
            let fraction = if extent * old <= width {
                0.5
            } else {
                (width * 0.5 - offset) / (extent * old)
            };
            (width * 0.5 - extent * next * fraction)
                .clamp((width - extent * next).min(px(0.)), px(0.))
        };
        self.clipboard_preview.scroll.set_offset(point(
            centered(view.width, offset.x, size.width),
            centered(view.height, offset.y, size.height),
        ));
        self.clipboard_preview.zoom = zoom;
        self.clipboard_preview.drag = None;
        cx.notify();
    }

    fn zoom_in(&mut self, cx: &mut Context<Self>) {
        self.zoom_preview(
            if self.clipboard_preview.zoom == 0 {
                2
            } else {
                self.clipboard_preview.zoom + 1
            },
            cx,
        );
    }

    pub(super) fn preview_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        match key {
            "escape" | "space" if !event.is_held => self.close_preview(window, cx),
            "y" if modifiers.platform && !event.is_held => self.close_preview(window, cx),
            "up" | "left" => self.step_preview(false, cx),
            "down" | "right" => self.step_preview(true, cx),
            "enter" if !event.is_held => self.restore_clipboard(!modifiers.shift, cx),
            "c" if modifiers.platform && !event.is_held => self.restore_clipboard(false, cx),
            "=" | "+" => self.zoom_in(cx),
            "-" => self.zoom_preview(self.clipboard_preview.zoom.saturating_sub(1), cx),
            "0" => self.zoom_preview(0, cx),
            "1" => self.zoom_preview(2, cx),
            "tab" => return,
            _ => {}
        }
        cx.stop_propagation();
    }

    fn image_view(&self, full: bool, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let zoom = ZOOMS[self.clipboard_preview.zoom];
        let area = div()
            .id("image-detail")
            .test_support()
            .size_full()
            .min_w_0()
            .min_h_0()
            .rounded_lg()
            .bg(theme.muted)
            .flex()
            .overflow_hidden()
            .text_size(px(12.))
            .text_color(theme.muted_foreground);
        let image = match &self.clipboard_preview.image {
            Some(Ok(image)) => image,
            Some(Err(error)) => {
                return area
                    .justify_center()
                    .items_center()
                    .child(error.clone())
                    .into_any_element();
            }
            None => {
                return area
                    .justify_center()
                    .items_center()
                    .child("正在读取原图…")
                    .into_any_element();
            }
        };
        if !full || zoom == 0. {
            area.track_scroll(&self.clipboard_preview.scroll)
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    if full {
                        this.zoom_preview(2, cx);
                    } else {
                        this.expand_preview(window, cx);
                    }
                }))
                .child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
        } else {
            let size = image.size(0);
            area.overflow_scroll()
                .track_scroll(&self.clipboard_preview.scroll)
                .cursor(if self.clipboard_preview.drag.is_some() {
                    CursorStyle::ClosedHand
                } else {
                    CursorStyle::OpenHand
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        this.clipboard_preview.drag =
                            Some(event.position - this.clipboard_preview.scroll.offset());
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    if let Some(origin) = this.clipboard_preview.drag
                        && event.dragging()
                    {
                        this.clipboard_preview
                            .scroll
                            .set_offset(event.position - origin);
                        cx.notify();
                    }
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.clipboard_preview.drag = None;
                        cx.notify();
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.clipboard_preview.drag = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .min_w_full()
                        .min_h_full()
                        .w(px(size.width.0 as f32 * zoom))
                        .h(px(size.height.0 as f32 * zoom))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(image.clone())
                                .flex_shrink_0()
                                .w(px(size.width.0 as f32 * zoom))
                                .h(px(size.height.0 as f32 * zoom)),
                        ),
                )
                .into_any_element()
        }
    }

    fn preview_body(&self, full: bool, cx: &Context<Self>) -> AnyElement {
        let Some(entry) = self.selected_entry() else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        let (content, pages) = match entry.preview() {
            Preview::Image => return self.image_view(full, cx),
            Preview::Text(text) => (
                text_page(text, self.clipboard_preview.page).to_owned(),
                text.len().div_ceil(PAGE_BYTES),
            ),
            Preview::Files(files) => {
                let page = files
                    .iter()
                    .skip(self.clipboard_preview.page * FILES_PER_PAGE)
                    .take(FILES_PER_PAGE);
                (
                    page.map(|file| file.to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                    files.len().div_ceil(FILES_PER_PAGE),
                )
            }
        };
        let page = self.clipboard_preview.page;
        div()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .gap_2()
            .child(
                div()
                    .id("clipboard-content")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_scroll()
                    .track_scroll(&self.clipboard_preview.scroll)
                    .rounded_lg()
                    .p_3()
                    .bg(theme.muted)
                    .child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_size(px(if full { 15. } else { 13. }))
                            .line_height(relative(1.55))
                            .child(content),
                    ),
            )
            .when(pages > 1, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .gap_2()
                        .justify_center()
                        .items_center()
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(
                            Button::new("clip-page-back")
                                .label("上一页")
                                .small()
                                .ghost()
                                .disabled(page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clipboard_preview.page =
                                        this.clipboard_preview.page.saturating_sub(1);
                                    this.clipboard_preview.scroll = ScrollHandle::new();
                                    cx.notify();
                                })),
                        )
                        .child(format!("{} / {pages}", page + 1))
                        .child(
                            Button::new("clip-page-next")
                                .label("下一页")
                                .small()
                                .ghost()
                                .disabled(page + 1 >= pages)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.clipboard_preview.page += 1;
                                    this.clipboard_preview.scroll = ScrollHandle::new();
                                    cx.notify();
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    fn preview_copy(&self, cx: &Context<Self>) -> Button {
        Button::new("copy-preview")
            .small()
            .label("复制")
            .icon(IconName::Copy)
            .disabled(self.clipboard_restore_pending)
            .tooltip("复制并保留窗口  ⇧↵")
            .on_click(cx.listener(|this, _, _, cx| this.restore_clipboard(false, cx)))
    }

    pub(super) fn preview_sidebar(&self, cx: &Context<Self>) -> AnyElement {
        let Some(candidate) = self.results.get(self.selected) else {
            return div().into_any_element();
        };
        let theme = cx.theme();
        div()
            .id("preview-sidebar")
            .test_support()
            .flex_shrink_0()
            .w(px(340.))
            .h_full()
            .pl_3()
            .pr_4()
            .pb_3()
            .border_l_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground)
                    .child(candidate.detail.clone())
                    .child(
                        Button::new("expand-preview")
                            .ghost()
                            .small()
                            .icon(IconName::Expand)
                            .label("展开")
                            .tooltip("查看完整内容  ⌘Y")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.expand_preview(window, cx)),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.preview_body(false, cx)))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(if candidate.kind == Kind::ClipboardImage {
                                candidate.title.clone()
                            } else {
                                format!("第 {} 项，共 {} 项", self.selected + 1, self.results.len())
                            }),
                    )
                    .child(self.preview_copy(cx)),
            )
            .into_any_element()
    }

    pub(super) fn preview_screen(&self, cx: &Context<Self>) -> AnyElement {
        let candidate = &self.results[self.selected];
        let theme = cx.theme();
        let image = candidate.kind == Kind::ClipboardImage;
        let zoom = self.clipboard_preview.zoom;
        div()
            .size_full()
            .flex()
            .flex_col()
            .p_4()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.dialog_focus)
            .capture_key_down(cx.listener(Self::key_down))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("close-clipboard-preview")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronLeft)
                            .label("返回")
                            .tooltip("关闭预览  Esc")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.close_preview(window, cx)),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_ellipsis()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(if image {
                                format!(
                                    "{}    ·    {}",
                                    candidate.title,
                                    candidate.detail.trim_start_matches("图片 · ")
                                )
                            } else {
                                candidate.detail.clone()
                            }),
                    )
                    .child(
                        Button::new("clip-prev")
                            .small()
                            .ghost()
                            .icon(IconName::ChevronLeft)
                            .tooltip("上一项  ↑")
                            .disabled(self.selected == 0)
                            .on_click(cx.listener(|this, _, _, cx| this.step_preview(false, cx))),
                    )
                    .child(div().text_size(px(12.)).child(format!(
                        "{} / {}",
                        self.selected + 1,
                        self.results.len()
                    )))
                    .child(
                        Button::new("clip-next")
                            .small()
                            .ghost()
                            .icon(IconName::ChevronRight)
                            .tooltip("下一项  ↓")
                            .disabled(self.selected + 1 >= self.results.len())
                            .on_click(cx.listener(|this, _, _, cx| this.step_preview(true, cx))),
                    )
                    .child(self.preview_copy(cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(self.preview_body(true, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap_2()
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .text_size(px(11.))
                            .flex_1()
                            .min_w_0()
                            .text_ellipsis()
                            .child(
                                if self.clipboard_restore_pending
                                    || self.clipboard_error.is_some()
                                    || self.status.starts_with("已复制")
                                {
                                    self.status.clone()
                                } else if image && zoom > 0 {
                                    "拖动或滚动查看细节    0 适应窗口    ↵ 复制并收起".into()
                                } else {
                                    "↑↓ 切换    ↵ 复制并收起    Esc 返回".into()
                                },
                            ),
                    )
                    .when(image, |bar| {
                        bar.child(
                            Button::new("clip-fit")
                                .small()
                                .ghost()
                                .label("适应")
                                .when(zoom == 0, |b| b.bg(theme.accent))
                                .on_click(cx.listener(|this, _, _, cx| this.zoom_preview(0, cx))),
                        )
                        .child(
                            Button::new("clip-actual")
                                .small()
                                .ghost()
                                .label("原尺寸")
                                .when(zoom == 2, |b| b.bg(theme.accent))
                                .on_click(cx.listener(|this, _, _, cx| this.zoom_preview(2, cx))),
                        )
                        .child(
                            Button::new("clip-minus")
                                .small()
                                .ghost()
                                .icon(IconName::Minus)
                                .disabled(zoom == 0)
                                .tooltip("缩小")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.zoom_preview(
                                        this.clipboard_preview.zoom.saturating_sub(1),
                                        cx,
                                    )
                                })),
                        )
                        .child(div().w(px(42.)).text_size(px(12.)).text_center().child(
                            if zoom == 0 {
                                "适应".into()
                            } else {
                                format!("{:.0}%", ZOOMS[zoom] * 100.)
                            },
                        ))
                        .child(
                            Button::new("clip-plus")
                                .small()
                                .ghost()
                                .icon(IconName::Plus)
                                .disabled(zoom + 1 >= ZOOMS.len())
                                .tooltip("放大")
                                .on_click(cx.listener(|this, _, _, cx| this.zoom_in(cx))),
                        )
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;
    use core::prelude::v1::test;
    use gpui_kit::test::TestWindowExt;
    #[test]
    fn text_pages_preserve_every_byte_across_multibyte_boundaries() {
        let text = format!(
            "{}文档🌙{}",
            "a".repeat(PAGE_BYTES - 1),
            "多行\n测试".repeat(4000)
        );
        let pages = (0..text.len().div_ceil(PAGE_BYTES))
            .map(|n| text_page(&text, n))
            .collect::<String>();
        assert_eq!(pages, text);
    }

    #[gpui::test]
    fn clipboard_preview_navigates_without_restoring_and_copies_the_displayed_id(
        cx: &mut TestAppContext,
    ) {
        let (handle, launcher) = fixture(cx);
        let (sender, requests) = async_channel::unbounded();
        let entry = |id: &str, payload: serde_json::Value| {
            serde_json::from_value::<clipboard::Entry>(serde_json::json!({
                "id":id, "title":id, "copied_at":0, "bytes":10, "payload":payload, "thumbnail":null
            }))
            .unwrap()
        };
        let photo = entry(
            "original",
            serde_json::json!({"Image":{"mime":"image/png","file":"starter-1024.png"}}),
        );
        let note = entry(
            "note",
            serde_json::json!({"Text":"多行\n文本".repeat(2400)}),
        );
        cx.update_window(handle.into(), |_, window, cx| {
            launcher.update(cx, |this, cx| {
                this.clipboard_worker = sender;
                this.clipboard_root =
                    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/icons");
                this.select_mode(Mode::Clipboard, window, cx);
                this.clipboard_event(
                    clipboard::Event::Snapshot(vec![note.clone(), photo.clone()]),
                    window,
                    cx,
                );
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            assert!(window.find("preview-sidebar").visible());
            assert!(window.find("clipboard-content").visible());
            window.click("clip-page-next", cx);
            window.press("down", cx);
            window.click("expand-preview", cx);
            assert!(window.find("image-detail").visible());
            assert!(requests.is_empty());
        })
        .unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(150));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
        window.click("clip-actual", cx);
        window.click("clip-plus", cx);
        assert_eq!(launcher.read(cx).clipboard_preview.zoom, 3);
        assert!(matches!(launcher.read(cx).clipboard_preview.image,Some(Ok(_))));
        window.press("left", cx);
        assert!(launcher.read(cx).clipboard_preview.image.is_none());
        assert!(window.find("clipboard-content").visible());
        window.press("right", cx);
        assert!(requests.is_empty());
        launcher.update(cx, |this, cx| {
            this.clipboard_event(
                clipboard::Event::Snapshot(vec![photo, note.clone()]),
                window,
                cx,
            );
            assert_eq!(this.results[this.selected].id, "original");
        });
        window.press("enter", cx);
        assert!(
            matches!(requests.try_recv(), Ok(clipboard::Command::Restore(id)) if id == "original")
        );
        launcher.update(cx, |this, cx| {
            this.clipboard_event(clipboard::Event::Snapshot(vec![note]), window, cx);
            assert_eq!(this.active_view, ActiveView::Launcher);
            assert!(this.input.focus_handle(cx).is_focused(window));
        });
    })
    .unwrap();
    }
}
