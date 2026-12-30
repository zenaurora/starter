//! A single writer owns policy, storage and the running child. Downloads and
//! batched measurements return data to that writer, never mutate its state.
//! In particular, a slow subscription cannot delay "off" or crash recovery.

use super::{
    Benchmark, Check, Command, DelayTargets, Import, Report, Run, Snapshot,
    concord::{Cancellation, Core},
    diagnostics,
    profile::Library,
    runtime::{Change, Runtime},
    subscription,
    traffic::{Meter, Traffic},
    vault::Vault,
};
use anyhow::{Context, Result, ensure};
use async_channel::{Receiver, Sender};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

pub struct Controller {
    commands: mpsc::Sender<Message>,
    stopped: Receiver<()>,
    pub traffic: Receiver<Arc<Traffic>>,
}

impl Controller {
    pub fn send(&self, command: Command) -> Result<()> {
        self.commands
            .send(Message::Do(command))
            .map_err(|_| anyhow::anyhow!("代理工作线程已退出"))
    }

    pub fn shutdown(&self) -> Receiver<()> {
        let _ = self.commands.send(Message::Quit);
        self.stopped.clone()
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        let _ = self.commands.send(Message::Quit);
    }
}

/// Nothing is created on disk and no core is started for an unconfigured user.
pub fn start(root: PathBuf) -> Result<(Controller, Receiver<Snapshot>)> {
    let vault = Vault::new(&root);
    spawn(root, vault)
}

fn spawn(root: PathBuf, vault: Vault) -> Result<(Controller, Receiver<Snapshot>)> {
    let (commands, inbox) = mpsc::channel();
    // Snapshots are complete. Coalesce updates if the panel isn't drawing.
    let (events, receiver) = async_channel::bounded(1);
    let (samples, traffic) = async_channel::bounded(1);
    let (finished, stopped) = async_channel::bounded(1);
    let tx = commands.clone();
    thread::Builder::new()
        .name("starter-proxy".into())
        .spawn(move || {
            let mut worker = Worker {
                runtime: Runtime::new(root),
                vault,
                data: Library::default(),
                revision: 0,
                requests: tx,
                events,
                ready: false,
                loading: false,
                latency: HashMap::new(),
                duplicates: Default::default(),
                test: None,
                generation: 0,
                meter: Meter::new(samples),
                watching: false,
                benchmark: None,
                measuring: false,
                reports: Default::default(),
            };
            worker.run(inbox);
            drop(worker);
            let _ = finished.send_blocking(());
        })?;
    Ok((
        Controller {
            commands,
            stopped,
            traffic,
        },
        receiver,
    ))
}

struct Loaded {
    draft: Library,
    count: usize,
    skipped: usize,
}

