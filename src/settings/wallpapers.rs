use super::*;
use anyhow::Context as _;
use gpui_kit::component::{
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    tooltip::Tooltip,
};
use starter::{
    config::WallpaperConfig,
    wallpaper::{self, Library, Step},
};
use std::{path::Path, sync::Arc};

const PAGE_SIZE: usize = 6;

#[derive(Clone)]
struct Collection {
    key: String,
    count: usize,
}

impl SelectItem for Collection {
    type Value = String;
    fn value(&self) -> &String {
        &self.key
    }
    fn title(&self) -> SharedString {
        let name = match self.key.as_str() {
            "" => "全部壁纸".into(),
            "." => "本地壁纸".into(),
            key => key.replace("omarchy/", "Omarchy / "),
        };
        format!("{name}  ({})", self.count).into()
    }
}

type Collections = SearchableVec<Collection>;

pub(super) struct Gallery {
    library: Library,
    selector: Entity<SelectState<Collections>>,
    minutes: Entity<InputState>,
    hotkey: Entity<HotkeyEditor>,
    editing_hotkey: bool,
    images: Vec<PathBuf>,
    current: Option<PathBuf>,
    page: usize,
    previews: Vec<Option<Arc<Image>>>,
    loading: bool,
    task: Option<Task<()>>,
    _subscription: Subscription,
}

impl Gallery {
    fn new(config: &WallpaperConfig, window: &mut Window, cx: &mut Context<Settings>) -> Self {
        let selector = cx.new(|cx| {
            SelectState::new(Collections::new(vec![]), None, window, cx).searchable(true)
        });
        let subscription = cx.subscribe_in(&selector, window, |settings, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(key)) = event {
                settings.draft.wallpaper.collection = key.clone();
                let gallery = settings.gallery.as_mut().unwrap();
                gallery.select(key, cx);
                window.focus(&settings.focus, cx);
            }
        });
        Self {
            library: Library::default(),
            selector,
            minutes: cx.new(|cx| {
                InputState::new(window, cx).default_value(config.interval_minutes.to_string())
            }),
            hotkey: cx.new(|cx| {
                HotkeyEditor::new("下一张壁纸快捷键", &config.next_hotkey, window, cx)
                    .without_label()
            }),
            editing_hotkey: false,
            images: vec![],
            current: None,
            page: 0,
            previews: vec![],
            loading: true,
            task: None,
            _subscription: subscription,
        }
    }

    pub(super) fn values(&self, config: &mut WallpaperConfig, cx: &App) -> anyhow::Result<()> {
        config.interval_minutes = self
            .minutes
            .read(cx)
            .value()
            .trim()
            .parse()
            .context("壁纸轮换间隔请填写 1 到 65535 之间的整数分钟")?;
        config.next_hotkey = self.hotkey.read(cx).value(cx)?;
        Ok(())
    }

    fn refresh(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Settings>) {
        self.loading = true;
        self.current = wallpaper::current();
        let scan = cx
            .background_executor()
            .spawn(async move { Library::scan(&root) });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = scan.await;
            let _ = this.update_in(cx, |settings, window, cx| {
                let gallery = settings.gallery.as_mut().unwrap();
                gallery.loading = false;
                gallery.library = result.unwrap_or_else(|error| {
                    settings.error = Some(format!("{error:#}"));
                    Library::default()
                });
                let selected = &settings.draft.wallpaper.collection;
                let groups = &gallery.library.collections;
                let mut items = vec![Collection {
                    key: String::new(),
                    count: groups.values().map(Vec::len).sum(),
                }];
                items.extend(groups.iter().map(|(key, images)| Collection {
                    key: key.clone(),
                    count: images.len(),
                }));
                if !selected.is_empty() && !groups.contains_key(selected) {
                    items.push(Collection {
                        key: selected.clone(),
                        count: 0,
                    });
                }
                gallery.selector.update(cx, |menu, cx| {
                    menu.set_items(Collections::new(items), window, cx);
                    menu.set_selected_value(selected, window, cx);
                });
                gallery.select(selected, cx);
            });
        }));
        cx.notify();
    }

    fn select(&mut self, key: &str, cx: &mut Context<Settings>) {
        self.images = self.library.images(key);
        self.show_page(self.current_page().unwrap_or(0), cx);
    }

    fn current_page(&self) -> Option<usize> {
        let current = self.current.as_ref()?;
        self.images
            .iter()
            .position(|p| p == current)
            .map(|i| i / PAGE_SIZE)
    }

    fn page_images(&self) -> &[PathBuf] {
        let start = self.page * PAGE_SIZE;
        &self.images[start..self.images.len().min(start + PAGE_SIZE)]
    }

    fn show_page(&mut self, page: usize, cx: &mut Context<Settings>) {
        self.page = page.min(self.images.len().saturating_sub(1) / PAGE_SIZE);
        self.previews.clear();
        let paths = self.page_images().to_vec();
        // Replacing the task cancels the previous page. Decode serially to
        // bound peak memory even when rapidly paging through 6K originals.
        self.task = Some(cx.spawn(async move |this, cx| {
            for path in paths {
                let preview = cx
                    .background_executor()
                    .spawn(async move {
                        wallpaper::thumbnail(&path)
                            .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Jpeg, bytes)))
                    })
                    .await;
                if this
                    .update(cx, |settings, cx| {
                        settings.gallery.as_mut().unwrap().previews.push(preview);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        cx.notify();
    }
}

impl Settings {
    pub fn show_wallpapers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker = None;
        self.tab = Tab::Wallpapers;
        self.error = None;
        self.content_scroll.set_offset(Point::default());
        window.focus(&self.focus, cx);
        self.gallery
            .get_or_insert_with(|| Gallery::new(&self.draft.wallpaper, window, cx))
            .refresh(self.wallpaper_root.clone(), window, cx);
    }

    pub fn wallpaper_changed(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(gallery) = &mut self.gallery else {
            return;
        };
        gallery.current = Some(path.to_owned());
        if self.tab == Tab::Wallpapers && !gallery.loading {
            if let Some(page) = gallery.current_page()
                && page != gallery.page
            {
                gallery.show_page(page, cx);
            }
            cx.notify();
        }
    }

    fn step_wallpaper(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let gallery = self.gallery.as_ref().unwrap();
        if let Some(path) = wallpaper::pick(&gallery.images, gallery.current.as_deref(), step) {
            self.error = None;
            window.focus(&self.focus, cx);
            cx.emit(Event::SetWallpaper(path.to_owned()));
        } else {
            self.error = Some("没有可用的壁纸，请添加图片并刷新".into());
            cx.notify();
        }
    }

    pub(super) fn wallpaper_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.focus.is_focused(window) || event.is_held {
            return false;
        }
        let key = &event.keystroke;
        match key.key.as_str() {
            "left" if key.modifiers == Modifiers::default() => {
                self.step_wallpaper(Step::Previous, window, cx)
            }
            "right" if key.modifiers == Modifiers::default() => {
                self.step_wallpaper(Step::Next, window, cx)
            }
            "r" if key.modifiers.platform => self.show_wallpapers(window, cx),
            _ => return false,
        }
        true
    }

    pub(super) fn wallpaper_content(&self, cx: &Context<Self>) -> AnyElement {
        let gallery = self.gallery.as_ref().unwrap();
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_2()
            .child(gallery.toolbar(cx))
            .child(gallery.grid(&self.wallpaper_root, cx))
            .child(gallery.navigation(&self.wallpaper_root, cx))
            .child(gallery.rotation(&self.draft.wallpaper, cx))
            .child(gallery.shortcut(cx))
            .when(gallery.editing_hotkey, |body| {
                body.child(gallery.hotkey.clone())
            })
            .into_any_element()
    }
}

