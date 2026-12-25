use super::*;
use rigpanel_plugin_package::loader::PackageFormat;
use rustls::{
    ClientConfig, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
    pki_types::PrivatePkcs8KeyDer,
};
use std::{
    net::{SocketAddr, TcpListener, TcpStream},
    sync::Arc,
    thread::{self, JoinHandle},
    time::Instant,
};

// These public test-only credentials are never trusted by a production client.
// The leaf's private key is the public RFC 8032 test seed encoded as PKCS#8.
const LEAF_KEY: &str = concat!(
    "302e020100300506032b657004220420",
    "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60"
);
const CA: &str = concat!(
    "308201323081e5a003020102020152300506032b65703020311e301c06035504",
    "030c1552696750616e656c20746573742d6f6e6c792043413020170d32343031",
    "30313030303030305a180f32303730303130313030303030305a3020311e301c",
    "06035504030c1552696750616e656c20746573742d6f6e6c79204341302a3005",
    "06032b65700321003c9703b279ceb3fae5d530e4e5e6a62685152215b655f63c",
    "138dcb68aa99a224a3423040301d0603551d0e0416041434c428c50adab1e8fe",
    "d36a35b613703e58f5e510300f0603551d130101ff040530030101ff300e0603",
    "551d0f0101ff040403020106300506032b65700341008b489dbf469bf474e1a9",
    "83a4e93db0c65808162e71f57a49fe76d8a0a7fade8d44182037886ca9303249",
    "15fa215015dfb1ebe21b1aab702393dd69ca8fef8f0b"
);
const LEAF: &str = concat!(
    "308201b530820167a003020102020153300506032b65703020311e301c060355",
    "04030c1552696750616e656c20746573742d6f6e6c792043413020170d323430",
    "3130313030303030305a180f32303730303130313030303030305a3022312030",
    "1e06035504030c1752696750616e656c20746573742d6f6e6c79206c65616630",
    "2a300506032b6570032100d75a980182b10ab7d54bfed3c964073a0ee172f3da",
    "a62325af021a68f707511aa381c13081be301d0603551d0e041604145b27aa55",
    "89179770e47575b162a1ded97b8bfc6d301f0603551d2304183016801434c428",
    "c50adab1e8fed36a35b613703e58f5e510300c0603551d130101ff0402300030",
    "0e0603551d0f0101ff04040302078030130603551d25040c300a06082b060105",
    "0507030130490603551d1104423040820c636174616c6f672e74657374820a67",
    "69746875622e636f6d822472656c656173652d6173736574732e676974687562",
    "75736572636f6e74656e742e636f6d300506032b657003410091b263404caee2",
    "8d656721e32014f27bb709bff288f42ba7c6ca34cb0ba8f5c846fd194119b1e4",
    "17d6403f731d1f4127e98521704eb4eb6ed1961b1db27c3309"
);

struct Reply {
    wire: Vec<u8>,
    stall_after_write: Duration,
}

impl From<&str> for Reply {
    fn from(wire: &str) -> Self {
        Self {
            wire: wire.as_bytes().to_vec(),
            stall_after_write: Duration::ZERO,
        }
    }
}

fn server(
    replies: impl IntoIterator<Item = Reply>,
) -> (SocketAddr, JoinHandle<Vec<io::Result<String>>>) {
    let replies = replies.into_iter().collect::<Vec<_>>();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let config = Arc::new(
        ServerConfig::builder_with_provider(rustls::crypto::ring::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![hex::decode(LEAF).unwrap().into()],
                PrivatePkcs8KeyDer::from(hex::decode(LEAF_KEY).unwrap()).into(),
            )
            .unwrap(),
    );
    let worker = thread::spawn(move || {
        replies
            .into_iter()
            .map(|reply| {
                let socket = accept(&listener)?;
                serve(
                    socket,
                    ServerConnection::new(config.clone()).unwrap(),
                    reply,
                )
            })
            .collect()
    });
    (address, worker)
}

