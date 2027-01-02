//! Owns the helper and its private home. The transport outlives all RPCs
//! and shuts down before the process, which is reaped before home is removed.
mod transport;
use anyhow::{Context, Result, ensure};
use base64::prelude::{BASE64_STANDARD, Engine as _};
use ring::{hmac, rand::SecureRandom};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use transport::Transport;
pub(super) use transport::{Cancellation, Client, Wake};
use zeroize::Zeroizing;

const REQUIRED: &[&str] = &[
    APPLY,
    SUBSCRIPTION,
    DUMP_MRS,
    "engine.startChecked",
    "connection.snapshot",
    "probe.timing",
    "probe.tcp",
    "probe.udp",
    "probe.bandwidth",
    "rule.inspect",
    "config.protocolCatalog",
    "geo.sites",
];

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct InspectedRule {
    pub valid: bool,
    pub kind: String,
    pub payload: String,
    pub target: String,
    pub canonical_condition: String,
    #[serde(default)]
    pub params: Vec<String>,
    #[serde(default)]
    pub no_resolve: bool,
    #[serde(default)]
    pub subscription_safe: bool,
    #[serde(default)]
    pub geosite_codes: Vec<String>,
    #[serde(default)]
    pub geoip_codes: Vec<String>,
    #[serde(default)]
    pub rule_sets: Vec<String>,
}
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_REQUEST: usize = 64 * 1024 * 1024; // Concord v1 MAX_MESSAGE
const MAX_REPLY: usize = 32 * 1024 * 1024;
const APPLY: &str = "config.applyMemory";
const SUBSCRIPTION: &str = "convert.subscriptionMemory";
const DUMP_MRS: &str = "ruleSet.dumpMemory";

pub(super) fn executable() -> Result<PathBuf> {
    // Never execute a program found in PATH or supplied by a subscription.
    let exe = std::env::current_exe()?;
    if let Some(contents) = exe.parent().and_then(Path::parent)
        && contents.ends_with("Contents")
    {
        let bundled = contents.join("Helpers/concord");
        ensure!(bundled.is_file(), "应用内缺少 Concord，请重新安装 Starter");
        return Ok(bundled);
    }
    #[cfg(debug_assertions)]
    {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/concord/v0.1.1.3")
            .join(format!("starter-concord-{}", std::env::consts::ARCH));
        if path.is_file() {
            return Ok(path);
        }
    }
    anyhow::bail!("找不到 Concord。开发环境请先运行 scripts/prepare-concord.sh")
}

/// Secrets are sent through a one-use pipe, never arguments or environment.
pub(super) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    ring::rand::SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("无法生成安全随机数"))?;
    Ok(bytes)
}

fn send_frame(io: &mut impl Write, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= MAX_REQUEST, "Concord 请求过大");
    io.write_all(&(bytes.len() as u32).to_le_bytes())?;
    io.write_all(bytes)?;
    Ok(())
}

fn frame(io: &mut impl Read, max: usize) -> Result<Vec<u8>> {
    let mut header = [0; 4];
    io.read_exact(&mut header)?;
    let length = u32::from_le_bytes(header) as usize;
    ensure!(length <= max, "Concord 响应过大");
    let mut bytes = vec![0; length];
    io.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The child initiates Concord's two-way HMAC challenge. Role bytes and
/// nonce order are part of the upstream wire format (crates/ipc/src/auth.rs).
fn authenticate(socket: &mut UnixStream, token: &str) -> Result<()> {
    let child = frame(socket, 16)?;
    ensure!(child.len() == 16, "Concord 握手错误");
    let host = random::<16>()?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, token.as_bytes());
    let message = |role| [b"concord-ipc/1".as_slice(), &[role], &child, &host].concat();
    let proof = hmac::sign(&key, &message(2));
    send_frame(socket, &[host.as_slice(), proof.as_ref()].concat())?;
    hmac::verify(&key, &message(1), &frame(socket, 32)?)
        .map_err(|_| anyhow::anyhow!("Concord 身份校验失败"))
}