enum Message {
    Do(Command),
    Loaded(Result<Box<Loaded>>),
    Prepared(Result<Box<Library>>, &'static str),
    Measured {
        generation: u64,
        results: Vec<(String, i64)>,
        done: usize,
        total: usize,
    },
    Finished(u64, Result<()>),
    Checked {
        generation: u64,
        id: String,
        kind: Check,
        result: Result<diagnostics::Outcome>,
        done: usize,
        total: usize,
    },
    Quit,
}

struct Worker {
    runtime: Runtime,
    vault: Vault,
    data: Library,
    revision: u64,
    requests: mpsc::Sender<Message>,
    events: Sender<Snapshot>,
    ready: bool,
    loading: bool,
    latency: HashMap<String, i64>,
    duplicates: std::collections::BTreeSet<String>,
    test: Option<Arc<Cancellation>>,
    generation: u64,
    meter: Meter,
    watching: bool,
    benchmark: Option<Benchmark>,
    measuring: bool,
    reports: std::collections::BTreeMap<String, Report>,
}

impl Worker {
    fn run(&mut self, inbox: mpsc::Receiver<Message>) {
        let started = self.initialize();
        self.emit(started, false);
        let mut next_sample = Instant::now() + Duration::from_secs(1);
        let mut schedule = super::source::Schedule::default();
        loop {
            let now = Instant::now();
            let active = self.runtime.status() != Run::Off;
            if active && now >= next_sample {
                if let Err(e) = self.runtime.check().and_then(|()| self.sample()) {
                    if self.runtime.status() == Run::Off {
                        self.meter.stopped();
                    }
                    self.emit(Err(e), false);
                }
                next_sample = Instant::now() + Duration::from_secs(1);
                continue;
            }
            // With no active session and no scheduled subscription, no timer
            // or polling is needed. An update can never preempt a running test.
            let mut wait = active.then(|| next_sample.saturating_duration_since(now));
            if self.ready
                && !self.loading
                && self.test.is_none()
                && let Some((delay, feed)) =
                    schedule.next(&self.data, now, chrono::Local::now().timestamp())
            {
                if delay.is_zero()
                    && let Some(url) = feed.url.clone()
                {
                    schedule.attempting(feed.id.clone(), now);
                    let result = self.load(vec![Import::Text(url)]);
                    self.emit(result, false);
                    continue;
                }
                wait = Some(wait.map_or(delay, |sample| sample.min(delay)));
            }
            let msg = match wait {
                Some(timeout) => match inbox.recv_timeout(timeout) {
                    Ok(msg) => Some(msg),
                    Err(mpsc::RecvTimeoutError::Disconnected) => None,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                },
                None => inbox.recv().ok(),
            };
            let result = match msg {
                None | Some(Message::Quit) => break,
                Some(Message::Do(command)) => {
                    let silent = matches!(command, Command::WatchConnections(_));
                    let result = self.dispatch(command);
                    if silent && result.is_ok() {
                        continue;
                    }
                    result
                }
                Some(Message::Prepared(result, note)) => {
                    self.loading = false;
                    result
                        .and_then(|draft| self.commit(*draft, Change::Profile))
                        .map(|_| Some(note.into()))
                }
                Some(Message::Loaded(result)) => {
                    self.loading = false;
                    result.and_then(|loaded| self.merge(*loaded))
                }
                Some(Message::Measured {
                    generation,
                    results,
                    done,
                    total,
                }) if self.generation == generation => {
                    self.latency.extend(results);
                    // The following Finished message publishes the last batch.
                    if done == total {
                        continue;
                    }
                    Ok(Some(format!("正在测延迟 · {done} / {total}")))
                }
                Some(Message::Finished(id, result)) if self.generation == id => {
                    self.test = None;
                    result.map(|_| Some("测速完成".into()))
                }
                Some(Message::Checked {
                    generation,
                    id,
                    kind,
                    result,
                    done,
                    total,
                }) if self.generation == generation => {
                    if let Ok(diagnostics::Outcome::Speed(rate)) = &result {
                        self.benchmark = Some(Benchmark {
                            node: id.clone(),
                            rate: *rate,
                        });
                    }
                    let failed = result.is_err();
                    self.reports.entry(id).or_default().record(&kind, result);
                    if done == total {
                        self.test = None;
                        self.measuring = false;
                    }
                    if total == 1 && failed {
                        Err(anyhow::anyhow!(
                            "{}失败，请检查节点或查看诊断结果",
                            kind.label()
                        ))
                    } else {
                        Ok(Some(format!("{} · {done} / {total}", kind.label())))
                    }
                }
                Some(_) => continue, // result from a cancelled test
            };
            self.emit(result, false);
        }
        self.cancel_test();
        let _ = self.stop();
    }

    fn initialize(&mut self) -> Result<Option<String>> {
        self.runtime.recover_system()?;
        self.data = self.vault.load()?;
        self.duplicates = self.data.duplicate_ids();
        self.meter.load(&mut self.vault);
        self.ready = true;
        if self.data.prefs.auto_start {
            self.runtime.switch(Run::System, &self.data)?;
            self.meter.start_session();
        }
        Ok(None)
    }