fn accept(listener: &TcpListener) -> io::Result<TcpStream> {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match listener.accept() {
            Ok((socket, _)) => return Ok(socket),
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(1));
            }
            Err(error) => return Err(error),
        }
    }
}

fn serve(socket: TcpStream, tls: ServerConnection, reply: Reply) -> io::Result<String> {
    let timeout = Some(Duration::from_secs(2));
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(timeout)?;
    socket.set_write_timeout(timeout)?;
    let mut stream = StreamOwned::new(tls, socket);
    let mut request = Vec::new();
    loop {
        let mut bytes = [0; 1024];
        let len = stream.read(&mut bytes)?;
        request.extend_from_slice(&bytes[..len]);
        if request.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if len == 0 || request.len() > 4096 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
    }
    let request = String::from_utf8(request).map_err(|_| io::ErrorKind::InvalidData)?;
    // When the client deliberately rejects a response before EOF, closing the
    // connection may interrupt this write. The received request still stands.
    let _ = stream.write_all(&reply.wire).and_then(|()| stream.flush());
    thread::sleep(reply.stall_after_write);
    stream.conn.send_close_notify();
    let _ = stream.flush();
    Ok(request)
}

fn loopback(address: SocketAddr) -> ureq::AgentBuilder {
    // Keeping original host names in the request and SNI tests the actual TLS
    // hostname check. No fixture request can leave loopback.
    https_builder().resolver(move |host: &str| {
        assert!(matches!(
            host,
            "catalog.test:443"
                | "wrong.test:443"
                | "github.com:443"
                | "release-assets.githubusercontent.com:443"
        ));
        Ok(vec![address])
    })
}

fn trusted(address: SocketAddr) -> ureq::AgentBuilder {
    let mut roots = RootCertStore::empty();
    roots.add(hex::decode(CA).unwrap().into()).unwrap();
    let config =
        ClientConfig::builder_with_provider(rustls::crypto::ring::default_provider().into())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
    loopback(address).tls_config(Arc::new(config))
}

