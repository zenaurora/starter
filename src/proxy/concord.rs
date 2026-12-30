//! Concord desktop protocol v1. One worker owns the socket and the child, so
//! replies never race with a second reader. No controller is exposed over HTTP.
use anyhow::{Context, Result, ensure};
use ring::{hmac, rand::SecureRandom};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, Shutdown, TcpStream},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::{NamedTempFile, TempDir};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_FRAME: usize = 32 * 1024 * 1024;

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
            .join(format!("concord-{}", std::env::consts::ARCH));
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
    ensure!(bytes.len() <= MAX_FRAME, "Concord 请求过大");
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

/// Cancellation owns a duplicate handle only for a diagnostic core. Shutting
/// down that private socket interrupts in-flight RPC and network I/O even if
/// the selected node never replies. The primary session is never attached.
#[derive(Default)]
pub(super) struct Cancellation {
    cancelled: std::sync::atomic::AtomicBool,
    socket: std::sync::Mutex<Option<UnixStream>>,
}

impl Cancellation {
    pub(super) fn stopped(&self) -> bool {
        self.cancelled.load(std::sync::atomic::Ordering::Acquire)
    }

    pub(super) fn cancel(&self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
        if let Ok(mut socket) = self.socket.lock()
            && let Some(stream) = socket.take()
        {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    pub(super) fn launch(&self) -> Result<Core> {
        ensure!(!self.stopped(), "已取消测速");
        let core = Core::launch()?;
        let mut socket = self
            .socket
            .lock()
            .map_err(|_| anyhow::anyhow!("测速通道异常"))?;
        ensure!(!self.stopped(), "已取消测速");
        *socket = Some(core.socket.try_clone()?);
        Ok(core)
    }
}

pub(super) struct Core {
    socket: UnixStream,
    process: Process,
    home: TempDir,
    next_id: u64,
    events: super::journal::Events,
}

impl Drop for Core {
    fn drop(&mut self) {
        // Fields are dropped in declaration order. The tempdir outlives the child.
        let _ = self.socket.shutdown(Shutdown::Both);
    }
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
        let token = zeroize::Zeroizing::new(hex::encode(random::<16>()?));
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
            socket,
            process,
            home,
            next_id: 0,
            events: Default::default(),
        };
        let hello = core.call(
            "core.hello",
            json!({
                "protocol": {"min":1, "max":1},
                "client":{"name":"Starter", "version":env!("CARGO_PKG_VERSION")}
            }),
        )?;
        ensure!(hello["protocol"] == 1, "Concord 控制协议不兼容");
        core.call("core.init", json!({"home": core.home.path()}))?;
        Ok(core)
    }

    pub(super) fn is_alive(&mut self) -> bool {
        matches!(self.process.0.try_wait(), Ok(None))
    }

    #[cfg(test)]
    pub(super) fn simulate_crash(&mut self) -> Result<()> {
        self.process.0.kill()?;
        self.process.0.wait()?;
        Ok(())
    }

    fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        self.next_id += 1;
        let request = json!({"jsonrpc":"2.0", "id":self.next_id, "method":method, "params":params});
        send_frame(&mut self.socket, &serde_json::to_vec(&request)?)?;
        Ok(self.next_id)
    }

    fn receive(&mut self) -> Result<(u64, Value)> {
        // Stream notifications may interleave with any command response.
        // Keep a single reader (including while applying or shutting down).
        let mut reply = loop {
            let bytes = frame(&mut self.socket, MAX_FRAME)?;
            let mut msg: Value = serde_json::from_slice(&bytes).context("Concord 回复格式错误")?;
            ensure!(msg["jsonrpc"] == "2.0", "无效的 Concord 协议");
            if msg["method"] != "$/event" {
                break msg;
            }
            if let Some(sub) = self.events.accept(&mut msg["params"]) {
                let credit =
                    json!({"jsonrpc":"2.0","method":"$/credit","params":{"sub":sub,"n":1}});
                send_frame(&mut self.socket, &serde_json::to_vec(&credit)?)?;
            }
        };
        let id = reply["id"].as_u64().context("无效的 Concord 回复编号")?;
        // A core error may contain a full profile, server URL or credentials.
        // Only propagate the numeric code to UI and logs.
        if let Some(error) = reply.get("error") {
            anyhow::bail!(
                "Concord 返回错误（{}）",
                error["code"].as_i64().unwrap_or_default()
            );
        }
        Ok((
            id,
            reply
                .get_mut("result")
                .context("Concord 未返回结果")?
                .take(),
        ))
    }

    pub(super) fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.send(method, params)?;
        let (received, result) = self
            .receive()
            .with_context(|| format!("Concord {method} 请求失败"))?;
        ensure!(received == id, "Concord 响应顺序异常");
        Ok(result)
    }

    fn input(&self, bytes: &[u8]) -> Result<NamedTempFile> {
        let mut file = NamedTempFile::new_in(self.home.path())?;
        file.write_all(bytes)?;
        Ok(file)
    }

    /// Only disposable probe cores use the longer deadline. A service
    /// check can retry within its own budget. The live control path keeps
    /// its short timeout and cancellation still closes this private socket.
    pub(super) fn probe_timeout(&self) -> Result<()> {
        self.socket
            .set_read_timeout(Some(Duration::from_secs(45)))?;
        Ok(())
    }

    pub(super) fn dump_mrs(&mut self, bytes: &[u8]) -> Result<String> {
        let input = self.input(bytes)?;
        let result = self.call("ruleSet.dump", json!({"profile":{"path":input.path()}}))?;
        Ok(result["text"]
            .as_str()
            .context("规则集无法解码")?
            .to_owned())
    }

    pub(super) fn decode(&mut self, bytes: &[u8]) -> Result<Vec<Value>> {
        let file = self.input(bytes)?;
        let mut reply = self
            .call(
                "convert.subscription",
                json!({"profile":{"path":file.path()}}),
            )
            .map_err(|_| {
                anyhow::anyhow!("无法识别订阅，请使用 Clash YAML、节点链接或 Base64 订阅")
            })?;
        Ok(serde_json::from_value(reply["proxies"].take())?)
    }

    pub(super) fn apply(&mut self, profile: Value, selection: Value) -> Result<()> {
        super::geography::stage(self.home.path(), &profile)?;
        let file = self.input(&serde_json::to_vec(&profile)?)?;
        let result = self.call(
            "config.apply",
            json!({
                "source":{"whole":{"path":file.path(),"selection":selection}}
            }),
        );
        // Concord v0.1.1 keeps a replay body containing the original passwords.
        // Starter always re-applies its own encrypted library. Unlink this copy
        // immediately, including when Concord returned compatibility warnings.
        let replay = self.home.path().join("accepted");
        if replay.try_exists()? {
            std::fs::remove_dir_all(replay).context("无法清除内核的临时配置")?;
        }
        check_apply_report(&result?)
    }

    pub(super) fn listen(&mut self, port: u16) -> Result<()> {
        self.call("usage.take", json!({}))?;
        self.call("engine.start", json!({}))?;
        self.confirm_listener(port)?;
        let address = (Ipv4Addr::LOCALHOST, port).into();
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_ok() {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "本机端口 {port} 启动失败");
            thread::sleep(Duration::from_millis(30));
        }
    }

    /// engine.start can return with a service fault. A successful TCP
    /// connection alone would not tell us *which* process owns that port.
    pub(super) fn confirm_listener(&mut self, port: u16) -> Result<()> {
        // A port can still be busy between releasing our reservation and
        // the child's bind. Concord reconciles missing listeners when start
        // is repeated. Never retry permission, configuration or IPC errors.
        let mut backoff = [10, 20, 40, 80].into_iter();
        loop {
            let status = self.snapshot("engine.state")?;
            ensure!(status["state"] == "running", "Concord 未进入运行状态");
            let faults = match status.get("faults") {
                None => return Ok(()),
                Some(Value::Array(values)) if values.is_empty() => return Ok(()),
                Some(Value::Array(values)) => values,
                _ => anyhow::bail!("Concord 监听状态无效"),
            };
            // Named listeners are per-app ports. Report only the number we
            // generated, never a raw engine error or an unrelated main port.
            if let Some(app_port) = faults
                .iter()
                .find_map(|fault| super::AppRule::listener_port(fault["name"].as_str()?))
            {
                anyhow::bail!("专用端口 {app_port} 无法监听，请检查是否已被占用");
            }
            ensure!(
                faults.iter().all(|fault| fault["service"]=="mixed" && fault["reason"]=="address_in_use"),
                "Concord 无法监听端口 {port}，请检查网络权限和端口设置"
            );
            let Some(delay) = backoff.next() else {
                anyhow::bail!("Concord 监听端口 {port} 已被占用，请在代理设置中更换");
            };
            thread::sleep(Duration::from_millis(delay));
            self.call("engine.start", json!({}))?;
        }
    }

    /// A zero-credit watch gives an exact snapshot without asynchronous
    /// deltas on the command channel. Cancel immediately after the snapshot.
    fn snapshot(&mut self, method: &str) -> Result<Value> {
        let mut result = self.call(method, json!({"credit":0}))?;
        let cancel = json!({"jsonrpc":"2.0","method":"$/cancel","params":{"id":self.next_id}});
        send_frame(&mut self.socket, &serde_json::to_vec(&cancel)?)?;
        Ok(result["snapshot"].take())
    }

    pub(super) fn observe(&mut self) -> Result<()> {
        use super::journal::Stream;
        self.events.watching = true;
        for (kind, method, mut args) in [
            (
                Stream::Connections,
                "connection.watch",
                json!({"counters":false}),
            ),
            (Stream::Dns, "dns.watch", json!({})),
            (
                Stream::Warnings,
                "log.watch",
                json!({"level":"warning","ignoreLogLevel":true}),
            ),
        ] {
            if self.events.streams.iter().any(|(_, k)| *k == kind) {
                continue;
            }
            args["credit"] = json!(3);
            args["maxBatchMs"] = json!(80);
            args["maxBatchBytes"] = json!(65536);
            let sub = self.call(method, args)?["sub"]
                .as_u64()
                .context("内核未返回诊断订阅编号")?;
            self.events.streams.push((sub, kind));
        }
        Ok(())
    }

    pub(super) fn journal(&mut self) -> Result<std::sync::Arc<super::Journal>> {
        if self.events.watching && self.events.streams.len() < 3 {
            self.observe()?;
        }
        Ok(self.events.journal.clone())
    }

    pub(super) fn clear_events(&mut self) {
        self.events.journal = Default::default();
    }

    pub(super) fn connections(&mut self) -> Result<Vec<super::Connection>> {
        Ok(serde_json::from_value(
            self.snapshot("connection.watch")?["connections"].take(),
        )?)
    }

    /// Send a small batch concurrently. A slow endpoint must not serialize
    /// every other measurement, and replies may arrive out of request order.
    pub(super) fn delays(
        &mut self,
        nodes: &[String],
        probe: &super::Probe,
    ) -> Result<Vec<(String, i64)>> {
        let mut pending = std::collections::HashMap::new();
        for name in nodes {
            let id = self.send(
                "delay.test",
                json!({"proxy":name,"url":probe.url,"timeout":probe.millis()}),
            )?;
            pending.insert(id, name.clone());
        }
        let mut out = Vec::new();
        while !pending.is_empty() {
            let (id, reply) = self.receive()?;
            let name = pending.remove(&id).context("意外的测速响应")?;
            out.push((name, reply["value"].as_i64().unwrap_or(-2)));
        }
        Ok(out)
    }
}

