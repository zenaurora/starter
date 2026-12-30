//! macOS menu objects stay on GPUI's main thread. Menu IDs contain only
//! operations or internal node IDs, never an endpoint or subscription token.

use anyhow::Result;
use starter::proxy::{Mode, Run, Snapshot};
use tray_icon::menu::{CheckMenuItem, MenuItem, PredefinedMenuItem, Submenu};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Nodes,
    Apps(String),
    Rules,
    Connections,
    Usage,
    Sources,
    Settings,
    Run(Run),
    Mode(Mode),
    Select(String),
    Find(String),
    Test,
    Speed,
    Update,
}

impl Action {
    /// Also used by /proxy. A node query preserves case and spaces.
    pub fn parse(tail: &str) -> Self {
        let tail = tail.trim();
        let (verb, query) = tail.split_once(char::is_whitespace).unwrap_or((tail, ""));
        if matches!(
            verb.to_ascii_lowercase().as_str(),
            "apps" | "app" | "应用" | "应用代理"
        ) {
            return Self::Apps(query.trim().to_owned());
        }
        match tail.to_ascii_lowercase().as_str() {
            "" => Self::Open,
            "nodes" | "节点" => Self::Nodes,
            "rules" | "分流" | "网络规则" => Self::Rules,
            "connections" | "连接" => Self::Connections,
            "stats" | "traffic" | "流量" | "统计" => Self::Usage,
            "subscriptions" | "订阅" => Self::Sources,
            "settings" | "设置" => Self::Settings,
            "on" | "开启" => Self::Run(Run::System),
            "off" | "关闭" => Self::Run(Run::Off),
            "local" | "本地" => Self::Run(Run::Local),
            "rule" | "规则" => Self::Mode(Mode::Rule),
            "global" | "全局" => Self::Mode(Mode::Global),
            "direct" | "直连" => Self::Mode(Mode::Direct),
            "test" | "延迟" | "测速" => Self::Test,
            "speed" | "网速" => Self::Speed,
            "update" | "更新" => Self::Update,
            _ => Self::Find(tail.into()),
        }
    }

    pub fn from_menu(id: &str) -> Option<Self> {
        let name = id.strip_prefix("proxy/")?;
        Some(if let Some(id) = name.strip_prefix("node/") {
            Self::Select(id.to_owned())
        } else {
            Self::parse(name)
        })
    }
}

pub(super) struct ProxyMenu {
    pub root: Submenu,
    status: MenuItem,
    system: MenuItem,
    local: MenuItem,
    off: MenuItem,
    modes: [CheckMenuItem; 3],
    nodes: Submenu,
    shown: Vec<(String, String, bool)>,
    test: MenuItem,
    update: MenuItem,
}

fn item(id: &str, title: &str) -> MenuItem {
    MenuItem::with_id(format!("proxy/{id}"), title, true, None)
}

impl ProxyMenu {
    pub fn new() -> Result<Self> {
        let root = Submenu::new("代理", true);
        let status = MenuItem::new("未开启", false, None);
        let system = item("on", "开启系统代理");
        let local = item("local", "仅开启本地代理");
        let off = item("off", "关闭代理");
        let modes = Mode::ALL.map(|mode| {
            CheckMenuItem::with_id(
                format!("proxy/{}", mode.label()),
                mode.label(),
                true,
                mode == Mode::Rule,
                None,
            )
        });
        let nodes = Submenu::new("切换节点", false);
        let test = item("test", "批量测延迟");
        let update = item("update", "更新订阅");
        root.append_items(&[
            &item("", "代理管理…"),
            &status,
            &PredefinedMenuItem::separator(),
            &system,
            &local,
            &off,
            &PredefinedMenuItem::separator(),
            &modes[0],
            &modes[1],
            &modes[2],
            &PredefinedMenuItem::separator(),
            &nodes,
            &item("apps", "应用代理…"),
            &item("rules", "网络规则…"),
            &item("subscriptions", "订阅管理…"),
            &test,
            &update,
            &PredefinedMenuItem::separator(),
            &item("connections", "实时连接…"),
            &item("stats", "流量统计…"),
            &item("settings", "代理设置…"),
        ])?;
        let mut menu = Self {
            root,
            status,
            system,
            local,
            off,
            modes,
            nodes,
            shown: vec![],
            test,
            update,
        };
        menu.sync(&Snapshot::default())?;
        Ok(menu)
    }