    fn emit(&self, result: Result<Option<String>>, busy: bool) {
        let mut snapshot = self.data.snapshot();
        snapshot.revision = self.revision;
        snapshot.duplicates.clone_from(&self.duplicates);
        snapshot.run = self.runtime.status();
        snapshot.recovery_pending = self.runtime.recovery_pending;
        snapshot.busy = busy || self.loading;
        snapshot.testing = self.test.is_some();
        snapshot.measuring = self.measuring;
        snapshot.reports.clone_from(&self.reports);
        snapshot.benchmark = self.benchmark.clone();
        for node in &mut snapshot.nodes {
            node.latency = self.latency.get(&node.id).copied();
        }
        match result {
            Ok(message) => snapshot.message = message,
            Err(error) => snapshot.error = Some(format!("{error:#}")),
        }
        if snapshot.recovery_pending && snapshot.error.is_none() {
            snapshot.error = Some("上次系统代理未能恢复，请重试恢复网络设置".into());
        }
        let _ = self.events.force_send(snapshot);
    }

    fn dispatch(&mut self, command: Command) -> Result<Option<String>> {
        if !self.ready
            && !matches!(
                command,
                Command::WatchConnections(_) | Command::Run(Run::Off)
            )
        {
            // A failed keychain read must never be mistaken for an empty
            // library and overwritten. A user action can retry the unlock.
            self.initialize()?;
        }
        if self.loading {
            ensure!(
                matches!(
                    command,
                    Command::WatchConnections(_)
                        | Command::CloseConnections(_)
                        | Command::Run(Run::Off)
                ),
                "正在处理订阅，请稍候"
            );
        }
        match command {
            Command::WatchConnections(live) => {
                self.watching = live;
                if live {
                    self.sample()?;
                } else {
                    self.meter.forget_connections();
                }
                Ok(None)
            }
            Command::Run(Run::Off) => {
                self.cancel_test();
                self.stop()?;
                Ok(Some("代理已关闭".into()))
            }
            Command::Run(target) => {
                self.emit(Ok(Some("正在连接…".into())), true);
                let new_session = self.runtime.status() == Run::Off;
                self.runtime.switch(target, &self.data)?;
                if new_session {
                    self.meter.start_session();
                }
                Ok(None)
            }
            Command::CloseConnections(ids) => {
                ensure!(!ids.is_empty(), "请选择要断开的连接");
                self.runtime
                    .core()
                    .context("代理已关闭")?
                    .call("connection.close", serde_json::json!({"ids":ids}))?;
                self.sample()?;
                Ok(Some("已关闭连接".into()))
            }
            Command::ClearDiagnostics => {
                if let Some(core) = self.runtime.core() {
                    core.clear_events();
                }
                self.meter.clear_events();
                self.cancel_test();
                self.reports.clear();
                self.benchmark = None;
                Ok(Some("本次诊断记录已清空".into()))
            }
            Command::ClearTraffic => {
                self.sample()?;
                self.meter.reset();
                self.meter.flush(&mut self.vault)?;
                Ok(Some("流量记录已清空".into()))
            }
            Command::Test(targets) => self.test(targets),
            Command::Speed(id) => self.diagnose(vec![id], Check::Bandwidth),
            Command::Diagnose(ids, kind) => self.diagnose(ids, kind),
            Command::CancelTest => {
                self.cancel_test();
                Ok(Some("已取消测速".into()))
            }
            Command::Import(input) => self.load(vec![input]),
            Command::Export(format, path) => {
                super::transfer::export(&self.data, format, &path)?;
                Ok(Some("已导出代理配置，请妥善保管文件".into()))
            }
            Command::Restore(path) => {
                ensure!(self.runtime.status() == Run::Off, "恢复备份前请关闭代理");
                let data = super::transfer::restore(&path)?;
                self.commit(data, Change::Profile)?;
                self.latency.clear();
                self.reports.clear();
                self.benchmark = None;
                Ok(Some("已恢复备份，局域网和自动启动保持关闭".into()))
            }
            Command::Update(id) => {
                let inputs = self
                    .data
                    .feeds
                    .iter()
                    .filter(|feed| id.as_ref().is_none_or(|id| &feed.id == id))
                    .filter_map(|feed| feed.url.clone().map(Import::Text))
                    .collect();
                self.load(inputs)
            }
            Command::Select(id) => self.edit(Change::Selector, |next| {
                ensure!(next.contains_exit(&id), "找不到该节点");
                ensure!(
                    !next.prefs.unavailable().contains(&id),
                    "该出口已停用，请先恢复"
                );
                next.prefs.selected = Some(id);
                Ok(())
            }),
            Command::Mode(mode) => self.edit(Change::Mode, |next| {
                next.prefs.mode = mode;
                Ok(())
            }),
            Command::AutoStart(value) => self.edit(Change::Preferences, |next| {
                ensure!(!value || next.prefs.selected.is_some(), "请先导入节点");
                next.prefs.auto_start = value;
                Ok(())
            }),
            Command::Probe(probe) => {
                probe.validate()?;
                let change = if self.data.prefs.groups.is_empty() {
                    Change::Preferences
                } else {
                    Change::Profile
                };
                self.edit(change, |next| {
                    next.prefs.probe = probe;
                    Ok(())
                })?;
                self.cancel_test();
                self.latency.clear();
                Ok(Some("延迟测试设置已更新".into()))
            }
            Command::MenuSpeed(value) => self.edit(Change::Preferences, |next| {
                next.prefs.menu_speed = value;
                Ok(())
            }),
            Command::Lan(enabled) => self.edit(Change::Profile, |next| next.set_lan(enabled)),
            Command::Port(port) => {
                ensure!(self.runtime.status() == Run::Off, "更换端口前请先关闭代理");
                ensure!(port >= 1024, "端口应在 1024 到 65535 之间");
                self.edit(Change::Preferences, |next| {
                    next.prefs.port = port;
                    Ok(())
                })
            }
            Command::ApplyExamples { revision, bindings } => {
                ensure!(self.revision == revision, "配置已变化，请重新预览应用分流");
                let count = bindings.len();
                self.edit(Change::Profile, |next| next.apply_examples(bindings))?;
                Ok(Some(format!("已为 {count} 个应用配置策略组")))
            }
            Command::Dns(settings) => {
                self.prepare("已保存内核 DNS 与 Hosts", move |draft, _| {
                    settings.validate()?;
                    draft.prefs.dns = settings;
                    Ok(())
                })
            }
            Command::Routing { revision, action } => {
                use super::RoutingAction::*;
                ensure!(revision == self.revision, "配置已变化，请重新打开分流方案");
                match action {
                    Apply(name) => self.prepare("分流方案已切换", move |next, _| {
                        next.activate_route(&name)
                    }),
                    Import(path) => {
                        self.edit(Change::Preferences, |next| next.import_routing(&path))?;
                        Ok(Some("已导入分流方案，预览后可手动切换".into()))
                    }
                    Save(name) => {
                        self.edit(Change::Preferences, |next| next.save_route(name, false))
                    }
                    Replace(name) => {
                        self.edit(Change::Preferences, |next| next.save_route(name, true))
                    }
                    Remove(name) => self.edit(Change::Preferences, |next| {
                        next.routes.retain(|p| p.name != name);
                        Ok(())
                    }),
                }
            }
            Command::Route(rule) => self.edit(Change::Profile, |next| next.route(rule)),
            Command::SaveRule(index, rule) => self.edit(Change::Profile, |next| {
                rule.validate()?;
                if let Some(index) = index {
                    *next
                        .prefs
                        .network_rules
                        .get_mut(index)
                        .context("规则已变更")? = rule;
                } else {
                    next.prefs.network_rules.push(rule);
                }
                Ok(())
            }),
            Command::MoveRule(a, b) => self.edit(Change::Profile, |next| {
                let rules = &mut next.prefs.network_rules;
                ensure!(a < rules.len() && b < rules.len(), "规则已变更");
                rules.swap(a, b);
                Ok(())
            }),
            Command::DeleteRule(i) => self.edit(Change::Profile, |next| {
                ensure!(i < next.prefs.network_rules.len(), "规则已变更");
                next.prefs.network_rules.remove(i);
                Ok(())
            }),
            Command::SaveSet(name, behavior, source) => self
                .prepare("规则集已保存", move |draft, core| {
                    draft.load_set(&name, behavior, source, core)
                }),
            Command::DeleteSet(name) => self.edit(Change::Profile, |next| {
                next.prefs.rule_sets.retain(|s| s.name != name);
                Ok(())
            }),
            Command::ApplyPlan {
                id,
                plan,
                use_match,
                allow_remote,
            } => {
                let current = self
                    .data
                    .feeds
                    .iter()
                    .find(|f| f.id == id)
                    .and_then(|feed| feed.plan.as_ref());
                ensure!(
                    current.is_some_and(|v| Arc::ptr_eq(v, &plan)),
                    "来源已更改，请重新预览"
                );
                ensure!(
                    allow_remote || !plan.sets.iter().any(super::RuleSet::remote),
                    "请先确认远程规则集来源"
                );
                self.prepare(
                    "分流方案已合并到本地规则",
                    move |draft, core| {
                        for pending in plan.sets.iter().filter(|set| set.remote()) {
                            if draft.prefs.rule_sets.iter().any(|s| s.name == pending.name) {
                                continue;
                            }
                            let mut set = pending.clone();
                            set.resolve(core)?;
                            draft.prefs.rule_sets.push(set);
                        }
                        draft.apply_plan(&id, &plan, use_match)
                    },
                )
            }
            Command::EditSource {
                id,
                label,
                refresh,
                replacement_url,
            } => {
                let mut draft = self.data.clone();
                draft.edit_source(&id, &label, refresh)?;
                if let Some(url) = replacement_url {
                    let url = draft.replace_url(&id, &url)?;
                    self.load_into(draft, vec![Import::Text(url)])
                } else {
                    self.commit(draft, Change::Preferences)?;
                    Ok(Some("来源已保存".into()))
                }
            }
            Command::Batch(ids, action) => {
                let count = ids.len();
                self.edit(Change::Profile, |next| next.batch(ids, action))?;
                Ok(Some(format!("已处理 {count} 个节点")))
            }
            Command::SaveGroup(group) => {
                self.edit(Change::Profile, |next| next.upsert_group(group))
            }
            Command::SaveNode(draft) => {
                let stopped = self.runtime.status() == Run::Off;
                self.edit(Change::Profile, |next| {
                    next.save_node(&draft)?;
                    if stopped {
                        next.reconcile()?;
                        Core::launch()?
                            .apply(next.profile(0)?, next.selection()?)
                            .context("请检查节点协议、地址和凭据")?;
                    }
                    Ok(())
                })?;
                if let Some(id) = draft.id {
                    self.latency.remove(&id);
                    self.reports.remove(&id);
                }
                self.benchmark = None;
                Ok(Some("节点已保存".into()))
            }
            Command::DeleteNode(id) => self.edit(Change::Profile, |next| next.delete_node(&id)),
            Command::DeleteGroup(id) => self.edit(Change::Profile, |next| {
                next.prefs.groups.retain(|g| g.id != id);
                Ok(())
            }),
            Command::RemoveRule(path) => self.edit(Change::Profile, |next| {
                next.prefs.rules.retain(|r| r.path != path);
                Ok(())
            }),
            Command::Unmatched(target) => self.edit(Change::Profile, |next| {
                next.prefs.unmatched = target;
                Ok(())
            }),
            Command::Delete(id) => self.edit(Change::Profile, |next| {
                next.feeds.retain(|feed| feed.id != id);
                Ok(())
            }),
        }
    }

