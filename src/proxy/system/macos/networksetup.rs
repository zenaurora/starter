//! Use the system tool only for ordinary, name-addressable services. Service
//! IDs in the journal remain authoritative across renames and location changes.
//! Never parse localized output or forward a PAC URL, password or bypass list.
#[cfg(test)]
mod tests;

use super::{SCNetworkService, SCPreferences, State, eligible, proxy_protocol, read};
use crate::proxy::system::{AUTO, PROTOCOLS};
use anyhow::{Context, Result, ensure};
use objc2_core_foundation::CFString;
use plist::{Dictionary, Value};
use std::{
    collections::BTreeMap,
    process::{Command, Stdio},
};

const SETTERS: [(&str, &str); 3] = [
    ("-setwebproxy", "-setwebproxystate"),
    ("-setsecurewebproxy", "-setsecurewebproxystate"),
    ("-setsocksfirewallproxy", "-setsocksfirewallproxystate"),
];
const AUTOMATIC: [&str; 2] = ["-setautoproxystate", "-setproxyautodiscovery"];

pub(super) struct Services {
    names: BTreeMap<String, String>,
    state: State,
}

fn preferences() -> Result<objc2_core_foundation::CFRetained<SCPreferences>> {
    SCPreferences::new(None, &CFString::from_str("Starter"), None)
        .context("无法读取当前系统网络设置")
}

impl Services {
    pub(super) fn current(saved: Option<&State>) -> Result<Option<Self>> {
        let prefs = preferences()?;
        let mut state = State::new();
        let mut names = BTreeMap::new();
        for service in eligible(&prefs)? {
            let id = service
                .service_id()
                .context("无法读取网络服务编号")?
                .to_string();
            if saved.is_some_and(|old| !old.contains_key(&id)) {
                continue;
            }
            let Some(protocol) = proxy_protocol(&service).filter(|p| p.enabled()) else {
                continue;
            };
            let values = read(&protocol)?;
            let name = service.name().context("无法读取网络服务名称")?.to_string();
            if !valid_name(&name) || Settings::parse(&values).is_none() {
                return Ok(None);
            }
            names.insert(id.clone(), name);
            state.insert(id, values);
        }
        if let Some(saved) = saved {
            for (id, old) in saved {
                // A service from a different location may have the same name.
                // Only the locked preferences API can address it by ID.
                if (!state.contains_key(id)
                    && SCNetworkService::copy(&prefs, &CFString::from_str(id)).is_some())
                    || Settings::parse(old).is_none()
                {
                    return Ok(None);
                }
            }
        }
        Ok(Some(Self { names, state }))
    }

    pub(super) fn change(self, edit: impl FnOnce(&mut State) -> Result<()>) -> Result<()> {
        let mut desired = self.state.clone();
        // Acquisition durably records every service before the first command.
        edit(&mut desired)?;
        for (id, before) in self.state {
            let name = &self.names[&id];
            let old = Settings::parse(&before).context("无法读取原代理设置")?;
            let target = Settings::parse(&desired[&id]).context("无法写入代理设置")?;
            old.transition(&target, |expected, action, next| {
                ensure!(
                    current(&id, name)? == *expected,
                    "网络设置已被其他程序修改，请重试"
                );
                action.run(name)?;
                let mut observed = current(&id, name)?;
                // Some versions keep the previous off switch when setting
                // the endpoint. Only enable an exact read-back of our write.
                if let Some(switch) = action.pending_enable(&observed, next) {
                    switch.run(name)?;
                    observed = current(&id, name)?;
                }
                ensure!(observed == *next, "系统代理设置未生效，请检查网络设置权限");
                Ok(())
            })?;
        }
        Ok(())
    }
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && !name.starts_with('-') && !name.contains(char::is_control)
}

