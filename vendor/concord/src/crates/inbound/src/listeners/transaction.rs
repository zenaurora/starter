//! Strict handover for hosts using plain TCP/UDP proxy listeners.
//! Keep the old generation (including its auth slots) intact until every bind succeeds.
use super::*;
use tokio::sync::OwnedMutexGuard;

type Running = HashMap<ListenerId, Vec<Port>>;

pub struct Staged {
    running: OwnedMutexGuard<Running>,
    additions: Vec<(ListenerId, Port)>,
    retained: HashMap<ListenerId, Vec<(PortKey, Arc<Live>)>>,
    ready: CancellationToken,
}

impl Staged {
    /// All fallible work is already done. Dropping a plan instead cancels its
    /// gated accept loops without ever publishing a new listener.
    pub async fn commit(mut self) {
        let mut next = Running::new();
        for (id, port) in self.additions {
            next.entry(id).or_default().push(port);
        }
        let mut updates = Vec::new();
        let mut retired = Vec::new();
        for (id, ports) in self.running.drain() {
            let Some(keep) = self.retained.get(&id) else {
                retired.extend(ports);
                continue;
            };
            for port in ports {
                if let Some((_, live)) = keep.iter().find(|(key, _)| *key == port.key) {
                    updates.push((port.slot.clone(), live.clone()));
                    next.entry(id.clone()).or_default().push(port);
                } else {
                    retired.push(port);
                }
            }
        }
        *self.running = next;
        drain_stops(retired).await;
        for (slot, live) in updates {
            slot.store(live);
        }
        self.ready.cancel();
    }
}

impl Listeners {
    pub async fn stage(
        &self,
        spec: &ListenSpec,
        named: Vec<NamedListener>,
        handler: Arc<dyn FlowHandler>,
        tls: Option<Arc<dyn TlsDialer>>,
        tasks: Tasks,
    ) -> Result<Staged, (u16, io::Error)> {
        let snapshot = Arc::new(Snapshot {
            handler,
            policy: Arc::new(Policy::from_spec(spec)),
            tls,
        });
        let mut errors = Vec::new();
        let wants = collect_wants(spec, named, &mut errors);
        if let Some(err) = errors.pop() {
            return Err((0, err.source));
        }
        let mut plan = Staged {
            running: self.running.clone().lock_owned().await,
            ready: CancellationToken::new(),
            retained: HashMap::new(),
            additions: Vec::new(),
        };
        for want in wants {
            let sockets = want.service.sockets();
            if !matches!(sockets.udp, Udp::None | Udp::Plain) || !matches!(sockets.tcp, Tcp::Plain)
            {
                return Err((0, io::Error::other("unsupported transactional listener")));
            }
            for bind in &want.binds {
                let key = PortKey {
                    bind: *bind,
                    sockets,
                    speaks: want.service.speaks(),
                };
                if let Some(port) = plan.running.get(&want.id).and_then(|ports| {
                    ports.iter().find(|port| {
                        port.key == key && !port.handles.iter().any(JoinHandle::is_finished)
                    })
                }) {
                    let live = self.runtime.live(&want, bind.mark, &port.tasks, &snapshot);
                    let keep = plan.retained.entry(want.id.clone()).or_default();
                    if keep.iter().any(|(k, _)| *k == key) {
                        return Err((bind.port, io::Error::other("duplicate listener")));
                    }
                    keep.push((key, live));
                } else {
                    match self.runtime.start(
                        &want,
                        key,
                        &tasks,
                        &snapshot,
                        Some(plan.ready.clone()),
                    ) {
                        Ok(port) => plan.additions.push((want.id.clone(), port)),
                        Err(err) => {
                            drain_stops(plan.additions.into_iter().map(|(_, p)| p).collect()).await;
                            return Err((bind.port, err));
                        }
                    }
                }
            }
        }
        Ok(plan)
    }
}