    fn edit(
        &mut self,
        change: Change,
        apply: impl FnOnce(&mut Library) -> Result<()>,
    ) -> Result<Option<String>> {
        let mut next = self.data.clone();
        apply(&mut next)?;
        self.commit(next, change)?;
        Ok(None)
    }

    /// Publish new data only when Concord and the vault agree. A bad import
    /// cannot silently turn a working session into Concord's fallback profile.
    fn commit(&mut self, mut next: Library, change: Change) -> Result<()> {
        next.reconcile()?;
        let previous = self.runtime.status();
        if next.prefs.selected.is_none() && previous != Run::Off {
            self.stop()?;
        }
        let result = self
            .runtime
            .change(&change, &next)
            .and_then(|_| self.vault.save(&next));
        if let Err(error) = result {
            let rollback = self
                .runtime
                .change(&change, &self.data)
                .and_then(|_| self.runtime.switch(previous, &self.data));
            if rollback.is_err() {
                self.runtime.switch(Run::Off, &self.data)?;
                anyhow::bail!("修改失败，已关闭代理以保护原有配置：{error:#}");
            }
            return Err(error);
        }
        self.data = next;
        self.revision += 1;
        if matches!(change, Change::Profile) {
            self.duplicates = self.data.duplicate_ids();
            self.cancel_test();
            let valid = self.data.exit_ids();
            // A group may now have a different first member or policy. Its
            // previous delay and throughput no longer describe the route.
            let fresh = |id: &str| valid.contains(id) && !id.starts_with("g-");
            self.latency.retain(|id, _| fresh(id));
            self.reports.retain(|id, _| fresh(id));
            if self
                .benchmark
                .as_ref()
                .is_some_and(|result| !fresh(&result.node))
            {
                self.benchmark = None;
            }
        }
        Ok(())
    }

