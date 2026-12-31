//! `dev.otsvet.Otsvet1` at `/dev/otsvet/Otsvet1`: the phones found, adding one by its address, pairing by the code
//! it shows (PROTOCOL.md 3), forgetting. The calls are `dev.otsvet.Calls1` (calls/mod.rs).

use std::{net::SocketAddr, sync::Arc, time::Duration};

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use zbus::{fdo, interface, object_server::SignalEmitter, Connection};

use crate::{pair, Receiver, Shared};

pub struct Api {
    st: Shared,
    me: Arc<pair::Identity>,
    id: String,
    host: String,
    conn: Connection,
}

impl Api {
    pub fn new(st: Shared, me: Arc<pair::Identity>, id: &str, host: &str, conn: Connection) -> Api {
        Api { st, me, id: id.into(), host: host.into(), conn }
    }
}

impl Api {
    /// Pairing, up to the code the phone shows; a failure as its code and words.
    async fn begin(&self, id: &str) -> Result<Value, (&'static str, String)> {
        let (r, going) = {
            let st = self.st.lock().await;
            let r = st.found.get(id).cloned().ok_or_else(|| ("unknown", format!("no such phone: {id}")))?;
            (r, st.codes.contains_key(id).then(|| st.pairing.get(id).cloned()).flatten())
        };
        // The phone shows its code already.
        if let Some(state) = going {
            return Ok(state);
        }
        let broken = |e: std::io::Error| ("broken", e.to_string());
        let dir = crate::config_dir().map_err(broken)?;
        // A pin kept here is no proof that the phone still knows this computer: it is asked, and one that has
        // forgotten it answers with a new pairing.
        let pinned = pair::pinned_fp(&dir, id);
        let unreachable = |e: String| ("unreachable", format!("{} ({}): {e}", r.name, r.address));
        let a = SocketAddr::new(r.address.parse().map_err(|_| unreachable("not an address".into()))?, r.tls_port);
        let ifname = Some(r.ifname.as_str()).filter(|i| !i.is_empty());
        let stream = crate::connect_from(a, ifname, Duration::from_secs(5)).await.map_err(|e| unreachable(e.to_string()))?;
        let mut o = crate::open_channel(stream, &crate::hello(&self.id, &self.host, None, false), Some(&self.me), pinned)
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::PermissionDenied => (
                    "changed",
                    format!("{} is not the phone that was paired here (its key is another): forget it, then pair again", r.name),
                ),
                _ => unreachable(e.to_string()),
            })?;
        match o.first["t"].as_str().unwrap_or("") {
            "pair" => {}
            "pair_refused" => {
                let f = pair::refused(&o.first);
                return Err((pair::code(&f), pair::explain(&f, &r.name)));
            }
            "welcome" if pinned.is_some() => {
                let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
                let state = json!({"step": "paired", "name": r.name});
                self.st.lock().await.pairing.insert(id.to_string(), state.clone());
                pair_changed(&self.conn, id, &state).await;
                return Ok(state);
            }
            "welcome" => {
                return Err((
                    "refused",
                    format!("{} let this computer in without pairing: not trusted, nothing sent", r.name),
                ))
            }
            other => return Err(("broken", format!("{}: expected pair, got {other}", r.name))),
        }
        let theirs = o.receiver_fp.ok_or_else(|| ("broken", "no certificate from the phone".to_string()))?;
        let state = json!({"step": "code", "digits": o.first["digits"].as_u64().unwrap_or(6), "name": r.name});
        let (tx, rx) = mpsc::channel(1);
        {
            let mut st = self.st.lock().await;
            st.codes.insert(id.to_string(), tx);
            st.pairing.insert(id.to_string(), state.clone());
        }
        pair_changed(&self.conn, id, &state).await;
        tokio::spawn(pairing(self.st.clone(), self.conn.clone(), id.to_string(), r.name, o, self.me.fp, theirs, dir, rx));
        Ok(state)
    }
}

/// Tells every window that the list of phones changed.
pub async fn phones_changed(conn: &Connection) {
    if let Ok(e) = SignalEmitter::new(conn, otsvet_proto::DBUS_PATH) {
        let _ = Api::phones_changed(&e).await;
    }
}