/// Concord puts both informational compatibility notes and actual failures
/// in the same array. In particular, shared VMess/VLESS subscription templates
/// can supply VMess-only options on a valid VLESS node. Keep rejecting dropped
/// nodes, groups, listeners and unknown severities. Reports can contain secrets,
/// so never echo an upstream message or path.
fn check_apply_report(result: &Value) -> Result<()> {
    let notices = result["warnings"]
        .as_array()
        .context("Concord 未返回配置检查结果")?;
    ensure!(
        notices.iter().all(|notice| notice["level"] == "info"),
        "Concord 未能完整加载节点或规则，请检查配置"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warnings_and_unknown_severities_still_prevent_activation() {
        let info = json!({"level":"info","code":"proxy_option"});
        assert!(check_apply_report(&json!({"warnings":[info]})).is_ok());
        for notice in [
            json!({"level":"warning","code":"proxy_quarantined","message":"secret"}),
            json!({"level":"warning","code":"group_members_dropped"}),
            json!({"level":"unexpected"}),
            json!({}),
        ] {
            let error = check_apply_report(&json!({"warnings":[info,notice]})).unwrap_err();
            assert!(!error.to_string().contains("secret"));
        }
        assert!(check_apply_report(&json!({})).is_err());
    }

    #[test]
    fn rejects_oversized_frame_before_allocating_payload() {
        assert!(frame(&mut u32::MAX.to_le_bytes().as_slice(), MAX_FRAME).is_err());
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
        let error = core.listen(port).unwrap_err();
        assert!(error.to_string().contains("已被占用"), "{error:#}");
        // Once the unrelated process exits, the same core must reconcile
        // and start the missing mixed listener without reloading the profile.
        drop(other);
        core.confirm_listener(port)?;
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
    fn local_mrs_delin_and_yaml_sets_roundtrip_through_the_real_core() -> Result<()> {
        use crate::proxy::{Behavior, SetSource, profile::Library};
        let mut core = Core::launch()?;
        let dir = core.home.path().join("providers/rules");
        std::fs::create_dir_all(&dir)?;
        let yaml = dir.join("fixture.yaml");
        std::fs::write(&yaml, "payload:\n  - example.test\n  - +.docs.test\n")?;
        core.call("ruleSet.compile", json!({"name":"fixture.yaml"}))?;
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
}
