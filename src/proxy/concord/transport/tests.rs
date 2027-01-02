use super::*;

fn pair() -> Result<(Transport, UnixStream)> {
    let (client, peer) = UnixStream::pair()?;
    peer.set_read_timeout(Some(Duration::from_secs(3)))?;
    Ok((Transport::new(client)?, peer))
}

fn read(peer: &mut UnixStream) -> Result<Value> {
    Ok(serde_json::from_slice(&frame(peer, MAX_REPLY)?)?)
}

fn write(peer: &mut UnixStream, mut value: Value) -> Result<()> {
    value["jsonrpc"] = json!("2.0");
    send_frame(peer, &serde_json::to_vec(&value)?)
}

#[test]
fn cancelling_one_batch_keeps_the_other_replies_and_ignores_late_frames() -> Result<()> {
    let (transport, mut peer) = pair()?;
    let stop = Arc::new(Cancellation::default());
    let job = transport.client().scoped(&stop)?;
    let control = transport.client();
    let mut probes = job.batch();
    let mut commands = control.batch();
    let probe = probes.send("probe.timing", json!({}))?;
    let a = commands.send("connection.snapshot", json!({}))?;
    let b = commands.send("config.general", json!({}))?;
    for id in [probe, a, b] {
        assert_eq!(read(&mut peer)?["id"], id);
    }
    stop.cancel();
    let cancel = read(&mut peer)?;
    assert_eq!(cancel["method"], "$/cancel");
    assert_eq!(cancel["params"]["id"], probe);
    assert!(probes.receive().is_err());
    assert!(probes.send("probe.timing", json!({})).is_err());
    for id in [probe, b, a] {
        write(&mut peer, json!({"id":id,"result":id}))?;
    }
    assert_eq!(commands.receive()?, (b, json!(b)));
    assert_eq!(commands.receive()?, (a, json!(a)));
    assert!(transport.alive());
    Ok(())
}

#[test]
fn a_burst_is_credited_and_a_resync_is_reopened_without_any_control_calls() -> Result<()> {
    let (transport, mut peer) = pair()?;
    let (notify, queued) = mpsc::channel();
    *transport.session.wake.lock().unwrap() = Some(Arc::new(move || {
        let _ = notify.send(());
    }));
    transport.session.watch(Stream::Warnings, None)?;
    for sub in [21, 22] {
        let request = read(&mut peer)?;
        assert_eq!(request["method"], "log.watch");
        write(&mut peer, json!({"id":request["id"],"result":{"sub":sub}}))?;
        for seq in 1..=32 {
            let event = json!({"time":seq,"level":"warning","text":"timeout secret-token"});
            write(
                &mut peer,
                json!({"method":"$/event","params":{"sub":sub,"seq":seq,"data":[event]}}),
            )?;
            let credit = read(&mut peer)?;
            assert_eq!(credit["method"], "$/credit");
            assert_eq!(credit["params"], json!({"sub":sub,"n":1}));
        }
        if sub == 21 {
            write(
                &mut peer,
                json!({"method":"$/event","params":{"sub":sub,"resync":true}}),
            )?;
        }
    }
    assert_eq!(queued.try_iter().count(), 1);
    let mut events = transport.session.events.lock().unwrap();
    assert_eq!(events.streams.len(), 1);
    assert_eq!(events.streams[0].0, 22);
    let journal = events.take(false).0;
    assert_eq!(journal.logs.len(), 64);
    assert_eq!(journal.lost, 1);
    assert!(!format!("{journal:?}").contains("secret-token"));
    Ok(())
}

#[test]
fn disconnect_wakes_every_waiter_and_rejects_new_requests() -> Result<()> {
    let (transport, peer) = pair()?;
    let client = transport.client();
    let mut batch = client.batch();
    batch.send("a", json!({}))?;
    batch.send("b", json!({}))?;
    drop(peer);
    assert!(batch.receive().is_err());
    assert!(batch.receive().is_err());
    assert!(batch.send("c", json!({})).is_err());
    assert!(!transport.alive());
    Ok(())
}
