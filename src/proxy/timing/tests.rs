use super::*;
use crate::proxy::concord::Core;
use anyhow::ensure;
use rustls::StreamOwned;
use rustls::{
    ServerConfig, ServerConnection,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use std::{
    fs,
    io::{BufRead, BufReader},
    net::TcpListener,
    process::Command,
    thread,
};
use std::{
    io::Write,
    net::{Ipv4Addr, TcpStream},
    sync::Arc,
    time::Instant,
};

fn mock_tunnel(listener: TcpListener) -> Result<TcpStream> {
    let mut stream = crate::proxy::loopback::accept_local(&listener)?;
    let mut reader = BufReader::new(&stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    ensure!(line.starts_with("CONNECT example.invalid:"));
    loop {
        line.clear();
        ensure!(reader.read_line(&mut line)? > 0);
        if line == "\r\n" {
            break;
        }
    }
    stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
    Ok(stream)
}

fn measured(port: u16, probe: &Probe, ca: Option<String>) -> Result<Timing> {
    let (data, id) = crate::proxy::loopback::http_node("127.0.0.1", port)?;
    let mut core = Core::launch()?;
    let mut profile = data.profile(0)?;
    if let Some(ca) = ca {
        profile["tls"] = json!({"custom-certificates":[ca]});
    }
    core.apply(profile, data.selection()?)?;
    run(&core.client(), &id, probe)
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn trusted_https_and_untrusted_certificate_are_distinguished_without_system_trust_changes()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let file = |name: &str| dir.path().join(name);
    fs::write(
        file("test.cnf"),
        "[req]\nprompt=no\ndistinguished_name=dn\nx509_extensions=ext\n[dn]\nCN=example.invalid\n[ext]\nsubjectAltName=DNS:example.invalid\nbasicConstraints=CA:FALSE\n",
    )?;
    let output = Command::new("/usr/bin/openssl")
        .current_dir(dir.path())
        .args([
            "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-config", "test.cnf",
            "-keyout", "key.pem", "-out", "cert.pem", "-days", "1",
        ])
        .output()?;
    ensure!(
        output.status.success(),
        "could not create a disposable certificate"
    );
    let cert = CertificateDer::from_pem_file(file("cert.pem"))?;
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.clone()],
                PrivateKeyDer::from_pem_file(file("key.pem"))?,
            )?;
    let config = Arc::new(config);
    for trust in [false, true] {
        let local = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = local.local_addr()?.port();
        let server = ServerConnection::new(config.clone())?;
        let task = thread::spawn(move || -> Result<()> {
            let mut stream = BufReader::new(StreamOwned::new(server, mock_tunnel(local)?));
            let mut head = String::new();
            if !trust {
                assert!(stream.read_line(&mut head).is_err());
                return Ok(());
            }
            stream.read_line(&mut head)?;
            assert_eq!(head, "HEAD /check HTTP/1.1\r\n");
            loop {
                head.clear();
                ensure!(stream.read_line(&mut head)? > 0, "closed before headers");
                if head == "\r\n" {
                    break;
                }
            }
            let server = stream.get_mut();
            server.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")?;
            server.flush()?;
            Ok(())
        });
        let ca = trust
            .then(|| fs::read_to_string(file("cert.pem")))
            .transpose()?;
        let probe = Probe {
            url: "https://example.invalid/check".into(),
            ..Probe::default()
        };
        let result = measured(port, &probe, ca)?;
        let ok = result.status.is_some();
        task.join().unwrap()?;
        assert_eq!(ok, trust);
        assert_eq!(result.origin, "https://example.invalid");
        assert!(!result.timed_out);
        assert!(result.time > 0);
        if trust {
            assert_eq!(result.status, Some(200));
            assert_eq!(result.reuse, Some(Reuse::Closed));
            assert!(result.phases.iter().any(|p| p.0 == "目标 TLS 握手"));
            assert!(result.first().is_some());
        } else {
            assert_eq!(result.failed, Some("目标 TLS 握手"));
            assert!(result.first().is_none());
            assert_eq!(result.phases.last().unwrap().0, "目标 TLS 握手");
        }
    }
    Ok(())
}

#[test]
#[ignore = "requires scripts/prepare-concord.sh"]
fn partial_response_cannot_extend_the_shared_deadline_or_retry_a_fresh_tunnel() -> Result<()> {
    for reuse in [false, true] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.local_addr()?.port();
        let task = thread::spawn(move || -> Result<()> {
            let mut io = BufReader::new(mock_tunnel(listener)?);
            for turn in 0..=usize::from(reuse) {
                loop {
                    let mut line = String::new();
                    ensure!(io.read_line(&mut line)? > 0, "missing request");
                    if line == "\r\n" {
                        break;
                    }
                }
                if reuse && turn == 0 {
                    io.get_mut().write_all(b"HTTP/1.1 204 No Content\r\n\r\n")?;
                } else {
                    io.get_mut().write_all(b"HTTP/1.1 200 OK\r\n")?;
                    // Periodic activity must not renew the request budget.
                    for _ in 0..16 {
                        thread::sleep(Duration::from_millis(175));
                        if io.get_mut().write_all(b"X-Trickle: x\r\n").is_err() {
                            break;
                        }
                    }
                }
            }
            Ok(())
        });
        let probe = Probe {
            url: "http://example.invalid/".into(),
            seconds: 1,
            unified: true,
        };
        let start = Instant::now();
        let result = measured(port, &probe, None)?;
        let ok = result.status.is_some();
        let elapsed = start.elapsed();
        task.join().unwrap()?;
        assert_eq!(ok, reuse);
        assert!((900..2200).contains(&elapsed.as_millis()), "{elapsed:?}");
        assert!(result.timed_out);
        if reuse {
            assert_eq!(result.status, Some(204));
            assert_eq!(result.reuse, Some(Reuse::Failed));
        } else {
            assert_eq!(result.failed, Some("接收响应头"));
            assert!(result.first().is_none());
        }
    }
    Ok(())
}