    pub fn sync(&mut self, state: &Snapshot) -> Result<()> {
        let status = match state.run {
            Run::Off => "已关闭",
            Run::Local => "仅本地",
            Run::System => "系统代理",
        };
        let selected = state.selected();
        self.status.set_text(if let Some(error) = &state.error {
            format!("⚠ {}", short(error))
        } else if state.busy {
            "正在处理…".into()
        } else if let Some(node) = selected {
            format!("{status} · {}", short(&node.name))
        } else {
            "未添加节点".into()
        });
        self.root.set_text(match state.run {
            Run::Off if state.error.is_some() => "代理 · 请检查",
            Run::Off => "代理",
            Run::Local => "代理 · 本地",
            Run::System => "代理 · 已开启",
        });
        let usable = selected.is_some() && !state.busy;
        self.system.set_enabled(usable && state.run != Run::System);
        self.local.set_enabled(usable && state.run != Run::Local);
        self.off
            .set_enabled(state.run != Run::Off || state.recovery_pending);
        self.off.set_text(if state.recovery_pending {
            "重试恢复网络设置"
        } else {
            "关闭代理"
        });
        for (item, mode) in self.modes.iter().zip(Mode::ALL) {
            item.set_checked(state.prefs.mode == mode);
            item.set_enabled(usable);
        }
        self.test.set_enabled(usable && !state.testing);
        self.test.set_text(if state.testing {
            "正在测速…"
        } else {
            "批量测延迟"
        });
        self.update
            .set_enabled(!state.busy && state.sources.iter().any(|s| s.can_update));
        self.nodes.set_enabled(usable);
        // Native menus do not virtualize thousands of rows. Keep the current
        // node visible, and leave the full searchable library in the panel.
        let shown: Vec<_> = selected
            .into_iter()
            .chain(state.nodes.iter().filter(|node| selected != Some(node)))
            .take(20)
            .map(|node| (node.id.clone(), short(&node.name), Some(node) == selected))
            .collect();
        if self.shown != shown {
            while self.nodes.remove_at(0).is_some() {}
            for (id, label, checked) in &shown {
                self.nodes.append(&CheckMenuItem::with_id(
                    format!("proxy/node/{id}"),
                    label,
                    true,
                    *checked,
                    None,
                ))?;
            }
            self.nodes.append(&PredefinedMenuItem::separator())?;
            self.nodes.append(&item("nodes", "所有节点…"))?;
            self.shown = shown;
        }
        Ok(())
    }
}

fn short(text: &str) -> String {
    text.chars().take(36).collect::<String>().replace('&', "&&")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcuts_and_native_ids_dispatch_the_same_action() {
        assert_eq!(Action::parse("Global"), Action::Mode(Mode::Global));
        assert_eq!(
            Action::from_menu("proxy/全局"),
            Some(Action::parse("global"))
        );
        assert_eq!(Action::parse(" HK 01 "), Action::Find("HK 01".into()));
        assert_eq!(
            Action::from_menu("proxy/node/n-1"),
            Some(Action::Select("n-1".into()))
        );
        assert_eq!(Action::from_menu("proxy/nodes"), Some(Action::Nodes));
        assert_eq!(
            Action::from_menu("proxy/apps"),
            Some(Action::parse("应用代理"))
        );
        assert_ne!(Action::parse("apps"), Action::parse("rules"));
        assert_eq!(
            Action::parse("apps Google Chrome"),
            Action::parse("应用 Google Chrome")
        );
        assert_eq!(Action::parse("apps Safari"), Action::Apps("Safari".into()));
        assert_eq!(Action::parse("流量"), Action::Usage);
        assert_eq!(Action::parse("connections"), Action::Connections);
        assert_eq!(Action::parse("speed"), Action::Speed);
        assert_eq!(Action::from_menu("unrelated"), None);
    }
}