async fn pair_changed(conn: &Connection, id: &str, state: &Value) {
    if let Ok(e) = SignalEmitter::new(conn, otsvet_proto::DBUS_PATH) {
        let _ = Api::pair_changed(&e, id, &state.to_string()).await;
    }
}

/// `host`, `host:port` or `[v6]:port`, the phone's port by default.
fn address(typed: &str) -> Result<SocketAddr, String> {
    let t = typed.trim();
    if let Ok(a) = t.parse::<SocketAddr>() {
        return Ok(a);
    }
    if let Ok(ip) = t.trim_matches(['[', ']']).parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, otsvet_proto::PHONE_PORT));
    }
    Err(format!("not an address: {t} (an IP address, with :port if not {})", otsvet_proto::PHONE_PORT))
}

fn failed(e: impl std::fmt::Display) -> fdo::Error {
    fdo::Error::Failed(e.to_string())
}

#[interface(name = "dev.otsvet.Otsvet1")]
impl Api {
    /// The phones found and kept, a JSON array of {id, name, model, address, port, paired}.
    async fn phones(&self) -> String {
        let dir = crate::config_dir().ok();
        let pinned = dir.as_deref().map(pair::pinned).unwrap_or_default();
        let st = self.st.lock().await;
        let mut rows: Vec<Value> = st
            .found
            .iter()
            .map(|(id, r)| {
                json!({"id": id, "name": r.name, "model": r.model, "address": r.address, "port": r.tls_port,
                       "paired": pinned.contains_key(id)})
            })
            .collect();
        rows.sort_by_key(|v| v["name"].as_str().unwrap_or("").to_lowercase());
        Value::Array(rows).to_string()
    }

