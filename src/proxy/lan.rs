//! LAN access is opt-in, scoped to private IPv4 sources, and requires a
//! generated password. Only local clients skip authentication. Diagnostic
//! cores and exported Clash profiles never inherit this listener.

use super::{
    concord::random,
    profile::{Library, SELECTOR, app_line, effective},
};
use anyhow::Result;
use serde_json::{Value, json};
use std::{fmt, net::IpAddr};

const PRIVATE: [&str; 3] = ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16"];
pub const USERNAME: &str = "starter";

#[derive(Clone, PartialEq, Eq)]
pub struct Lan {
    pub addresses: Vec<String>,
    password: String,
}

impl fmt::Debug for Lan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lan").finish_non_exhaustive()
    }
}

impl Lan {
    pub fn password(&self) -> &str {
        &self.password
    }

    pub(super) fn local(password: &str, port: u16) -> Self {
        let mut addresses = Vec::new();
        if let Ok(networks) = sysinfo::Networks::new_with_refreshed_list() {
            for (name, net) in networks.iter() {
                if !name.to_string_lossy().starts_with("en") {
                    continue;
                }
                for network in net.ip_networks() {
                    if let IpAddr::V4(addr) = network.addr
                        && addr.is_private()
                    {
                        addresses.push(format!("{addr}:{port}"));
                    }
                }
            }
        }
        addresses.sort();
        addresses.dedup();
        Self {
            addresses,
            password: password.to_owned(),
        }
    }
}

impl Library {
    pub fn set_lan(&mut self, enabled: bool) -> Result<()> {
        self.lan_password = enabled
            .then(|| random::<12>().map(hex::encode))
            .transpose()?;
        Ok(())
    }

    pub fn live_profile(&self) -> Result<Value> {
        let mut profile = self.profile(self.prefs.port)?;
        // Use ordinary rule-mode IN-NAME rules instead of a forced listener
        // proxy. Global and Direct must still override an app assignment.
        let mut listeners = Vec::new();
        let mut routes = Vec::new();
        let unavailable = self.prefs.unavailable();
        for (port, rule) in self.prefs.app_listeners() {
            let name = format!("{}{port}", super::AppRule::LISTENER_PREFIX);
            listeners.push(json!({
                "name": name, "type": "mixed", "listen": "127.0.0.1",
                "port": port, "udp": false
            }));
            routes.push(json!(app_line(
                &format!("IN-NAME,{name}"),
                &rule.target,
                effective(&rule.target, &unavailable),
            )));
        }
        if !listeners.is_empty() {
            profile["listeners"] = Value::Array(listeners);
            if let Some(rules) = profile["rules"].as_array_mut() {
                rules.splice(0..0, routes);
            }
        }
        if let Some(password) = &self.lan_password {
            profile["allow-lan"] = json!(true);
            profile["bind-address"] = json!("*");
            profile["authentication"] = json!([format!("{USERNAME}:{password}")]);
            profile["skip-auth-prefixes"] = json!(["127.0.0.1/32", "::1/128"]);
            profile["lan-allowed-ips"] = json!([
                "127.0.0.1/32",
                "::1/128",
                PRIVATE[0],
                PRIVATE[1],
                PRIVATE[2]
            ]);
            // A remote client has no macOS process to match. Use the selected
            // exit in rule mode, independent of the unassigned-app fallback.
            if let Some(rules) = profile["rules"].as_array_mut() {
                rules.splice(
                    0..0,
                    PRIVATE.map(|net| json!(format!("SRC-IP-CIDR,{net},{SELECTOR}"))),
                );
            }
        }
        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::{
        concord::Core,
        profile::{Endpoint, Feed},
    };
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpStream},
        time::Duration,
    };

    fn library() -> Library {
        let mut lib = Library::default();
        lib.feeds.push(Feed {
            plan: None,
            meta: Default::default(),
            id: "test".into(),
            label: "test".into(),
            url: None,
            nodes: vec![Endpoint {
                id: "n".into(),
                name: "demo".into(),
                spec: json!({"type":"http","server":"127.0.0.1","port":9999}),
            }],
        });
        lib.reconcile().unwrap();
        lib
    }

    #[test]
    fn sharing_is_explicit_and_never_reused_for_diagnostics() -> Result<()> {
        let mut lib = library();
        let mut app =
            crate::proxy::AppRule::new("/Applications/App.app", crate::proxy::Target::Selected);
        app.port = Some(17891);
        lib.route(app)?;
        assert_eq!(lib.live_profile()?["allow-lan"], false);
        lib.set_lan(true)?;
        let profile = lib.live_profile()?;
        assert_eq!(profile["listeners"][0]["listen"], "127.0.0.1");
        assert_eq!(profile["listeners"][0]["port"], 17891);
        assert!(lib.profile(0)?.get("listeners").is_none());
        assert_eq!(profile["allow-lan"], true);
        assert!(profile["authentication"][0].as_str().unwrap().len() > 24);
        assert_eq!(lib.profile(0)?["allow-lan"], false);
        assert!(lib.profile(0)?.get("authentication").is_none());
        lib.set_lan(true)?;
        assert_ne!(
            lib.live_profile()?["authentication"],
            profile["authentication"]
        );
        lib.set_lan(false)?;
        assert!(lib.live_profile()?.get("authentication").is_none());
        Ok(())
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn real_core_enforces_password_on_non_exempt_clients() -> Result<()> {
        let mut lib = library();
        lib.set_lan(true)?;
        lib.prefs.port = crate::proxy::loopback::mixed_port()?;
        let mut config = lib.live_profile()?;
        // Confine this test to loopback and treat the local connection as a
        // non-exempt client. No LAN interface is exposed by the test.
        config["bind-address"] = json!("127.0.0.1");
        config["skip-auth-prefixes"] = json!([]);
        let mut core = Core::launch()?;
        core.apply(config, lib.selection()?)?;
        core.listen()?;
        let check = |secret: &str| -> Result<[u8; 2]> {
            let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, lib.prefs.port))?;
            socket.set_read_timeout(Some(Duration::from_secs(3)))?;
            socket.write_all(&[5, 2, 0, 2])?;
            let mut reply = [0; 2];
            socket.read_exact(&mut reply)?;
            assert_eq!(reply, [5, 2]);
            let request = [
                &[1, USERNAME.len() as u8][..],
                USERNAME.as_bytes(),
                &[secret.len() as u8],
                secret.as_bytes(),
            ]
            .concat();
            socket.write_all(&request)?;
            socket.read_exact(&mut reply)?;
            Ok(reply)
        };
        let previous = lib.lan_password.clone().unwrap();
        assert_eq!(check(&previous)?, [1, 0]);
        let mut replacement = lib.clone();
        replacement.set_lan(true)?;
        let mut config = replacement.live_profile()?;
        config["bind-address"] = json!("127.0.0.1");
        config["skip-auth-prefixes"] = json!([]);
        core.apply(config, replacement.selection()?)?;
        assert_ne!(check(&previous)?, [1, 0]);
        assert_eq!(check(replacement.lan_password.as_deref().unwrap())?, [1, 0]);
        core.apply(lib.profile(lib.prefs.port)?, lib.selection()?)?;
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, lib.prefs.port))?;
        socket.set_read_timeout(Some(Duration::from_secs(3)))?;
        socket.write_all(&[5, 1, 0])?;
        let mut reply = [0; 2];
        socket.read_exact(&mut reply)?;
        assert_eq!(
            reply,
            [5, 0],
            "closing sharing should restore ordinary local clients"
        );
        Ok(())
    }
}
