//! A diagnostic job has one source, cancellation scope and generation.
//! Workers send only results back to the owner of the library and UI state.
use super::*;
use crate::proxy::{Probe, concord::Client};

struct Job {
    generation: u64,
    stop: Arc<Cancellation>,
    sender: mpsc::Sender<Message>,
    settings: Probe,
}

enum Task {
    Delay(Vec<String>),
    Services(ServiceTest),
    Diagnose(Vec<String>, Check),
}

impl Worker {
    pub(super) fn cancel_test(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.measuring = false;
        self.pending_services = None;
        if let Some(cancelled) = self.test.take() {
            cancelled.cancel();
        }
    }

    fn launch_probes(&mut self, task: Task) -> Result<()> {
        ensure!(self.test.is_none(), "已有检测正在进行");
        let ids = match &task {
            Task::Delay(ids) | Task::Diagnose(ids, _) => ids.as_slice(),
            Task::Services(test) => std::slice::from_ref(&test.node),
        };
        let source = diagnostics::Source::new(self.runtime.core(), &self.data, ids)?;
        self.cancel_test();
        let stop = Arc::new(Cancellation::default());
        let job = Job {
            generation: self.generation,
            stop: stop.clone(),
            sender: self.requests.clone(),
            settings: self.data.prefs.probe.clone(),
        };
        if let Task::Delay(ids) = &task {
            for id in ids {
                self.latency.remove(id);
            }
        }
        thread::Builder::new()
            .name("starter-probes".into())
            .spawn(move || job.run(source, task))?;
        self.test = Some(stop);
        Ok(())
    }

    pub(super) fn test_services(&mut self, test: ServiceTest) -> Result<Option<String>> {
        test.validate()?;
        ensure!(self.data.contains_exit(&test.node), "所选节点已变化");
        self.launch_probes(Task::Services(test.clone()))?;
        self.pending_services = Some(test);
        Ok(Some("正在检测服务…".into()))
    }

    pub(super) fn diagnose(&mut self, ids: Vec<String>, kind: Check) -> Result<Option<String>> {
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
        self.launch_probes(Task::Diagnose(ids, kind.clone()))?;
        self.measuring = kind == Check::Bandwidth;
        if self.measuring {
            self.benchmark = None;
        }
        Ok(Some(format!("{} · 0 / {total}", kind.label())))
    }

    pub(super) fn test(&mut self, targets: DelayTargets) -> Result<Option<String>> {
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
        self.launch_probes(Task::Delay(ids))?;
        Ok(Some(format!("正在测延迟 · 0 / {total}")))
    }
}

impl Job {
    fn run(self, source: diagnostics::Source, task: Task) {
        let session = source.open(&self.stop);
        let result = match task {
            Task::Diagnose(ids, kind) => {
                // Keep one result per node, including failed initializations.
                // Transfers stay sequential so they do not compete for bandwidth.
                let total = ids.len();
                for (index, id) in ids.into_iter().enumerate() {
                    if self.stop.stopped() {
                        break;
                    }
                    let result = match &session {
                        Ok(probes) => diagnostics::run(&probes.client, &id, &kind, &self.settings),
                        Err(_) => Err(anyhow::anyhow!("无法初始化诊断内核")),
                    };
                    if self
                        .send(Message::Checked {
                            generation: self.generation,
                            id,
                            kind: kind.clone(),
                            result,
                            done: index + 1,
                            total,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                return; // The last Checked completes this task.
            }
            Task::Services(test) => session.and_then(|probes| {
                probes
                    .client
                    .services(&test, self.settings.millis(), |key, item| {
                        self.send(Message::Service(self.generation, key, item))
                    })
            }),
            Task::Delay(ids) => session.and_then(|probes| self.delays(&probes.client, &ids)),
        };
        let _ = self.send(Message::Finished(self.generation, result));
    }

    fn send(&self, message: Message) -> Result<()> {
        ensure!(!self.stop.stopped(), "检测已取消");
        self.sender
            .send(message)
            .map_err(|_| anyhow::anyhow!("代理工作线程已退出"))
    }

    fn delays(&self, client: &Client, ids: &[String]) -> Result<()> {
        // A snapshot contains every node's display fields. Coalesce quick
        // replies to avoid rebuilding it once per refused connection.
        let mut results = Vec::new();
        let mut done = 0;
        let mut published = Instant::now();
        for batch in ids.chunks(8) {
            results.extend(client.delays(batch, &self.settings)?);
            done += batch.len();
            if done == ids.len() || published.elapsed() >= Duration::from_millis(150) {
                self.send(Message::Measured {
                    generation: self.generation,
                    results: std::mem::take(&mut results),
                    done,
                    total: ids.len(),
                })?;
                published = Instant::now();
            }
        }
        Ok(())
    }
}