    /// A phone at an address typed in (no mDNS on this network): asked who it is, listed. Returns its id.
    async fn add(&self, address: String) -> fdo::Result<String> {
        let a = address_of(&address)?;
        let stream = crate::connect_from(a, None, Duration::from_secs(5)).await.map_err(failed)?;
        let mut o = crate::open_channel(stream, &crate::hello(&self.id, &self.host, None, true), Some(&self.me), None)
            .await
            .map_err(failed)?;
        let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
        let w = &o.first;
        let id = w["id"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
            fdo::Error::Failed(format!("{address} is not an Otsvet phone (it said {})", w["t"]))
        })?;
        let r = Receiver {
            name: w["name"].as_str().unwrap_or("Phone").into(),
            model: w["model"].as_str().unwrap_or_default().into(),
            address: a.ip().to_string(),
            tls_port: a.port(),
            ..Default::default()
        };
        crate::discovery::found(&self.st, &self.conn, id, r).await;
        Ok(id.to_string())
    }

    /// Starts pairing with phone `id`: the phone shows a code. Returns {"step":"code","digits":6}, or
    /// {"step":"paired"} when it is paired already and the phone says so too. Then PairCode with the digits. A
    /// failure is also `Pairing`'s state, with its `code`.
    async fn pair(&self, id: String) -> fdo::Result<String> {
        match self.begin(&id).await {
            Ok(state) => Ok(state.to_string()),
            Err((code, reason)) => {
                eprintln!("[otsvetd] pairing with a phone did not begin: {code}");
                let state = json!({"step": "failed", "code": code, "reason": reason});
                self.st.lock().await.pairing.insert(id.clone(), state.clone());
                pair_changed(&self.conn, &id, &state).await;
                Err(match code {
                    "unknown" => fdo::Error::InvalidArgs(reason),
                    "unreachable" | "broken" => fdo::Error::Failed(reason),
                    _ => fdo::Error::AccessDenied(reason),
                })
            }
        }
    }

    /// The code the phone shows, as typed. Both sides then pin each other's certificate; returns the welcome.
    async fn pair_code(&self, id: String, code: String) -> fdo::Result<String> {
        let code = pair::clean_code(&code).map_err(fdo::Error::InvalidArgs)?;
        let tx = self
            .st
            .lock()
            .await
            .codes
            .get(&id)
            .cloned()
            .ok_or_else(|| failed(format!("no pairing with {id} going on: Pair first")))?;
        let (rtx, rrx) = oneshot::channel();
        tx.send((code, rtx)).await.map_err(|_| failed("the pairing ended meanwhile"))?;
        tokio::time::timeout(Duration::from_secs(20), rrx)
            .await
            .map_err(|_| failed("the phone did not finish pairing"))?
            .map_err(|_| failed("the pairing ended meanwhile"))?
            .map_err(fdo::Error::AccessDenied)
    }

    /// Where pairing with `id` stands: {"step": "none" | "code" | "paired" | "failed", "code"?, "reason"?}.
    async fn pairing(&self, id: String) -> String {
        self.st.lock().await.pairing.get(&id).cloned().unwrap_or(json!({"step": "none"})).to_string()
    }

    /// Forgets a phone: its pin, its address, and the copy of its contacts (the calls end with the pin).
    async fn forget(&self, id: String) -> fdo::Result<()> {
        let dir = crate::config_dir().map_err(failed)?;
        let was = pair::forget(&dir, &id).map_err(failed)?;
        crate::discovery::forget(&dir, &id);
        let listed = self.st.lock().await.found.remove(&id).is_some();
        if !was && !listed {
            return Err(fdo::Error::InvalidArgs(format!("no such phone: {id}")));
        }
        phones_changed(&self.conn).await;
        Ok(())
    }

    #[zbus(signal)]
    async fn phones_changed(e: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn pair_changed(e: &SignalEmitter<'_>, id: &str, state: &str) -> zbus::Result<()>;
}

fn address_of(typed: &str) -> fdo::Result<SocketAddr> {
    address(typed).map_err(fdo::Error::InvalidArgs)
}

/// The code check once the code is typed (2 minutes for it), then the pins and the calls.
#[allow(clippy::too_many_arguments)]
async fn pairing(
    st: Shared,
    conn: Connection,
    id: String,
    name: String,
    mut o: crate::Opened,
    me: pair::Fingerprint,
    theirs: pair::Fingerprint,
    dir: std::path::PathBuf,
    mut rx: mpsc::Receiver<(Vec<u8>, oneshot::Sender<Result<String, String>>)>,
) {
    let done = match tokio::time::timeout(Duration::from_secs(120), rx.recv()).await {
        Ok(Some((code, reply))) => {
            let r = match pair::code_check(&mut o.rd, &mut o.wr, &code, &me, &theirs).await {
                Ok(()) => match pair::pin(&dir, &id, &theirs, &name) {
                    Ok(()) => {
                        let welcome = tokio::time::timeout(Duration::from_secs(5), crate::read_msg(&mut o.rd))
                            .await
                            .ok()
                            .and_then(Result::ok)
                            .flatten()
                            .unwrap_or(json!({}));
                        let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
                        crate::calls::paired(&id);
                        Ok(welcome.to_string())
                    }
                    Err(e) => Err(("broken", format!("paired, but the pin was not kept: {e}"))),
                },
                Err(f) => Err((pair::code(&f), pair::explain(&f, &name))),
            };
            let _ = reply.send(r.clone().map_err(|(_, e)| e));
            r
        }
        _ => Err(("code_timeout", format!("no code typed for {name} in time"))),
    };
    let state = match &done {
        Ok(_) => json!({"step": "paired", "name": name}),
        Err((code, e)) => json!({"step": "failed", "code": code, "reason": e, "name": name}),
    };
    eprintln!("[otsvetd] pairing with a phone: {}", state["step"].as_str().unwrap_or(""));
    {
        let mut s = st.lock().await;
        s.codes.remove(&id);
        s.pairing.insert(id.clone(), state.clone());
    }
    pair_changed(&conn, &id, &state).await;
    phones_changed(&conn).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_typed_with_or_without_its_port() {
        assert_eq!(address("192.168.5.20").unwrap().to_string(), "192.168.5.20:47820");
        assert_eq!(address("192.168.5.20:5000").unwrap().port(), 5000);
        assert_eq!(address("[2001:db8::1]:47820").unwrap().port(), 47820);
        assert_eq!(address("2001:db8::1").unwrap().port(), 47820);
        assert!(address("pixel.local").is_err());
    }
}
