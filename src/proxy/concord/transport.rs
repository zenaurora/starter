//! One permanent reader per authenticated socket. Only writes serialize.
//! A batch owns its reply queue. Dropping it cancels just its outstanding ids.
use super::{MAX_REPLY, TIMEOUT, frame, send_frame};
use crate::proxy::journal::{Events, Stream};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    net::Shutdown,
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};
use zeroize::Zeroizing;

type Reply = (u64, Result<Value>);
pub(in crate::proxy) type Wake = Arc<dyn Fn() + Send + Sync>;

struct Pending {
    job: Option<Arc<Cancellation>>,
    watch: Option<Stream>,
    replies: Option<mpsc::Sender<Reply>>,
}

pub(super) struct Session {
    writer: Mutex<UnixStream>,
    next: AtomicU64,
    pending: Mutex<HashMap<u64, Pending>>,
    closed: AtomicBool,
    pub(super) events: Mutex<Events>,
    wake: Mutex<Option<Wake>>,
}

pub(super) struct Transport {
    pub(super) session: Arc<Session>,
    reader: Option<thread::JoinHandle<()>>,
}

// The owner may retire an engine while probes are in flight. A client keeps
// only the channel state alive, never a listener, child or system lease.
pub(in crate::proxy) struct Client {
    session: Arc<Session>,
    job: Option<Arc<Cancellation>>,
}

impl Transport {
    pub(super) fn new(mut socket: UnixStream) -> Result<Self> {
        socket.set_read_timeout(None)?;
        let session = Arc::new(Session {
            writer: Mutex::new(socket.try_clone()?),
            next: AtomicU64::new(1),
            pending: Mutex::default(),
            closed: AtomicBool::new(false),
            events: Mutex::default(),
            wake: Mutex::default(),
        });
        let io = session.clone();
        let reader = thread::Builder::new()
            .name("starter-concord-events".into())
            .spawn(move || {
                while io.read(&mut socket).is_ok() {}
                io.disconnect();
            })?;
        Ok(Self {
            session,
            reader: Some(reader),
        })
    }

    pub(super) fn alive(&self) -> bool {
        !self.session.closed.load(Ordering::Acquire)
    }
    pub(super) fn client(&self) -> Client {
        Client {
            session: self.session.clone(),
            job: None,
        }
    }
}

impl Client {
    pub(in crate::proxy) fn scoped(mut self, stop: &Arc<Cancellation>) -> Result<Self> {
        ensure!(!stop.stopped(), "检测已取消");
        *stop.session.lock().unwrap() = Arc::downgrade(&self.session);
        self.job = Some(stop.clone());
        Ok(self)
    }

    pub(super) fn batch(&self) -> Batch<'_> {
        Batch {
            io: self,
            queue: mpsc::channel(),
            waiting: HashSet::new(),
        }
    }

    pub(in crate::proxy) fn call(&self, method: &str, params: Value) -> Result<Value> {
        let mut batch = self.batch();
        batch.send(method, params)?;
        let result = batch.receive();
        if result.is_err()
            && !batch.waiting.is_empty()
            && matches!(
                method,
                super::APPLY | "engine.startChecked" | "proxy.select" | "config.patch"
            )
        {
            // Timeout on a mutation leaves the commit outcome unknown. The
            // owner must retire this session instead of guessing its state.
            self.session.disconnect();
        }
        Ok(result?.1)
    }
}

