//! Compiled by rustc as the executable in each temporary .app. The test
//! harness also uses the same handshake when inspecting live connections.
use std::{
    io::{self, Read, Write},
    net::TcpStream,
};

/// The test origin is always on loopback. Read the whole SOCKS5 reply,
/// including the variable-length bound address, before sending any HTTP.
pub(crate) fn socks5(stream: &mut TcpStream, origin: u16) -> io::Result<()> {
    stream.write_all(&[5, 1, 0])?;
    let mut method = [0; 2];
    stream.read_exact(&mut method)?;
    assert_eq!(method, [5, 0]);
    let [hi, lo] = origin.to_be_bytes();
    stream.write_all(&[5, 1, 0, 1, 127, 0, 0, 1, hi, lo])?;
    let mut reply = [0; 4];
    stream.read_exact(&mut reply)?;
    assert_eq!(&reply[..2], &[5, 0]);
    let size = match reply[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut len = [0];
            stream.read_exact(&mut len)?;
            usize::from(len[0])
        }
        _ => return Err(io::Error::other("unexpected SOCKS5 address type")),
    };
    stream.read_exact(&mut vec![0; size + 2])
}

#[cfg(not(test))]
fn main() -> io::Result<()> {
    use std::{net::Ipv4Addr, time::Duration};

    let mut args = std::env::args().skip(1);
    let protocol = args.next().expect("missing protocol");
    let port: u16 = args.next().unwrap().parse().unwrap();
    let url = args.next().expect("missing test URL");
    let (host, path) = url
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let (address, http_port) = host.rsplit_once(':').expect("origin port");
    assert!(matches!(address, "127.0.0.1" | "www.google.com") || address.ends_with(".test"));
    let origin: u16 = http_port.parse().unwrap();
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let target = match protocol.as_str() {
        "http" => url.as_str(),
        "socks5" => {
            socks5(&mut socket, origin)?;
            &format!("/{path}")
        }
        _ => panic!("unexpected protocol {protocol}"),
    };
    write!(
        socket,
        "GET {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )?;
    let mut reply = String::new();
    socket.read_to_string(&mut reply)?;
    let (headers, body) = reply.split_once("\r\n\r\n").expect("missing HTTP response");
    assert!(
        headers.starts_with("HTTP/1.1 200") && !body.is_empty(),
        "invalid HTTP response {reply:?}"
    );
    print!("{body}");
    Ok(())
}