    fn sample(&mut self) -> Result<()> {
        if let Some(core) = self.runtime.core() {
            self.meter
                .sample(core, &self.data, &mut self.vault, self.watching)?;
        }
        Ok(())
    }

    fn stop(&mut self) -> Result<()> {
        // Always release system settings even if sampling or saving failed.
        let sampled = self.sample();
        let saved = self.meter.flush(&mut self.vault);
        self.runtime.switch(Run::Off, &self.data)?;
        self.reports.clear();
        self.benchmark = None;
        self.meter.stopped();
        sampled.and(saved)
    }

    /// Download and compile on a disposable, listener-free core. While a
    /// draft is pending, edits are serialized but shutdown stays responsive.
    fn prepare(
        &mut self,
        note: &'static str,
        work: impl FnOnce(&mut Library, &mut Core) -> Result<()> + Send + 'static,
    ) -> Result<Option<String>> {
        self.cancel_test();
        let mut draft = self.data.clone();
        let sender = self.requests.clone();
        thread::Builder::new()
            .name("starter-prepare-policy".into())
            .spawn(move || {
                let result = (|| {
                    let mut core = Core::launch()?;
                    work(&mut draft, &mut core)?;
                    draft.reconcile()?;
                    if draft.prefs.selected.is_some() {
                        core.apply(draft.profile(0)?, draft.selection()?)?;
                    }
                    Ok(Box::new(draft))
                })();
                let _ = sender.send(Message::Prepared(result, note));
            })?;
        self.loading = true;
        Ok(Some("正在检查分流配置…".into()))
    }