impl Transport {
    pub(super) fn observe(&self, wake: Option<Wake>) -> Result<()> {
        *self.session.wake.lock().unwrap() = wake;
        for stream in [Stream::Connections, Stream::Dns, Stream::Warnings] {
            let (tx, rx) = mpsc::channel();
            self.session.watch(stream, Some(tx))?;
            rx.recv_timeout(TIMEOUT).context("订阅诊断事件超时")?.1?;
        }
        Ok(())
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        self.session.disconnect();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Session {
    fn disconnect(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = self.writer.lock().unwrap().shutdown(Shutdown::Both);
        for (id, p) in self.pending.lock().unwrap().drain() {
            if let Some(tx) = p.replies {
                let _ = tx.send((id, Err(anyhow::anyhow!("Concord 已断开"))));
            }
        }
        self.notify();
    }

    fn write(&self, msg: &Value) -> Result<()> {
        let data = Zeroizing::new(serde_json::to_vec(msg)?);
        let sent = send_frame(&mut *self.writer.lock().unwrap(), &data);
        if sent.is_err() {
            self.disconnect();
        }
        sent
    }

    fn send(&self, method: &str, params: Value, p: Pending) -> Result<u64> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let mut msg = json!({"jsonrpc":"2.0","id":id,"method":method});
        msg["params"] = params;
        let data = Zeroizing::new(serde_json::to_vec(&msg)?);
        ensure!(data.len() <= super::MAX_REQUEST, "Concord 请求过大");
        // Publish the id under the writer lock. Any racing cancellation
        // either prevents the send or follows the complete request frame.
        let sent = {
            let mut writer = self.writer.lock().unwrap();
            {
                let mut pending = self.pending.lock().unwrap();
                ensure!(!self.closed.load(Ordering::Acquire), "Concord 已断开");
                ensure!(
                    !p.job.as_ref().is_some_and(|job| job.stopped()),
                    "检测已取消"
                );
                pending.insert(id, p);
            }
            send_frame(&mut *writer, &data)
        };
        if let Err(error) = sent {
            self.disconnect();
            return Err(error);
        }
        Ok(id)
    }

    fn cancel(&self, id: u64) {
        let pending = self.pending.lock().unwrap().remove(&id);
        if let Some(p) = pending {
            if let Some(tx) = p.replies {
                let _ = tx.send((id, Err(anyhow::anyhow!("检测已取消"))));
            }
            let _ = self.write(&json!({"jsonrpc":"2.0","method":"$/cancel","params":{"id":id}}));
        }
    }

    fn watch(&self, stream: Stream, replies: Option<mpsc::Sender<Reply>>) -> Result<()> {
        let (method, mut params) = match stream {
            Stream::Connections => ("connection.watch", json!({"counters":true})),
            Stream::Dns => ("dns.watch", json!({})),
            Stream::Warnings => (
                "log.watch",
                json!({"level":"warning","ignoreLogLevel":true}),
            ),
        };
        params["credit"] = json!(16);
        params["maxBatchMs"] = json!(80);
        params["maxBatchBytes"] = json!(65536);
        self.send(
            method,
            params,
            Pending {
                job: None,
                watch: Some(stream),
                replies,
            },
        )?;
        Ok(())
    }

    fn notify(&self) {
        if let Some(wake) = self.wake.lock().unwrap().as_ref() {
            wake();
        }
    }

    fn event(&self, params: &mut Value) -> Result<()> {
        let sub = params["sub"].as_u64().context("订阅编号无效")?;
        let (credit, resume, wake) = {
            let mut events = self.events.lock().unwrap();
            let Some((_, kind)) = events.streams.iter().copied().find(|(id, _)| *id == sub) else {
                return Ok(());
            };
            let credit = events.accept(params);
            (
                credit,
                credit.is_none().then_some(kind),
                events.mark_dirty(),
            )
        };
        if let Some(sub) = credit {
            self.write(&json!({"jsonrpc":"2.0","method":"$/credit","params":{"sub":sub,"n":1}}))?;
        }
        if let Some(kind) = resume {
            self.watch(kind, None)?;
        }
        if wake {
            self.notify();
        }
        Ok(())
    }

    fn read(&self, socket: &mut UnixStream) -> Result<()> {
        let bytes = Zeroizing::new(frame(socket, MAX_REPLY)?);
        let mut msg: Value = serde_json::from_slice(&bytes)?;
        ensure!(msg["jsonrpc"] == "2.0", "无效的 Concord 协议");
        if msg["method"] == "$/event" {
            return self.event(&mut msg["params"]);
        }
        let id = msg["id"].as_u64().context("响应编号无效")?;
        // A cancelled request may already have a reply in flight.
        let Some(p) = self.pending.lock().unwrap().remove(&id) else {
            return Ok(());
        };
        let mut result = reply(&mut msg);
        if let Some(kind) = p.watch {
            // Install the subscription and snapshot before reading the next
            // frame. The first delta may already be waiting in the socket.
            result = result.and_then(|mut data| {
                let mut events = self.events.lock().unwrap();
                events.subscribe(kind, &mut data)?;
                let wake = p.replies.is_none() && events.mark_dirty();
                drop(events);
                if wake {
                    self.notify();
                }
                Ok(Value::Null)
            });
        }
        if let Some(tx) = p.replies {
            let _ = tx.send((id, result));
        } else {
            result?;
        }
        Ok(())
    }
}

// Messages, URLs, paths and profile fragments are untrusted. Decode only a
// verified numeric listener port and a closed set of public error reasons.
fn reply(msg: &mut Value) -> Result<Value> {
    if let Some(e) = msg.get("error") {
        if let Some(path) = e["data"]["issues"][0]["path"].as_str()
            && let Some(address) = path.strip_prefix("listeners.")
            && let Some((number, kind)) = address.split_once('.')
            && let Ok(port) = number.parse::<u16>()
        {
            if kind == "occupied" {
                anyhow::bail!(
                    "本机端口 {port} 已被占用，请先退出占用该端口的程序，或在 Starter 中更换端口"
                )
            }
            anyhow::bail!("无法监听本机端口 {port}，请检查网络权限和端口设置");
        }
        anyhow::bail!(
            "Concord 返回错误（{}）",
            e["code"].as_i64().unwrap_or_default()
        );
    }
    Ok(msg.get_mut("result").context("Concord 未返回结果")?.take())
}

pub(super) struct Batch<'a> {
    io: &'a Client,
    queue: (mpsc::Sender<Reply>, mpsc::Receiver<Reply>),
    waiting: HashSet<u64>,
}

impl Batch<'_> {
    pub(super) fn send(&mut self, method: &str, params: Value) -> Result<u64> {
        let id = self.io.session.send(
            method,
            params,
            Pending {
                job: self.io.job.clone(),
                watch: None,
                replies: Some(self.queue.0.clone()),
            },
        )?;
        self.waiting.insert(id);
        Ok(id)
    }
    pub(super) fn receive(&mut self) -> Result<(u64, Value)> {
        let (id, result) = self
            .queue
            .1
            .recv_timeout(if self.io.job.is_some() {
                Duration::from_secs(55)
            } else {
                TIMEOUT
            })
            .context("等待 Concord 响应超时")?;
        self.waiting.remove(&id);
        Ok((id, result?))
    }
}
impl Drop for Batch<'_> {
    fn drop(&mut self) {
        for id in self.waiting.drain() {
            self.io.session.cancel(id);
        }
    }
}

#[derive(Default)]
pub(in crate::proxy) struct Cancellation {
    stopped: AtomicBool,
    session: Mutex<Weak<Session>>,
}

impl Cancellation {
    pub(in crate::proxy) fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    pub(in crate::proxy) fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(session) = self.session.lock().unwrap().upgrade() {
            let ids: Vec<_> = session
                .pending
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, pending)| {
                    pending
                        .job
                        .as_deref()
                        .is_some_and(|job| std::ptr::eq(job, self))
                })
                .map(|(id, _)| *id)
                .collect();
            for id in ids {
                session.cancel(id);
            }
        }
    }
}

#[cfg(test)]
mod tests;
