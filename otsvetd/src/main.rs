//! otsvetd: a phone on this computer (PROTOCOL.md). It finds the phones that run Otsvet (`_otsvet._tcp`), pairs with
//! one by the code it shows, and keeps a quiet connection to each paired phone for its calls (calls/): the ringing,
//! the card, answer and dial over the computer's Bluetooth hands-free, the copy of the contacts. On D-Bus:
//! `dev.otsvet.Otsvet1` (the phones, pairing; api.rs) and `dev.otsvet.Calls1` (calls/mod.rs).

/// Every line otsvetd says goes to the journal and is kept (log.rs).
macro_rules! eprintln {
    ($($t:tt)*) => { $crate::log::line(format!($($t)*)) };
}

mod api;
mod back;
mod calls;
mod discovery;
mod log;
mod pair;

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use otsvet_proto as p;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpSocket,
    time::timeout,
};

/// How long the TLS handshake and the welcome may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

/// A phone found: by mDNS, at an address typed in, or kept from the last time.
#[derive(Clone, Debug, Default)]
pub struct Receiver {
    pub name: String,
    pub model: String,
    pub address: String,
    pub others: Vec<String>,
    /// The interface it was found on; empty: any.
    pub ifname: String,
    pub tls_port: u16,
}

/// What otsvetd knows now.
#[derive(Default)]
pub struct State {
    /// The phones found, by id.
    pub found: HashMap<String, Receiver>,
    /// Pairings going on: the code typed goes in here (api.rs).
    pub codes: HashMap<String, tokio::sync::mpsc::Sender<(Vec<u8>, tokio::sync::oneshot::Sender<Result<String, String>>)>>,
    /// Where each pairing stands, for PairChanged: `step` code, paired, failed (`reason`).
    pub pairing: HashMap<String, Value>,
}

pub type Shared = Arc<tokio::sync::Mutex<State>>;

pub fn tls_port_of(_: &State, r: &Receiver) -> u16 {
    r.tls_port
}

/// `~/.config/otsvet`, made readable by its user alone.
pub(crate) fn config_dir() -> io::Result<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no HOME"))?;
    let dir = base.join("otsvet");
    std::fs::create_dir_all(&dir)?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    Ok(dir)
}

/// This computer's id: a UUID made once and kept.
fn own_id(dir: &std::path::Path) -> String {
    let f = dir.join("id");
    if let Ok(s) = std::fs::read_to_string(&f) {
        if !s.trim().is_empty() {
            return s.trim().to_string();
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let _ = std::fs::write(&f, &id);
    id
}

fn host_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most buf.len() bytes into buf.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) } == 0;
    let name = ok
        .then(|| {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            String::from_utf8_lossy(&buf[..end]).into_owned()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Linux".into());
    std::fs::read_to_string("/etc/machine-info")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("PRETTY_HOSTNAME=").map(|v| v.trim_matches('"').to_string()))
        })
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
}

/// Text for a notification's body: `<`, `>` and `&` as entities.
fn markup(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

type Reader = BufReader<Box<dyn AsyncRead + Send + Unpin>>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

pub(crate) async fn read_msg<R: AsyncBufRead + Unpin>(rd: &mut R) -> io::Result<Option<Value>> {
    let mut buf = Vec::new();
    let n = (&mut *rd).take(p::MAX_LINE as u64 + 1).read_until(b'\n', &mut buf).await?;
    if n == 0 {
        return Ok(None);
    }
    p::control::parse_line(&buf)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub(crate) async fn send<W: AsyncWrite + Unpin>(wr: &mut W, v: &Value) -> io::Result<()> {
    wr.write_all(p::control::line(v).as_bytes()).await?;
    wr.flush().await
}

/// A control connection just opened: the phone's first answer to hello (welcome, pair or pair_refused), the two
/// ends, and the phone's certificate.
pub(crate) struct Opened {
    pub first: Value,
    pub rd: Reader,
    pub wr: Writer,
    #[allow(dead_code)]
    pub addrs: (IpAddr, IpAddr),
    pub receiver_fp: Option<pair::Fingerprint>,
}

/// What the computer says first (PROTOCOL.md 2). `probe`: who is there, nothing kept.
pub(crate) fn hello(id: &str, host: &str, _token: Option<&str>, probe: bool) -> Value {
    let mut h = p::control::hello(id, host, &["calls"]);
    if probe {
        h["probe"] = json!(true);
        h["want"] = json!([]);
    }
    h
}

pub(crate) async fn connect_from(
    addr: SocketAddr,
    ifname: Option<&str>,
    connect_in: Duration,
) -> io::Result<tokio::net::TcpStream> {
    let sock = if addr.is_ipv4() { TcpSocket::new_v4()? } else { TcpSocket::new_v6()? };
    if let Some(i) = ifname {
        // Pinned to the interface the phone was found on, never through a VPN's (PROTOCOL.md 1).
        let _ = sock.bind_device(Some(i.as_bytes()));
    }
    timeout(connect_in, sock.connect(addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))?
}

/// TLS and hello on a connected stream: the phone's certificate taken only if it is `pinned` (when there is one);
/// without a pin the hello asks to pair.
pub(crate) async fn open_channel(
    stream: tokio::net::TcpStream,
    hello: &Value,
    ident: Option<&pair::Identity>,
    pinned: Option<pair::Fingerprint>,
) -> io::Result<Opened> {
    stream.set_nodelay(true)?;
    let addrs = (stream.local_addr()?.ip(), stream.peer_addr()?.ip());
    let me = ident.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no identity: TLS only"))?;
    let (connector, pin) = me.connector(pinned)?;
    let name = tokio_rustls::rustls::pki_types::ServerName::IpAddress(addrs.1.into());
    let tls = timeout(HANDSHAKE_TIMEOUT, connector.connect(name, stream))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "TLS handshake timed out"))?
        .map_err(|e| {
            if e.to_string().contains(pair::PIN_MISMATCH) {
                io::Error::new(io::ErrorKind::PermissionDenied, pair::PIN_MISMATCH)
            } else {
                e
            }
        })?;
    let fp = *pin.seen.lock().unwrap();
    let (rd, wr) = tokio::io::split(tls);
    let mut rd: Reader = BufReader::new(Box::new(rd));
    let mut wr: Writer = Box::new(wr);
    let mut hello = hello.clone();
    hello["v"] = json!(p::VERSION);
    // A probe asks who is there and pairs nothing (PROTOCOL.md 2).
    if pinned.is_none() && hello["probe"] != json!(true) {
        hello["pair"] = json!(true);
    }
    send(&mut wr, &hello).await?;
    let first = timeout(HANDSHAKE_TIMEOUT, read_msg(&mut rd))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no welcome"))??
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "closed before welcome"))?;
    Ok(Opened { first, rd, wr, addrs, receiver_fp: fp })
}

