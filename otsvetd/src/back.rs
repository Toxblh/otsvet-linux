//! The back channel (PROTOCOL.md 4): the phone speaks first only here, to tell a computer it holds no connection to
//! that its calls setting changed. TLS, each side checking the other's pin; one line, then closed. Anything else is
//! answered `unknown`.

use std::{path::PathBuf, sync::Arc, time::Duration};

use serde_json::json;
use tokio::{io::BufReader, net::TcpListener};

use crate::pair;

/// At most this many connections at once, each with 5 s for the handshake and its line.
const AT_ONCE: usize = 16;
const WITHIN: Duration = Duration::from_secs(5);

/// Listens on all interfaces at the protocol's port, else any free one; the port, for the mDNS announcement.
pub async fn serve(me: Arc<pair::Identity>, dir: PathBuf) -> u16 {
    let listener = match TcpListener::bind(("::", otsvet_proto::BACK_PORT)).await {
        Ok(l) => l,
        Err(_) => match TcpListener::bind(("::", 0)).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[otsvetd] no back channel ({e}): a phone's changed setting is seen at the next look");
                return 0;
            }
        },
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let acceptor = match me.acceptor() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("[otsvetd] no back channel ({e})");
            return 0;
        }
    };
    let slots = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else { continue };
            let Ok(slot) = slots.clone().try_acquire_owned() else { continue };
            let (acceptor, dir) = (acceptor.clone(), dir.clone());
            tokio::spawn(async move {
                let _slot = slot;
                let _ = tokio::time::timeout(WITHIN, one(acceptor, stream, &dir)).await;
            });
        }
    });
    port
}

async fn one(acceptor: tokio_rustls::TlsAcceptor, stream: tokio::net::TcpStream, dir: &std::path::Path) {
    let Ok(tls) = acceptor.accept(stream).await else { return };
    let fp = pair::client_fp(tls.get_ref().1);
    let (rd, mut wr) = tokio::io::split(tls);
    let mut rd = BufReader::new(rd);
    let Ok(Some(v)) = crate::read_msg(&mut rd).await else { return };
    let id = v["id"].as_str().unwrap_or_default();
    // Only from the phone pinned under the id it names: anyone else learns nothing.
    let pinned = pair::pinned_fp(dir, id);
    if v["t"] != "calls_setup" || id.is_empty() || pinned.is_none() || pinned != fp {
        let _ = crate::send(&mut wr, &json!({"t": "error", "code": "unknown"})).await;
        return;
    }
    eprintln!("[otsvetd] a phone said its calls setting changed: connecting to it");
    crate::calls::setup_told(id);
}
