//! Finding the phones (PROTOCOL.md 1): `_otsvet._tcp` browsed over mDNS, this computer's `_otsvet-pc._tcp` announced
//! with its back channel's port, and every phone found kept with its last address (`known.json`), so that a paired
//! phone is reached when mDNS is quiet too.

use std::{collections::HashMap, net::IpAddr, path::Path};

use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use serde_json::{json, Value};

use crate::{Receiver, Shared};

const KNOWN: &str = "known.json";

/// Whether an address is one a phone on the LAN can be at: IPv4 that is not a loopback nor link-local, or a
/// non-link-local IPv6. A VPN's addresses are left to the system's routes, which the interface pin then refuses.
fn usable(a: &IpAddr) -> bool {
    match a {
        IpAddr::V4(v) => !v.is_loopback() && !v.is_link_local() && !v.is_unspecified(),
        IpAddr::V6(v) => !v.is_loopback() && (v.segments()[0] & 0xffc0) != 0xfe80 && !v.is_unspecified(),
    }
}

/// The address to try first: IPv4 before IPv6, then in order.
fn order(mut all: Vec<IpAddr>) -> Vec<String> {
    all.retain(usable);
    all.sort_by_key(|a| (a.is_ipv6(), *a));
    all.iter().map(|a| a.to_string()).collect()
}

fn known_of(dir: &Path) -> HashMap<String, Value> {
    std::fs::read_to_string(dir.join(KNOWN))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn keep(dir: &Path, id: &str, r: &Receiver) {
    let mut all = known_of(dir);
    all.insert(
        id.into(),
        json!({"name": r.name, "model": r.model, "address": r.address, "port": r.tls_port}),
    );
    if let Ok(s) = serde_json::to_string_pretty(&all) {
        let tmp = dir.join(format!("{KNOWN}.new"));
        if std::fs::write(&tmp, s).is_ok() {
            let _ = std::fs::rename(tmp, dir.join(KNOWN));
        }
    }
}

pub fn forget(dir: &Path, id: &str) {
    let mut all = known_of(dir);
    if all.remove(id).is_some() {
        if let Ok(s) = serde_json::to_string_pretty(&all) {
            let _ = std::fs::write(dir.join(KNOWN), s);
        }
    }
}

/// The phones kept from before, as found: the calls look at the paired ones among them.
pub async fn load_known(st: &Shared, dir: &Path) {
    let mut s = st.lock().await;
    for (id, v) in known_of(dir) {
        let (Some(address), Some(port)) = (v["address"].as_str(), v["port"].as_u64()) else {
            continue;
        };
        s.found.entry(id).or_insert(Receiver {
            name: v["name"].as_str().unwrap_or("Phone").into(),
            model: v["model"].as_str().unwrap_or_default().into(),
            address: address.into(),
            others: Vec::new(),
            ifname: String::new(),
            tls_port: port as u16,
        });
    }
}

/// A phone found or typed in: listed, kept, told.
pub async fn found(st: &Shared, conn: &zbus::Connection, id: &str, r: Receiver) {
    let changed = {
        let mut s = st.lock().await;
        let was = s.found.get(id).map(|o| (o.name.clone(), o.address.clone(), o.tls_port));
        let now = (r.name.clone(), r.address.clone(), r.tls_port);
        s.found.insert(id.into(), r.clone());
        was != Some(now)
    };
    if let Ok(dir) = crate::config_dir() {
        keep(&dir, id, &r);
    }
    if changed {
        crate::api::phones_changed(conn).await;
    }
}

/// Browses for phones and announces this computer, for as long as otsvetd runs. Without mDNS (no multicast here)
/// it says so once; phones typed in and kept still work.
pub fn start(st: Shared, conn: zbus::Connection, id: &str, host: &str, back_port: u16) {
    let daemon = match ServiceDaemon::new() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("[otsvetd] no mDNS ({e}): phones are found only by their address (otsvetctl add)");
            return;
        }
    };
    let instance = format!("{host} {}", &id[..id.len().min(8)]);
    let props = [("v", "1"), ("id", id), ("name", host)];
    let me = ServiceInfo::new(
        &format!("{}.local.", otsvet_proto::COMPUTER_TYPE),
        &instance,
        &format!("{}.local.", host.replace(' ', "-")),
        "",
        back_port,
        &props[..],
    )
    .map(|i| i.enable_addr_auto());
    match me {
        Ok(info) => {
            if let Err(e) = daemon.register(info) {
                eprintln!("[otsvetd] this computer is not announced over mDNS ({e})");
            }
        }
        Err(e) => eprintln!("[otsvetd] this computer is not announced over mDNS ({e})"),
    }
    let rx = match daemon.browse(&format!("{}.local.", otsvet_proto::PHONE_TYPE)) {
        Ok(rx) => rx,
        Err(e) => {
            eprintln!("[otsvetd] phones are not looked for over mDNS ({e})");
            return;
        }
    };
    let own = id.to_string();
    tokio::spawn(async move {
        // The daemon lives as long as the browse.
        let _daemon = daemon;
        while let Ok(ev) = rx.recv_async().await {
            let ServiceEvent::ServiceResolved(info) = ev else { continue };
            let Some(pid) = info.get_property_val_str("id").map(String::from) else { continue };
            if pid == own {
                continue;
            }
            let addrs = order(info.get_addresses().iter().copied().collect());
            let Some(first) = addrs.first().cloned() else { continue };
            let r = Receiver {
                name: info.get_property_val_str("name").unwrap_or("Phone").to_string(),
                model: info.get_property_val_str("model").unwrap_or_default().to_string(),
                address: first,
                others: addrs[1..].to_vec(),
                ifname: String::new(),
                tls_port: info.get_port(),
            };
            found(&st, &conn, &pid, r).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_first_and_never_loopback_nor_link_local() {
        let all = vec![
            "fe80::1".parse().unwrap(),
            "2001:db8::5".parse().unwrap(),
            "127.0.0.1".parse().unwrap(),
            "169.254.3.3".parse().unwrap(),
            "192.168.5.20".parse().unwrap(),
        ];
        assert_eq!(order(all), vec!["192.168.5.20", "2001:db8::5"]);
    }

    #[test]
    fn a_phone_is_kept_and_forgotten() {
        let dir = std::env::temp_dir().join(format!("otsvet-known-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let r = Receiver { name: "Pixel".into(), address: "192.168.5.20".into(), tls_port: 47820, ..Default::default() };
        keep(&dir, "p1", &r);
        assert_eq!(known_of(&dir)["p1"]["port"], 47820);
        forget(&dir, "p1");
        assert!(known_of(&dir).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