/// Refuse a stock or partially updated helper before passing it any user data.
fn check_protocol(hello: &Value) -> Result<()> {
    ensure!(hello["protocol"] == 1, "Concord 控制协议不兼容");
    ensure!(
        hello["methods"].as_array().is_some_and(|methods| {
            REQUIRED
                .iter()
                .all(|name| methods.iter().any(|v| v == *name))
        }),
        "Concord 缺少 Starter 所需接口，请重新打包或安装 Starter"
    );
    Ok(())
}

/// Even a failed handshake must reap the child. Closing the control socket
/// requests a clean shutdown. A stuck child gets a bounded grace period.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while matches!(self.0.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) struct Core {
    io: Transport,
    process: Process,
    home: TempDir,
}

impl Core {
    pub(super) fn launch() -> Result<Self> {
        let executable = executable()?;
        // macOS limits sockaddr_un.sun_path to 104 bytes. Use a private short
        // path even under a long user name or a deeply nested application path.
        let home = tempfile::Builder::new()
            .prefix("starter-core-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let path = home.path().join("control");
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let token = Zeroizing::new(hex::encode(random::<16>()?));
        let mut process = Process(
            Command::new(executable)
                .arg(&path)
                .current_dir(home.path())
                .env_remove("CONCORD_DEBUG")
                .env("TOKIO_WORKER_THREADS", "2")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .context("Concord 启动失败")?,
        );
        writeln!(
            process.0.stdin.take().context("无法连接 Concord")?,
            "{}",
            token.as_str()
        )?;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut socket = loop {
            match listener.accept() {
                Ok((io, _)) => break io,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    ensure!(process.0.try_wait()?.is_none(), "Concord 启动后意外退出");
                    ensure!(Instant::now() < deadline, "等待 Concord 启动超时");
                    thread::sleep(Duration::from_millis(15));
                }
                Err(e) => return Err(e.into()),
            }
        };
        drop(listener);
        std::fs::remove_file(path)?;
        // Darwin inherits O_NONBLOCK from the listening socket.
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(TIMEOUT))?;
        socket.set_write_timeout(Some(TIMEOUT))?;
        authenticate(&mut socket, &token)?;
        let mut core = Self {
            io: Transport::new(socket)?,
            process,
            home,
        };
        let hello = core.call(
            "core.hello",
            json!({
                "protocol": {"min":1, "max":1},
                "client":{"name":"Starter", "version":env!("CARGO_PKG_VERSION")}
            }),
        )?;
        check_protocol(&hello)?;
        core.call("core.init", json!({"home": core.home.path()}))?;
        if !super::node::has_kernel_catalog()
            && let Ok(catalog) = core.protocol_catalog()
        {
            super::node::install_kernel_catalog(catalog);
        }
        Ok(core)
    }

    pub(super) fn is_alive(&mut self) -> bool {
        self.io.alive() && matches!(self.process.0.try_wait(), Ok(None))
    }

    #[cfg(test)]
    pub(super) fn simulate_crash(&mut self) -> Result<()> {
        self.process.0.kill()?;
        self.process.0.wait()?;
        Ok(())
    }

    pub(super) fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.client().call(method, params)
    }

    fn call_bytes(&mut self, method: &str, bytes: &[u8]) -> Result<Value> {
        let mut params = json!({});
        params["data"] = Value::String(BASE64_STANDARD.encode(bytes));
        self.call(method, params)
    }

    pub(super) fn dump_mrs(&mut self, bytes: &[u8]) -> Result<String> {
        let result = self.call_bytes(DUMP_MRS, bytes)?;
        Ok(result["text"]
            .as_str()
            .context("规则集无法解码")?
            .to_owned())
    }

    pub(super) fn decode(&mut self, bytes: &[u8]) -> Result<Vec<Value>> {
        let mut reply = self.call_bytes(SUBSCRIPTION, bytes).map_err(|_| {
            anyhow::anyhow!("无法识别订阅，请使用 Clash YAML、节点链接或 Base64 订阅")
        })?;
        Ok(serde_json::from_value(reply["proxies"].take())?)
    }

    pub(super) fn apply(&mut self, profile: Value, selection: Value) -> Result<()> {
        super::geography::stage(self.home.path(), &profile)?;
        // Move the profile, including any large inline rule sets, into the request.
        let mut params = json!({});
        params["profile"] = profile;
        params["selection"] = selection;
        self.call(APPLY, params)?;
        Ok(())
    }

    pub(super) fn listen(&mut self) -> Result<()> {
        self.call("usage.take", json!({}))?;
        self.call("engine.startChecked", json!({}))?;
        Ok(())
    }

    pub(super) fn observe(&self, wake: Option<Wake>) -> Result<()> {
        self.io.observe(wake)
    }

    pub(super) fn observations(
        &self,
        live: bool,
    ) -> (
        std::sync::Arc<super::Journal>,
        Option<Vec<super::Connection>>,
    ) {
        self.io.session.events.lock().unwrap().take(live)
    }

    pub(super) fn clear_events(&self) {
        self.io.session.events.lock().unwrap().journal = Default::default();
    }

    pub(super) fn connections(&mut self) -> Result<Vec<super::Connection>> {
        Ok(serde_json::from_value(
            self.call("connection.snapshot", json!({}))?["connections"].take(),
        )?)
    }

    pub(super) fn inspect_rules(
        &mut self,
        lines: &[String],
        classical: bool,
    ) -> Result<Vec<InspectedRule>> {
        let mut out = Vec::with_capacity(lines.len());
        for chunk in lines.chunks(4096) {
            let mut reply = self.call(
                "rule.inspect",
                json!({"lines": chunk, "classical": classical}),
            )?;
            let batch: Vec<InspectedRule> = serde_json::from_value(reply["items"].take())?;
            ensure!(batch.len() == chunk.len(), "Concord 规则检查响应数量不匹配");
            out.extend(batch);
        }
        Ok(out)
    }

    pub(super) fn protocol_catalog(&mut self) -> Result<Vec<super::node::KernelProtocolSpec>> {
        let mut reply = self.call("config.protocolCatalog", json!({}))?;
        Ok(serde_json::from_value(reply["protocols"].take())?)
    }

    #[allow(dead_code)]
    pub(super) fn geo_sites(&mut self, path: Option<&Path>) -> Result<Vec<String>> {
        let params = match path {
            Some(path) => json!({"path": path.to_string_lossy()}),
            None => json!({}),
        };
        let mut reply = self.call("geo.sites", params)?;
        Ok(serde_json::from_value(reply["codes"].take())?)
    }

    pub(super) fn client(&self) -> Client {
        self.io.client()
    }
}