    fn load(&mut self, inputs: Vec<Import>) -> Result<Option<String>> {
        self.load_into(self.data.clone(), inputs)
    }

    /// While loading, no other command can edit the library. A replacement
    /// URL, source alias, new quota and new nodes commit as one operation.
    fn load_into(&mut self, draft: Library, inputs: Vec<Import>) -> Result<Option<String>> {
        ensure!(!inputs.is_empty(), "暂无可更新的订阅地址");
        self.cancel_test();
        let send = self.requests.clone();
        thread::Builder::new()
            .name("starter-subscription".into())
            .spawn(move || {
                let result = load(draft, inputs).map(Box::new);
                let _ = send.send(Message::Loaded(result));
            })?;
        self.loading = true;
        Ok(Some("正在读取并验证订阅…".into()))
    }

    fn merge(&mut self, loaded: Loaded) -> Result<Option<String>> {
        let count = loaded.count;
        self.commit(loaded.draft, Change::Profile)?;
        self.latency.clear();
        self.reports.clear();
        self.benchmark = None;
        Ok(Some(if loaded.skipped == 0 {
            format!("已载入 {count} 个节点")
        } else {
            format!(
                "已载入 {count} 个节点，跳过 {} 个提示、重复或无效项",
                loaded.skipped
            )
        }))
    }

    fn cancel_test(&mut self) {
        self.generation += 1;
        self.measuring = false;
        if let Some(cancelled) = self.test.take() {
            cancelled.cancel();
        }
    }