impl Gallery {
    fn toolbar(&self, cx: &Context<Settings>) -> impl IntoElement {
        let theme = cx.theme();
        let pages = self.images.len().div_ceil(PAGE_SIZE).max(1);
        let page = self.page;
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Select::new(&self.selector)
                    .id("wallpaper-collection")
                    .accessibility_label("壁纸主题")
                    .placeholder("读取壁纸…")
                    .search_placeholder("搜索主题")
                    .menu_max_h(px(240.))
                    .w(px(264.))
                    .small()
                    .disabled(self.loading),
            )
            .child(
                Button::new("open-wallpapers")
                    .icon(IconName::FolderOpen)
                    .ghost()
                    .small()
                    .tooltip("打开壁纸目录，可添加自己的图片")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let root = &this.wallpaper_root;
                        if let Err(error) = std::fs::create_dir_all(root)
                            .map_err(anyhow::Error::from)
                            .and_then(|_| crate::platform::open_target(root))
                        {
                            this.error = Some(format!("无法打开壁纸目录：{error:#}"));
                            cx.notify();
                        }
                    })),
            )
            .child(
                Button::new("refresh-wallpapers")
                    .icon(IconName::RefreshCw)
                    .ghost()
                    .small()
                    .tooltip("刷新壁纸库  ⌘R")
                    .on_click(cx.listener(|this, _, window, cx| this.show_wallpapers(window, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("wallpaper-page-back")
                    .icon(IconName::ChevronLeft)
                    .ghost()
                    .small()
                    .tooltip("上一页")
                    .disabled(page == 0 || self.loading)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.gallery
                            .as_mut()
                            .unwrap()
                            .show_page(page.saturating_sub(1), cx)
                    })),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.muted_foreground)
                    .child(format!("{} / {pages}", page + 1)),
            )
            .child(
                Button::new("wallpaper-page-forward")
                    .icon(IconName::ChevronRight)
                    .ghost()
                    .small()
                    .tooltip("下一页")
                    .disabled(page + 1 == pages || self.loading)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.gallery.as_mut().unwrap().show_page(page + 1, cx)
                    })),
            )
    }

    fn grid(&self, root: &Path, cx: &Context<Settings>) -> impl IntoElement {
        let theme = cx.theme();
        let mut grid = div().w_full().flex().flex_col().gap_2();
        if self.loading || self.images.is_empty() {
            return grid
                .h(px(112.))
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(theme.muted_foreground)
                .child(if self.loading {
                    "正在读取壁纸…"
                } else {
                    "这里还没有壁纸。点文件夹添加图片，再点刷新。"
                });
        }
        for (row_index, paths) in self.page_images().chunks(3).enumerate() {
            let mut row = div().flex().gap_2();
            for (column, path) in paths.iter().enumerate() {
                let index = row_index * 3 + column;
                row = row.child(self.tile(index, path, root, cx));
            }
            for _ in paths.len()..3 {
                row = row.child(div().flex_1());
            }
            grid = grid.child(row);
        }

        grid
    }

    fn tile(
        &self,
        index: usize,
        path: &Path,
        root: &Path,
        cx: &Context<Settings>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let selected = self.current.as_deref() == Some(path);
        let file = path.to_owned();
        let label = wallpaper_label(path, root);
        let tile = div()
            .id(("wallpaper-tile", index))
            .test_support()
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(88.))
            .rounded_md()
            .overflow_hidden()
            .bg(theme.muted)
            .flex()
            .items_center()
            .justify_center()
            .border_2()
            .border_color(if selected {
                theme.primary
            } else {
                theme.background
            })
            .hover(|tile| tile.border_color(theme.primary))
            .cursor_pointer()
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.error = None;
                window.focus(&this.focus, cx);
                cx.emit(Event::SetWallpaper(file.clone()));
            }));
        let tile = match self.previews.get(index) {
            Some(Some(preview)) => tile.child(
                img(preview.clone())
                    .size_full()
                    .object_fit(ObjectFit::Cover),
            ),
            Some(None) => tile.text_size(px(12.)).child("无法预览"),
            None => tile,
        };
        tile.when(selected, |tile| {
            tile.child(
                div()
                    .absolute()
                    .bottom_1()
                    .right_1()
                    .rounded_sm()
                    .px_1()
                    .bg(theme.primary)
                    .text_size(px(11.))
                    .text_color(theme.primary_foreground)
                    .child("当前"),
            )
        })
    }

    fn navigation(&self, root: &Path, cx: &Context<Settings>) -> impl IntoElement {
        let current = self
            .current
            .as_deref()
            .filter(|p| p.starts_with(root))
            .map(|p| wallpaper_label(p, root))
            .unwrap_or_else(|| "当前使用系统或其他壁纸".into());
        let mut navigation = div().flex().items_center().gap_2().child(
            div()
                .flex_1()
                .min_w_0()
                .text_ellipsis()
                .text_size(px(12.))
                .child(current),
        );
        for (id, label, step) in [
            ("wallpaper-prev", "上一张", Step::Previous),
            ("wallpaper-next", "下一张", Step::Next),
        ] {
            navigation = navigation.child(
                Button::new(id)
                    .small()
                    .label(label)
                    .disabled(self.loading || self.images.is_empty())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.step_wallpaper(step, window, cx)
                    })),
            );
        }

        navigation
    }

    fn rotation(&self, config: &WallpaperConfig, cx: &Context<Settings>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(theme.border)
            .pt_3()
            .text_size(px(13.))
            .child("自动轮换")
            .child(
                Switch::new("wallpaper-rotate")
                    .checked(config.rotate)
                    .on_change(cx.listener(|this, value, _, cx| {
                        this.draft.wallpaper.rotate = *value;
                        cx.notify();
                    })),
            )
            .child(div().ml_3().child("每"))
            .child(
                div().w(px(72.)).child(
                    Input::new(&self.minutes)
                        .id("wallpaper-minutes")
                        .aria_label("轮换间隔（分钟）")
                        .small(),
                ),
            )
            .child("分钟")
            .child(div().flex_1())
            .child("随机顺序")
            .child(
                Switch::new("wallpaper-shuffle")
                    .checked(config.shuffle)
                    .on_change(cx.listener(|this, value, _, cx| {
                        this.draft.wallpaper.shuffle = *value;
                        cx.notify();
                    })),
            )
    }

    fn shortcut(&self, cx: &Context<Settings>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .items_center()
            .gap_2()
            .mt_1()
            .text_size(px(13.))
            .child("下一张壁纸快捷键")
            .when(!self.editing_hotkey, |row| {
                match self.hotkey.read(cx).value(cx) {
                    Ok(value) => row.child(Settings::hotkey_badges(&value, cx)),
                    Err(_) => row.child(div().text_color(theme.danger).child("尚未设置完整")),
                }
            })
            .child(div().flex_1())
            .child(
                Button::new("wallpaper-edit-key")
                    .small()
                    .ghost()
                    .label(if self.editing_hotkey {
                        "收起"
                    } else {
                        "设置全局快捷键"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        let gallery = this.gallery.as_mut().unwrap();
                        gallery.editing_hotkey = !gallery.editing_hotkey;
                        if gallery.editing_hotkey {
                            this.content_scroll.scroll_to_bottom();
                        }
                        window.focus(&this.focus, cx);
                        cx.notify();
                    })),
            )
    }
}

fn wallpaper_label(path: &Path, root: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    relative
        .strip_prefix("omarchy")
        .unwrap_or(relative)
        .with_extension("")
        .display()
        .to_string()
        .replace('/', " / ")
}