/// Who answers at `addr`, over TLS with this computer's certificate and the phone's pin: the welcome of a probe
/// hello, then bye.
pub(crate) async fn probe_over(
    addr: SocketAddr,
    ifname: Option<&str>,
    tls: Option<(&pair::Identity, pair::Fingerprint)>,
    id: &str,
    host: &str,
    connect_in: Duration,
) -> io::Result<Value> {
    let (me, pin) = tls.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "TLS only"))?;
    let mut o = timeout(connect_in + HANDSHAKE_TIMEOUT, async {
        let stream = connect_from(addr, ifname, connect_in).await?;
        open_channel(stream, &hello(id, host, None, true), Some(me), Some(pin)).await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no welcome"))??;
    let _ = send(&mut o.wr, &json!({"t": "bye"})).await;
    Ok(o.first)
}

#[tokio::main]
async fn main() {
    // Error reports (crash.rs in otsvet-proto): only in a build given OTSVET_DSN, off with `otsvetctl reports off`.
    otsvet_proto::crash::tee_stderr();
    otsvet_proto::crash::install("otsvetd", env!("CARGO_PKG_VERSION"));
    std::thread::spawn(|| {
        otsvet_proto::crash::desktop_context();
        otsvet_proto::crash::set_context("gstreamer", &gstreamer::version_string());
    });
    let dir = match config_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("[otsvetd] no config directory: {e}");
            std::process::exit(1);
        }
    };
    let id = own_id(&dir);
    let host = host_name();
    let ident = match pair::Identity::load(&dir) {
        Ok(i) => Arc::new(i),
        Err(e) => {
            eprintln!("[otsvetd] no certificate: {e}");
            std::process::exit(1);
        }
    };
    let st: Shared = Arc::default();
    discovery::load_known(&st, &dir).await;
    let conn = match zbus::Connection::session().await {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[otsvetd] no session bus: {e}");
            std::process::exit(1);
        }
    };
    let api = api::Api::new(st.clone(), ident.clone(), &id, &host, conn.clone());
    if let Err(e) = conn.object_server().at(p::DBUS_PATH, api).await {
        eprintln!("[otsvetd] no {} on D-Bus: {e}", p::DBUS_PATH);
    }
    calls::start(st.clone(), &conn, Some(ident.clone()), &id, &host).await;
    if let Err(e) = conn.request_name(p::DBUS_NAME).await {
        eprintln!("[otsvetd] another otsvetd runs ({e})");
        std::process::exit(1);
    }
    if let Ok(system) = zbus::Connection::system().await {
        calls::set_system(&system);
    }
    let port = back::serve(ident.clone(), dir.clone()).await;
    discovery::start(st.clone(), conn.clone(), &id, &host, port);
    eprintln!("[otsvetd] {} as {host}, back channel on {port}", p::APP);
    let _ = tokio::signal::ctrl_c().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A phone made of Rust for the pairing tests: its own certificate, any client certificate let through and
    /// remembered, and a script for what it says after the hello.
    pub(crate) mod tv {
        use super::*;
        use tokio_rustls::rustls::{
            self,
            client::danger::HandshakeSignatureValid,
            pki_types::{CertificateDer, PrivateKeyDer, UnixTime},
            server::danger::{ClientCertVerified, ClientCertVerifier},
            DigitallySignedStruct, DistinguishedName, SignatureScheme,
        };

        #[derive(Debug)]
        pub struct AnyClient(std::sync::Mutex<Option<pair::Fingerprint>>);

        fn algs() -> rustls::crypto::WebPkiSupportedAlgorithms {
            rustls::crypto::ring::default_provider().signature_verification_algorithms
        }

        impl ClientCertVerifier for AnyClient {
            fn root_hint_subjects(&self) -> &[DistinguishedName] {
                &[]
            }
            fn verify_client_cert(
                &self,
                end_entity: &CertificateDer<'_>,
                _: &[CertificateDer<'_>],
                _: UnixTime,
            ) -> Result<ClientCertVerified, rustls::Error> {
                *self.0.lock().unwrap() = Some(pair::fingerprint(end_entity));
                Ok(ClientCertVerified::assertion())
            }
            fn verify_tls12_signature(
                &self,
                m: &[u8],
                c: &CertificateDer<'_>,
                d: &DigitallySignedStruct,
            ) -> Result<HandshakeSignatureValid, rustls::Error> {
                rustls::crypto::verify_tls12_signature(m, c, d, &algs())
            }
            fn verify_tls13_signature(
                &self,
                m: &[u8],
                c: &CertificateDer<'_>,
                d: &DigitallySignedStruct,
            ) -> Result<HandshakeSignatureValid, rustls::Error> {
                rustls::crypto::verify_tls13_signature(m, c, d, &algs())
            }
            fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
                algs().supported_schemes()
            }
        }

        pub struct Tv {
            pub fp: pair::Fingerprint,
            config: Arc<rustls::ServerConfig>,
            client: Arc<AnyClient>,
        }

        impl Tv {
            pub fn new() -> Tv {
                let key = rcgen::KeyPair::generate().unwrap();
                let cert = rcgen::CertificateParams::new(Vec::<String>::new())
                    .unwrap()
                    .self_signed(&key)
                    .unwrap();
                let client = Arc::new(AnyClient(std::sync::Mutex::new(None)));
                let config = rustls::ServerConfig::builder_with_provider(
                    rustls::crypto::ring::default_provider().into(),
                )
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_client_cert_verifier(client.clone())
                .with_single_cert(
                    vec![cert.der().clone()],
                    PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
                )
                .unwrap();
                Tv {
                    fp: pair::fingerprint(cert.der()),
                    config: Arc::new(config),
                    client,
                }
            }

            /// Accepts one computer; after its hello runs `script` with the hello, the two ends and the sender's
            /// fingerprint.
            pub async fn serve<F, Fut>(&self, script: F) -> std::net::SocketAddr
            where
                F: FnOnce(Value, Reader, Writer, pair::Fingerprint) -> Fut + Send + 'static,
                Fut: std::future::Future<Output = ()> + Send,
            {
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = l.local_addr().unwrap();
                let acceptor = tokio_rustls::TlsAcceptor::from(self.config.clone());
                let client = self.client.clone();
                tokio::spawn(async move {
                    let (s, _) = l.accept().await.unwrap();
                    let Ok(tls) = acceptor.accept(s).await else {
                        return; // the sender refused our certificate
                    };
                    let (rd, wr) = tokio::io::split(tls);
                    let mut rd: Reader = BufReader::new(Box::new(rd));
                    let wr: Writer = Box::new(wr);
                    let hello = read_msg(&mut rd).await.unwrap().unwrap();
                    let fp = client.0.lock().unwrap().unwrap();
                    script(hello, rd, wr, fp).await;
                });
                addr
            }

            /// As `serve`, for every sender that comes: `script` runs for each.
            pub async fn serve_each<F, Fut>(&self, script: F) -> std::net::SocketAddr
            where
                F: Fn(Value, Reader, Writer, pair::Fingerprint) -> Fut + Send + Sync + 'static,
                Fut: std::future::Future<Output = ()> + Send + 'static,
            {
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = l.local_addr().unwrap();
                let acceptor = tokio_rustls::TlsAcceptor::from(self.config.clone());
                let client = self.client.clone();
                let script = Arc::new(script);
                tokio::spawn(async move {
                    while let Ok((s, _)) = l.accept().await {
                        let Ok(tls) = acceptor.accept(s).await else {
                            continue;
                        };
                        let (rd, wr) = tokio::io::split(tls);
                        let mut rd: Reader = BufReader::new(Box::new(rd));
                        let wr: Writer = Box::new(wr);
                        let Ok(Some(hello)) = read_msg(&mut rd).await else {
                            continue;
                        };
                        let fp = client.0.lock().unwrap().unwrap();
                        let script = script.clone();
                        tokio::spawn(async move { script(hello, rd, wr, fp).await });
                    }
                });
                addr
            }
        }
    }
}