fn current(id: &str, name: &str) -> Result<Settings> {
    let prefs = preferences()?;
    let protocol = eligible(&prefs)?
        .into_iter()
        .find(|s| {
            s.service_id().is_some_and(|v| v.to_string() == id)
                && s.name().is_some_and(|v| v.to_string() == name)
        })
        .and_then(|s| proxy_protocol(&s))
        .filter(|p| p.enabled())
        .context("网络位置或服务已经变更，请重试")?;
    Settings::parse(&read(&protocol)?).context("系统代理设置已经变更，请重试")
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Settings {
    manual: [Proxy; 3],
    automatic: [bool; 2],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Proxy {
    enabled: bool,
    address: Option<(String, u16)>,
}

fn flag(value: Option<&Value>) -> Option<bool> {
    match value {
        None => Some(false),
        Some(value) => match value.as_unsigned_integer()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
    }
}

impl Settings {
    fn parse(values: &Dictionary) -> Option<Self> {
        let mut settings = Self::default();
        for (proxy, [enabled, host, port]) in settings.manual.iter_mut().zip(PROTOCOLS) {
            // networksetup cannot round-trip authenticated proxy settings.
            let prefix = enabled.strip_suffix("Enable")?;
            if ["User", "Password", "UserName"]
                .iter()
                .any(|k| values.contains_key(&format!("{prefix}{k}")))
                || flag(values.get(&format!("{prefix}Authenticated")))?
            {
                return None;
            }
            proxy.enabled = flag(values.get(enabled))?;
            match (values.get(host), values.get(port)) {
                (None, None) if !proxy.enabled => {}
                (Some(host), Some(port)) => {
                    let host = host.as_string()?;
                    let port = u16::try_from(port.as_unsigned_integer()?).ok()?;
                    if port == 0
                        || host.is_empty()
                        || host.starts_with('-')
                        || !host
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b".-_:".contains(&c))
                    {
                        return None;
                    }
                    // Replacing a disabled remote endpoint via networksetup
                    // would briefly turn it on. Use a locked transaction for it.
                    if !proxy.enabled && !matches!(host, "localhost" | "127.0.0.1" | "::1") {
                        return None;
                    }
                    proxy.address = Some((host.into(), port));
                }
                _ => return None,
            }
        }
        for (enabled, key) in settings.automatic.iter_mut().zip(AUTO) {
            *enabled = flag(values.get(key))?;
        }
        Some(settings)
    }

    fn transition(
        mut self,
        target: &Self,
        mut apply: impl FnMut(&Self, Action<'_>, &Self) -> Result<()>,
    ) -> Result<()> {
        // Disable automatic selection before takeover. Enable it last on restore.
        for enabled in [false, true] {
            for (i, flag) in AUTOMATIC.iter().enumerate() {
                if target.automatic[i] == enabled && self.automatic[i] != enabled {
                    let mut next = self.clone();
                    next.automatic[i] = enabled;
                    apply(&self, Action::Switch(flag, enabled), &next)?;
                    self = next;
                }
            }
            if enabled {
                break;
            }
            for (i, (set, switch)) in SETTERS.iter().enumerate() {
                let want = &target.manual[i];
                if want.enabled
                    && let Some((host, port)) = &want.address
                    && self.manual[i].address != want.address
                {
                    // -set*proxy also turns the corresponding protocol on.
                    let mut next = self.clone();
                    next.manual[i].address.clone_from(&want.address);
                    next.manual[i].enabled = true;
                    apply(&self, Action::Address(set, host, *port), &next)?;
                    self = next;
                }
                // Never point traffic at an inactive local proxy, even briefly.
                // The system tool keeps the last loopback endpoint disabled.
                if self.manual[i].enabled != want.enabled {
                    let mut next = self.clone();
                    next.manual[i].enabled = want.enabled;
                    apply(&self, Action::Switch(switch, want.enabled), &next)?;
                    self = next;
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action<'a> {
    Switch(&'static str, bool),
    Address(&'static str, &'a str, u16),
}

impl Action<'_> {
    fn pending_enable(&self, observed: &Settings, expected: &Settings) -> Option<Action<'static>> {
        let Self::Address(set, _, _) = self else {
            return None;
        };
        let i = SETTERS.iter().position(|(flag, _)| flag == set)?;
        let mut off = expected.clone();
        off.manual[i].enabled = false;
        (observed == &off).then_some(Action::Switch(SETTERS[i].1, true))
    }

    fn command(&self, name: &str) -> Command {
        let mut cmd = Command::new("/usr/sbin/networksetup");
        match self {
            Self::Switch(flag, on) => {
                cmd.args([*flag, name, if *on { "on" } else { "off" }]);
            }
            Self::Address(flag, host, port) => {
                cmd.args([*flag, name, *host]).arg(port.to_string());
            }
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    fn run(&self, name: &str) -> Result<()> {
        let status = self
            .command(name)
            .status()
            .context("无法运行 macOS 网络设置工具")?;
        ensure!(
            status.success(),
            "系统拒绝修改代理，请检查账户的网络设置权限"
        );
        Ok(())
    }
}