impl Client {
    /// A single multi-service RPC holds all answers until the slowest service
    /// finishes. Keep up to four independent checks in flight on the same core.
    pub(super) fn services(
        &self,
        test: &super::ServiceTest,
        timeout: u64,
        mut publish: impl FnMut(&'static str, super::ServiceResult) -> Result<()>,
    ) -> Result<()> {
        let mut batch = self.batch();
        let mut pending = std::collections::HashMap::new();
        let mut remaining = test.services.iter().copied();
        loop {
            while pending.len() < 4 {
                let Some(name) = remaining.next() else { break };
                // A multi-request service can outlive its first HTTP reply.
                // Start its own clock when dispatched, not while still queued.
                let started = Instant::now();
                let id = batch.send(
                    "probe.services",
                    json!({"proxy":test.node,"names":[name],"timeout":timeout}),
                )?;
                pending.insert(id, (name, started));
            }
            if pending.is_empty() {
                return Ok(());
            }
            let (id, reply) = batch.receive()?;
            let (name, started) = pending.remove(&id).context("意外的服务检测响应")?;
            let mut result = super::ServiceResult::from_response(name, &reply);
            result.total_ms = Some(started.elapsed().as_millis() as i64);
            publish(name, result)?;
        }
    }

    /// Send a small batch concurrently. A slow endpoint must not serialize
    /// every other measurement, and replies may arrive out of request order.
    pub(super) fn delays(
        &self,
        nodes: &[String],
        probe: &super::Probe,
    ) -> Result<Vec<(String, i64)>> {
        let mut batch = self.batch();
        let mut pending = std::collections::HashMap::new();
        for name in nodes {
            let id = batch.send("probe.timing", super::timing::request(name, probe))?;
            pending.insert(id, name.clone());
        }
        let mut out = Vec::new();
        while !pending.is_empty() {
            let (id, reply) = batch.receive()?;
            let name = pending.remove(&id).context("意外的测速响应")?;
            out.push((name, super::timing::delay(reply)?));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, TcpStream};
    #[test]
    fn refuses_incomplete_or_stock_helpers() {
        let hello = json!({"protocol":1,"methods":REQUIRED});
        assert!(check_protocol(&hello).is_ok());
        for i in 0..REQUIRED.len() {
            let mut partial = hello.clone();
            partial["methods"].as_array_mut().unwrap().remove(i);
            assert!(check_protocol(&partial).is_err());
        }
        assert!(check_protocol(&json!({"protocol":1})).is_err());
    }

    #[test]
    fn rejects_oversized_frame_before_allocating_payload() {
        assert!(frame(&mut u32::MAX.to_le_bytes().as_slice(), MAX_REPLY).is_err());
        assert!(frame(&mut [5, 0, 0, 0, 1, 2].as_slice(), 5).is_err());
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn an_unrelated_tcp_server_is_never_mistaken_for_concord() -> Result<()> {
        let mut core = Core::launch()?;
        let other = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = other.local_addr()?.port();
        let profile = json!({
            "mixed-port":port,"bind-address":"127.0.0.1","allow-lan":false,
            "rules":["MATCH,DIRECT"]
        });
        core.apply(profile, json!({}))?;
        let error = core.listen().unwrap_err();
        assert!(error.to_string().contains("已被占用"), "{error:#}");
        // Once the unrelated process exits, the same core must reconcile
        // and start the missing mixed listener without reloading the profile.
        drop(other);
        core.listen()?;
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        Ok(())
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn meta_vless_informational_options_do_not_disable_the_entire_profile() -> Result<()> {
        let mut core = Core::launch()?;
        let profile = json!({
            "mixed-port":0,
            "proxies":[{
                "name":"test", "type":"vless", "server":"127.0.0.1","port":443,
                "uuid":"00000000-0000-4000-8000-000000000001",
                "alterId":0,"cipher":"auto","tls":true
            }],
            "rules":["MATCH,test"]
        });
        core.apply(profile, json!({}))?;
        let report = core.call("core.lastWarnings", json!({}))?;
        let notices = report["warnings"].as_array().context("missing warnings")?;
        assert!(
            notices
                .iter()
                .any(|n| n["level"] == "info" && n["code"] == "proxy_option")
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn real_protocol() -> Result<()> {
        let mut core = Core::launch()?;
        assert!(core.is_alive());
        let proxies = core.decode(b"trojan://test@127.0.0.1:9999#local")?;
        assert_eq!(proxies[0]["name"], "local");
        core.apply(json!({"proxies":proxies, "proxy-groups":[{"name":"Starter","type":"select","proxies":["local"]}],
            "mixed-port":0,"mode":"rule","find-process-mode":"strict","rules":["MATCH,Starter"]}),json!({"GLOBAL":"Starter"}))?;
        let groups = core.call("proxy.groups", json!({}))?;
        assert!(
            groups["groups"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["name"] == "Starter")
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn credentials_never_need_a_file_even_on_fallback_or_crash() -> Result<()> {
        // A writable home catches durable copies. A read-only home also catches
        // a temporary input or replay file that gets unlinked before we look.
        for mode in [0o700, 0o500] {
            let mut core = Core::launch()?;
            let home = core.home.path().to_owned();
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(mode))?;
            let empty = || -> Result<()> {
                ensure!(std::fs::read_dir(&home)?.next().is_none(), "内核写入了文件");
                Ok(())
            };
            let proxies = core.decode(b"trojan://fixture-secret@127.0.0.1:9999#local")?;
            assert_eq!(proxies[0]["password"], "fixture-secret");
            empty()?;
            let mut profile = json!({
                "mixed-port":0, "authentication":["lan:fixture-lan"],
                "proxies":proxies, "rules":["MATCH,Starter"],
                "proxy-groups":[{"name":"Starter","type":"select","proxies":["local","DIRECT"]}]
            });
            core.apply(profile.clone(), json!({"Starter":"local"}))?;
            empty()?;
            core.call("proxy.select", json!({"group":"Starter","proxy":"DIRECT"}))?;
            core.call(
                "config.patch",
                json!({
                    "mode":"global","authentication":["lan:fixture-rotated"]
                }),
            )?;
            assert_eq!(core.call("config.general", json!({}))?["mode"], "global");
            empty()?;
            profile["rules"] = json!(["NOT-A-RULE,x,DIRECT"]);
            let error = core.apply(profile, json!({})).unwrap_err();
            assert!(!format!("{error:#}").contains("fixture-"));
            let current = core.call("config.general", json!({}))?;
            assert_ne!(current["fellBack"], true);
            assert_eq!(current["mode"], "global");
            empty()?;
            core.simulate_crash()?;
            empty()?;
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn local_mrs_delin_and_yaml_sets_roundtrip_through_the_real_core() -> Result<()> {
        use crate::proxy::{Behavior, SetSource, profile::Library};
        let mut core = Core::launch()?;
        let dir = core.home.path().join("providers/rules");
        std::fs::create_dir_all(&dir)?;
        let yaml = dir.join("fixture.yaml");
        std::fs::write(&yaml, "payload:\n  - example.test\n  - +.docs.test\n")?;
        core.call("ruleSet.compile", json!({"name":"fixture.yaml"}))?;
        let mut reader = Core::launch()?;
        std::fs::set_permissions(reader.home.path(), std::fs::Permissions::from_mode(0o500))?;
        let text = reader.dump_mrs(&std::fs::read(dir.join("fixture.yaml.mrs"))?)?;
        assert!(text.contains("example.test"));
        assert!(std::fs::read_dir(reader.home.path())?.next().is_none());
        let dln = dir.join("fixture.dln");
        std::fs::write(
            &dln,
            delin::to_string(&json!({"payload":["example.test","+.docs.test"]}))?,
        )?;
        let mut lib = Library::default();
        for path in [yaml, dln, dir.join("fixture.yaml.mrs")] {
            lib.load_set("办公", Behavior::Domain, SetSource::File(path), &mut core)?;
            let entries = &lib.prefs.rule_sets[0].entries;
            assert!(entries.iter().any(|s| s == "example.test"), "{entries:?}");
            assert!(entries.iter().any(|s| s == "+.docs.test"), "{entries:?}");
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires scripts/prepare-concord.sh"]
    fn reuse_rpcs_cover_rules_protocols_and_geosite() -> Result<()> {
        let mut core = Core::launch()?;
        let catalog = core.protocol_catalog()?;
        assert!(
            catalog
                .iter()
                .any(|p| p.kind == "vless" && p.sni_key.as_deref() == Some("servername"))
        );
        assert!(catalog.iter().any(|p| p.kind == "wireguard"));
        assert!(!catalog.iter().any(|p| p.kind == "direct"));

        let inspected = core.inspect_rules(
            &[
                "DOMAIN-SUFFIX,example.com,DIRECT".into(),
                "DOMAIN-WILDCARD,*.openai.com,DIRECT".into(),
                "AND,((DOMAIN-SUFFIX,a.com),(DST-PORT,443)),DIRECT".into(),
                "SCRIPT,evil,DIRECT".into(),
                "NOT-A-RULE,foo,DIRECT".into(),
            ],
            false,
        )?;
        assert!(
            inspected[0].valid
                && inspected[0].kind == "DOMAIN-SUFFIX"
                && inspected[0].subscription_safe
        );
        assert!(
            inspected[1].valid
                && inspected[1].kind == "DOMAIN-WILDCARD"
                && inspected[1].subscription_safe
        );
        assert!(inspected[2].valid && inspected[2].kind == "AND" && inspected[2].subscription_safe);
        assert!(inspected[3].valid && !inspected[3].subscription_safe);
        assert!(!inspected[4].valid);

        let sites = super::super::geography::sites();
        assert!(
            sites.binary_search(&"openai".to_string()).is_ok(),
            "offline --list-geosite should find openai"
        );
        let rpc_sites = core.geo_sites(Some(&super::super::geography::geosite_path()?))?;
        assert_eq!(sites, rpc_sites.as_slice());
        Ok(())
    }
}
