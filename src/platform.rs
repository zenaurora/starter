use anyhow::{Result, bail};
use async_channel::{Receiver, Sender};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState, hotkey::HotKey};
use gpui::{App, Window};
use starter::{
    config::Config,
    hotkeys::{self, Action},
    opening,
};
use std::{path::Path, process::Command};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

#[derive(Clone, Debug)]
pub enum Event {
    Toggle,
    Applications(Vec<String>),
    OpenSettings,
    OpenReminders,
    NextWallpaper,
    OpenSystem,
    OpenConfig,
    Reload,
    Refresh,
    Quit,
}

/// Own OS resources on GPUI's main thread, including when the window is hidden.
pub struct Shell {
    manager: GlobalHotKeyManager,
    bindings: Vec<(HotKey, Action)>,
    _tray: TrayIcon,
}

pub struct ShellSetup {
    pub shell: Shell,
    pub warning: Option<String>,
    pub hotkey_events: Receiver<u32>,
}

impl Shell {
    pub fn start(config: &Config, sender: Sender<Event>) -> Result<ShellSetup> {
        let manager = GlobalHotKeyManager::new()?;
        let menu = Menu::new();
        let items = [
            (MenuItem::new("打开 Starter", true, None), Event::Toggle),
            (MenuItem::new("快速提醒…", true, None), Event::OpenReminders),
            (
                MenuItem::new("下一张壁纸", true, None),
                Event::NextWallpaper,
            ),
            (
                MenuItem::new("系统命令与设置…", true, None),
                Event::OpenSystem,
            ),
            (MenuItem::new("设置…", true, None), Event::OpenSettings),
            (MenuItem::new("打开配置文件", true, None), Event::OpenConfig),
            (MenuItem::new("重新加载配置", true, None), Event::Reload),
            (
                MenuItem::new("刷新应用与文件列表", true, None),
                Event::Refresh,
            ),
            (MenuItem::new("退出 Starter", true, None), Event::Quit),
        ];
        for (item, event) in &items {
            if matches!(event, Event::Refresh) {
                menu.append(&PredefinedMenuItem::separator())?;
            }
            menu.append(item)?;
        }
        let mapping: Vec<_> = items
            .iter()
            .map(|(item, event)| (item.id().clone(), event.clone()))
            .collect();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some((_, action)) = mapping.iter().find(|(id, _)| *id == event.id) {
                let _ = sender.try_send(action.clone());
            }
        }));
        let tray = TrayIconBuilder::new()
            .with_tooltip("Starter")
            .with_icon_templated(tray_icon()?)
            .with_menu(Box::new(menu))
            .build()?;
        let (key_sender, key_receiver) = async_channel::unbounded();
        // Route by the active hotkey IDs at receipt time, so reloading config works.
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                let _ = key_sender.try_send(event.id);
            }
        }));
        let mut shell = Self {
            manager,
            bindings: Vec::new(),
            _tray: tray,
        };
        let warning = shell.rebind(config).err().map(|e| {
            format!("全局快捷键绑定失败：{e:#}。请打开配置文件修改，或暂时停用占用快捷键的应用。")
        });
        Ok(ShellSetup {
            shell,
            warning,
            hotkey_events: key_receiver,
        })
    }

    pub fn event_for(&self, id: u32) -> Option<Event> {
        self.bindings
            .iter()
            .find(|(key, _)| key.id() == id)
            .map(|(_, action)| match action {
                Action::Toggle => Event::Toggle,
                Action::NextWallpaper => Event::NextWallpaper,
                Action::Applications(apps) => Event::Applications(apps.clone()),
            })
    }

    pub fn rebind(&mut self, config: &Config) -> Result<()> {
        let next = hotkeys::bindings(config)?;
        self.change_keys(
            &self.keys(),
            &next.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        )?;
        self.bindings = next;
        Ok(())
    }

    fn keys(&self) -> Vec<HotKey> {
        self.bindings.iter().map(|(key, _)| *key).collect()
    }

    fn change_keys(&self, old: &[HotKey], next: &[HotKey]) -> Result<()> {
        hotkeys::reconcile(
            old,
            next,
            |key| self.manager.register(key).map_err(Into::into),
            |key| self.manager.unregister(key).map_err(Into::into),
        )
    }
}

