//! Native GPUI startup shared by Starter and its monitor preview.
use crate::{platform, ui::Launcher};
use gpui::*;
use gpui_kit::base::Root;

gpui_kit::assets::icon_assets!(
    ExtraIcons,
    [
        AppWindow,
        Activity,
        Radar,
        Zap,
        Gauge,
        Cable,
        Radio,
        MapPin,
        Wallpaper,
        FolderSearch,
        FolderPlus,
        Keyboard,
        Tag,
        Command,
        CornerDownLeft,
        StarFill,
        Clock,
        BookOpen,
        CircleCheck,
        Circle,
        FileText,
        Link,
        Ellipsis,
        Pin,
        Pencil,
        TriangleAlert,
        RefreshCw,
        Clipboard,
        ChevronLeft,
        ChevronRight,
        Expand,
        Minus,
        Trash
    ]
);

struct AppAssets;
impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match ExtraIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => gpui_kit::assets::Assets.load(path),
        }
    }
    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        Ok(paths)
    }
}

pub fn run(
    app_id: &'static str,
    create: fn(&mut Window, &mut Context<Launcher>) -> Launcher,
    on_ready: fn(),
) {
    let background = std::env::args_os().any(|arg| arg == starter::startup::BACKGROUND_ARG);
    gpui_platform::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(None, size(px(720.), px(560.)), cx)),
                titlebar: None,
                kind: WindowKind::PopUp,
                is_resizable: false,
                is_minimizable: false,
                app_id: Some(app_id.into()),
                focus: !background,
                show: !background,
                ..Default::default()
            };
            let opening = cx.open_window(options, move |window, cx| {
                platform::configure_launcher_window(window);
                let launcher = cx.new(|cx| {
                    let mut launcher = create(window, cx);
                    if background {
                        launcher.start_background(window, cx);
                    }
                    launcher
                });
                cx.new(|cx| Root::new(launcher, window, cx))
            });
            // Dropping the GPUI task cancels window creation. Acknowledge an
            // update only once the launcher has opened and drawn its first frame.
            cx.spawn(async move |cx| {
                let result = opening.await;
                cx.update(|cx| match result {
                    Ok(_) => {
                        on_ready();
                        cx.set_activation_policy(ActivationPolicy::Accessory);
                        if !background {
                            cx.activate(true);
                        }
                    }
                    Err(error) => {
                        eprintln!("Cannot open Starter: {error:#}");
                        cx.quit();
                    }
                });
            })
            .detach();
        });
}