    fn diagnose(&mut self, ids: Vec<String>, kind: Check) -> Result<Option<String>> {
        ensure!(self.test.is_none(), "已有检测正在进行");
        let total = ids.len();
        let mut valid = self.data.exit_ids();
        ensure!(
            total > 0 && ids.iter().all(|id| valid.remove(id.as_str())),
            "所选节点已变化"
        );
        ensure!(
            kind != Check::Tcp || ids.iter().all(|id| !id.starts_with("g-")),
            "TCP 仅测试具体节点"
        );
        self.cancel_test();
        let generation = self.generation;
        let cancel = Arc::new(Cancellation::default());
        let stop = cancel.clone();
        let sender = self.requests.clone();
        let data = self.data.clone();
        let job = kind.clone();
        thread::Builder::new()
            .name("starter-diagnostics".into())
            .spawn(move || {
                // Sequential throughput tests never compete for bandwidth.
                // Keep each result independent when one endpoint fails.
                for (i, id) in ids.into_iter().enumerate() {
                    if stop.stopped() {
                        break;
                    }
                    let result = diagnostics::run(&data, &id, &job, &stop);
                    if stop.stopped()
                        || sender
                            .send(Message::Checked {
                                generation,
                                id,
                                kind: job.clone(),
                                result,
                                done: i + 1,
                                total,
                            })
                            .is_err()
                    {
                        break;
                    }
                }
            })?;
        self.test = Some(cancel);
        self.measuring = kind == Check::Bandwidth;
        if self.measuring {
            self.benchmark = None;
        }
        Ok(Some(format!("{} · 0 / {total}", kind.label())))
    }

    fn test(&mut self, targets: DelayTargets) -> Result<Option<String>> {
        ensure!(self.test.is_none(), "正在测速");
        let ids: Vec<_> = match targets {
            DelayTargets::All => self
                .data
                .endpoints()
                .filter(|n| !self.data.prefs.disabled.contains(&n.id))
                .map(|node| node.id.clone())
                .collect(),
            DelayTargets::Only(ids) => {
                let mut available = self.data.exit_ids();
                ensure!(
                    ids.iter().all(|id| available.remove(id.as_str())),
                    "待测节点已变更，请重新选择"
                );
                ids
            }
        };
        let total = ids.len();
        ensure!(total > 0, "请选择要测试的节点");
        let probe = self.data.prefs.probe.clone();
        let data = self.data.diagnostic(&ids)?;
        let profile = data.profile(0)?;
        let selection = data.selection()?;
        self.cancel_test();
        let generation = self.generation;
        let cancelled = Arc::new(Cancellation::default());
        let stop = cancelled.clone();
        let send = self.requests.clone();
        for id in &ids {
            self.latency.remove(id);
        }
        thread::Builder::new()
            .name("starter-proxy-test".into())
            .spawn(move || {
                let measure = || -> Result<()> {
                    let mut core = stop.launch()?;
                    core.apply(profile, selection)?;
                    // One UI snapshot includes every node's display fields.
                    // Coalesce fast batches instead of rebuilding it hundreds
                    // of times when many nodes immediately refuse connections.
                    let mut results = Vec::new();
                    let mut done = 0;
                    let mut published = Instant::now();
                    for batch in ids.chunks(8) {
                        if stop.stopped() {
                            break;
                        }
                        results.extend(core.delays(batch, &probe)?);
                        done += batch.len();
                        if done == total || published.elapsed() >= Duration::from_millis(150) {
                            let update = Message::Measured {
                                generation,
                                results: std::mem::take(&mut results),
                                done,
                                total,
                            };
                            if send.send(update).is_err() {
                                break;
                            }
                            published = Instant::now();
                        }
                    }
                    Ok(())
                };
                let _ = send.send(Message::Finished(generation, measure()));
            })?;
        self.test = Some(cancelled);
        Ok(Some(format!("正在测延迟 · 0 / {total}")))
    }
}

fn load(draft: Library, inputs: Vec<Import>) -> Result<Loaded> {
    let mut core = Core::launch()?;
    let mut result = Loaded {
        draft,
        count: 0,
        skipped: 0,
    };
    for input in inputs {
        let (feed, skipped) = subscription::import(input, &mut core, &result.draft)?;
        result.count += feed.nodes.len();
        result.draft.merge_feed(feed);
        result.skipped += skipped;
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