impl Drop for Shell {
    fn drop(&mut self) {
        let _ = self.manager.unregister_all(&self.keys());
    }
}

fn tray_icon() -> Result<Icon> {
    let bytes = include_bytes!("../resources/icons/tray-template.png").as_slice();
    // macOS displays this 72 px template at 18 pt, including on Retina screens.
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)?.into_rgba8();
    let (width, height) = image.dimensions();
    Ok(Icon::from_rgba(image.into_raw(), width, height)?)
}

pub fn open_target(path: &Path) -> Result<()> {
    opening::open(path, None)
}

pub fn reveal(path: &Path) -> Result<()> {
    let status = Command::new("/usr/bin/open").arg("-R").arg(path).status()?;
    if !status.success() {
        bail!("无法在 Finder 中定位文件");
    }
    Ok(())
}

/// Let the floating launcher join the current app's Space, including full screen.
pub fn configure_launcher_window(window: &Window) {
    use objc2::{msg_send, runtime::AnyObject};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::AppKit(handle) = handle.as_raw()
    {
        // SAFETY: GPUI owns this live NSView and its NSWindow. Window creation
        // runs on the main thread; these borrowed pointers stay in this callback.
        unsafe {
            let view = handle.ns_view.as_ptr().cast::<AnyObject>();
            let native_window: *mut AnyObject = msg_send![view, window];
            if let Some(native_window) = native_window.as_ref() {
                // GPUI creates PopUp as a nonactivating NSPanel, but at a menu
                // level that covers IME candidates. Use Floating level.
                let _: () = msg_send![native_window, setLevel: 3isize];
                let mut behavior: usize = msg_send![native_window, collectionBehavior];
                behavior |= (1 << 0) | (1 << 8); // CanJoinAllSpaces, FullScreenAuxiliary
                if objc2::available!(macos = 13.0) {
                    // Primary, Auxiliary and CanJoinAllApplications are mutually
                    // exclusive. The latter is intended for system overlays.
                    behavior &= !((1 << 16) | (1 << 17));
                    behavior |= 1 << 18;
                }
                let _: () = msg_send![native_window, setCollectionBehavior: behavior];
                let _: () = msg_send![native_window, setHidesOnDeactivate: false];
            }
        }
    }
}

pub fn hide(window: &mut Window, cx: &mut App) {
    use objc2::{msg_send, runtime::AnyObject};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::AppKit(handle) = handle.as_raw()
    {
        // SAFETY: GPUI owns the live view/window; called on its UI thread.
        unsafe {
            let view = handle.ns_view.as_ptr().cast::<AnyObject>();
            let native_window: *mut AnyObject = msg_send![view, window];
            let _: () = msg_send![native_window, orderOut: std::ptr::null::<AnyObject>()];
        }
    }
    // Release application activation and the panel's keyboard focus.
    cx.hide();
}

pub fn show(window: &mut Window, cx: &mut App) {
    use objc2::{msg_send, runtime::AnyObject};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    if let Ok(handle) = HasWindowHandle::window_handle(window)
        && let RawWindowHandle::AppKit(handle) = handle.as_raw()
    {
        // SAFETY: GPUI owns the live view/window; called on its UI thread.
        unsafe {
            let view = handle.ns_view.as_ptr().cast::<AnyObject>();
            let native_window: *mut AnyObject = msg_send![view, window];
            // Bring the panel forward and make it receive keyboard input.
            let _: () = msg_send![native_window, orderFrontRegardless];
            let _: () = msg_send![native_window, makeKeyWindow];
        }
    }
    cx.activate(true);
}