#[test]
fn conditional_get_sends_only_address_identity_and_matching_etag_over_tls() {
    let (address, replies) = server([
        "HTTP/1.1 200 OK\r\nETag: W/\"revision-1\"\r\nContent-Length: 2\r\n\r\n{}".into(),
        "HTTP/1.1 304 Not Modified\r\n\r\n".into(),
    ]);
    let transport = HttpsTransport(trusted(address).build());
    let source = IndexUrl::parse("https://catalog.test/index.json?edition=stable").unwrap();
    let first = fetch_index(&transport, &source, None).unwrap();
    let IndexResponse::Modified { bytes, etag } = first else {
        panic!("expected index bytes");
    };
    assert_eq!(bytes, b"{}");
    assert_eq!(etag.as_deref(), Some(r#"W/"revision-1""#));
    assert_eq!(
        fetch_index(&transport, &source, etag.as_deref()).unwrap(),
        IndexResponse::NotModified
    );

    let requests = replies.join().unwrap();
    for (number, request) in requests.into_iter().enumerate() {
        let request = request.unwrap();
        let (headers, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(body.is_empty());
        let mut lines = headers.split("\r\n");
        assert_eq!(
            lines.next(),
            Some("GET /index.json?edition=stable HTTP/1.1")
        );
        let headers: std::collections::BTreeMap<_, _> = lines
            .map(|line| {
                let (name, value) = line.split_once(':').unwrap();
                (name.to_ascii_lowercase(), value.trim())
            })
            .collect();
        assert_eq!(headers.get("host"), Some(&"catalog.test"));
        assert_eq!(headers.get("accept-encoding"), Some(&"identity"));
        assert_eq!(
            headers.get("if-none-match"),
            (number == 1).then_some(&r#"W/"revision-1""#)
        );
        assert!(headers.keys().all(|name| matches!(
            name.as_str(),
            "host" | "accept" | "accept-encoding" | "if-none-match" | "user-agent"
        )));
    }
}

#[test]
fn tls_rejects_an_untrusted_chain_and_a_trusted_wrong_hostname_before_get() {
    for (host, trust) in [("catalog.test", false), ("wrong.test", true)] {
        let (address, replies) = server(["HTTP/1.1 200 OK\r\n\r\n".into()]);
        let builder = if trust {
            trusted(address)
        } else {
            loopback(address)
        };
        let transport = HttpsTransport(builder.build());
        let url = IndexUrl::parse(&format!("https://{host}/index.json")).unwrap();
        assert_eq!(
            fetch_index(&transport, &url, None).unwrap_err(),
            ProtocolError::Certificate
        );
        assert!(replies.join().unwrap().remove(0).is_err());
    }
}

#[test]
fn fixed_release_redirect_uses_the_cdn_once_over_real_tls() {
    let (address, replies) = server([
        concat!(
            "HTTP/1.1 302 Found\r\n",
            "Location: https://release-assets.githubusercontent.com/obj?signature=test\r\n",
            "Content-Length: 0\r\n\r\n"
        )
        .into(),
        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ntest".into(),
    ]);
    let transport = HttpsTransport(trusted(address).build());
    let index = IndexUrl::parse("https://catalog.test/index.json?edition=test").unwrap();
    let artifact = Artifact::parse(
        "https://github.com/Test/Repo/releases/download/v1.0/example.rgp",
        &index,
        &"0".repeat(64),
        PackageFormat::Zip,
    )
    .unwrap();
    let mut bytes = Vec::new();
    assert_eq!(stream_artifact(&transport, &artifact, 4, &mut bytes), Ok(4));
    assert_eq!(bytes, b"test");
    let requests = replies.join().unwrap();
    assert!(
        requests[0]
            .as_ref()
            .unwrap()
            .starts_with("GET /Test/Repo/releases/download/v1.0/example.rgp HTTP/1.1\r\n")
    );
    let cdn = requests[1].as_ref().unwrap();
    assert!(cdn.starts_with("GET /obj?signature=test HTTP/1.1\r\n"));
    let normalized = cdn.to_ascii_lowercase();
    assert!(normalized.contains("\r\nhost: release-assets.githubusercontent.com\r\n"));
    assert!(normalized.contains("\r\naccept-encoding: identity\r\n"));
    for unexpected in ["if-none-match", "authorization", "cookie", "edition=test"] {
        assert!(!normalized.contains(unexpected));
    }
}

#[test]
fn chunked_bodies_still_have_byte_limits_and_stalled_bodies_time_out() {
    let over = MAX_INDEX_BYTES + 1;
    let chunked = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{over:x}\r\n{}\r\n0\r\n\r\n",
        "x".repeat(over)
    );
    let (address, replies) = server([
        chunked.as_str().into(),
        "HTTP/1.1 200 OK\r\nContent-Encoding: identity\r\nContent-Encoding: gzip\r\nContent-Length: 0\r\n\r\n".into(),
        Reply {
            wire: b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{".to_vec(),
            stall_after_write: Duration::from_secs(1),
        },
    ]);
    let url = IndexUrl::parse("https://catalog.test/index.json").unwrap();
    let transport = HttpsTransport(trusted(address).build());
    assert_eq!(
        fetch_index(&transport, &url, None).unwrap_err(),
        ProtocolError::IndexTooLarge
    );
    assert_eq!(
        fetch_index(&transport, &url, None).unwrap_err(),
        ProtocolError::InvalidContentEncoding
    );
    let transport = HttpsTransport(trusted(address).timeout(Duration::from_millis(250)).build());
    assert_eq!(
        fetch_index(&transport, &url, None).unwrap_err(),
        ProtocolError::Timeout
    );
    assert!(replies.join().unwrap().iter().all(Result::is_ok));
}
