//! A phone's calls on this computer (PROTOCOL.md 4r; docs/calls.md): the phone, a Luch receiver paired with this
//! computer whose person switched calls on for it, tells its calls on a quiet connection of its own (`want`
//! `calls`), and takes answer, decline, hangup, dial, tones and mute. Here they are `dev.otsvet.Calls1` on D-Bus, a
//! notification with Answer and Decline for a ringing call, and `otsvetctl call`.
//!
//! The voice is not Luch's business in the baseline: where this computer is also the phone's Bluetooth hands-free
//! (telephony.rs), answering and dialling go through that link and the phone sends the voice here (plan.rs decides);
//! where it is not, the command goes over Otsvet and the voice stays on the phone, said as "control only". voice.rs is
//! the experiment that carries the voice over Otsvet itself.
//!
//! A number and a name are shown to the person (D-Bus, the notification) and never written anywhere: every line
//! logged here says a call by `Call::log`, and an error that goes to the log is one of this file's own sentences.

pub mod bluez;
pub mod book;
pub mod btpair;
pub mod check;
pub mod level;
pub mod plan;
pub mod ring;
pub mod telephony;
pub mod voice;

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use otsvet_proto::{
    calls::{self as proto, Call, CallCmd, CallVoice, Calls, CallsBt, CallsSetup, WelcomeCalls},
    msg::Message,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use zbus::{fdo, interface, object_server::SignalEmitter, Connection};

use crate::pair;
use plan::{Hands, Step};
use telephony::Telephony;

/// The object `dev.otsvet.Calls1` is served at, on otsvetd's bus name.
pub const PATH: &str = "/dev/otsvet/Calls1";

/// How long a command waits for the phone's refusal; silence is a yes (the next `calls` says what it did).
const ANSWER: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 1500 });
/// How long the phone may take to say `ready` to `call_voice`.
const VOICE_READY: Duration = Duration::from_secs(3);
/// How long the connection may take to open, TLS and welcome included.
const OPEN_WITHIN: Duration = Duration::from_secs(5);
/// Section 3: a ping every 10 s while idle, 30 s of silence is a dead connection.
const PING: Duration = Duration::from_secs(10);
const DEAD: Duration = Duration::from_secs(30);
/// The pauses between tries to reach a phone that is listed: from 2 s, doubled, to a minute.
const RETRY_FIRST: Duration = Duration::from_secs(2);
const RETRY_MOST: Duration = Duration::from_secs(60);
/// How long the phone may take to answer `calls_setup`: at once when nobody is asked there, else its person has
/// 60 s (said by `asking`).
const SETUP_FIRST: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
const SETUP_ASKED: Duration = Duration::from_secs(if cfg!(test) { 3 } else { 70 });
/// How long the phone may take to answer `calls_bt` `check`.
const CHECK: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 3000 });
/// A phone with calls off is looked for among the receivers this often, without a connection.
const IDLE_LOOK: Duration = Duration::from_secs(30);
/// BlueZ is asked for the hands-free link at most this often per phone.
const BLUEZ_AGAIN: Duration = Duration::from_secs(60);

/// Where a phone is reached: its TLS port, the interface it was found on, and the certificate pinned for it.
#[derive(Clone)]
pub struct Target {
    pub name: String,
    pub addr: SocketAddr,
    pub ifname: Option<String>,
    pub pin: pair::Fingerprint,
}

/// What a command waits for.
enum Wait {
    /// A refusal within `ANSWER`, else it is done.
    Refusal,
    /// `call_voice`'s `ready`.
    VoiceReady,
    /// `calls_setup`'s `set` or `refused`.
    Setup,
    /// Nothing: sent, and that is all. With no message at all: only the connection is wanted (a phone with calls
    /// off said on the ask port that its setting changed).
    Sent,
}

struct Ask {
    msg: Value,
    wait: Wait,
    reply: oneshot::Sender<Result<Value, String>>,
}

/// The phone's Bluetooth address, from its BlueZ device path (`.../dev_AA_BB_...`).
fn bt_address(p: &Phone) -> Option<String> {
    p.bt_device
        .as_deref()
        .and_then(|d| d.rsplit_once("dev_"))
        .map(|(_, a)| a.to_string())
}

/// The person took a call on this computer (answered or dialled it here): its sound may come here, until it ends.
#[derive(Clone, Copy)]
struct Taken {
    at: Instant,
    /// The phone told of a live call since: with none left, it is over.
    seen: bool,
}

/// How long a call dialled here may take to be told by the phone.
const DIAL_SEEN: Duration = Duration::from_secs(10);
/// How long the phone has to send an answered call's sound by itself, before it is asked for it.
const SOUND_COMES: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 1500 });
/// How long the phone has to send the sound it was asked for (`take_sound`), and how often that is looked at.
const SOUND_WITHIN: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 5000 });
const SOUND_LOOK: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 200 });
/// How long a link made for a ringing call may take to tell of that call.
const CALL_TOLD: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 1500 });
/// BlueZ is asked to let one phone's link go at most this often: a link that comes back at once is left up, its sound
/// turned away.
const LET_GO_AGAIN: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 5 });

impl Taken {
    fn now(seen: bool) -> Option<Taken> {
        Some(Taken { at: Instant::now(), seen })
    }

    /// Whether it still stands: `live`, the phone has a call that has not ended.
    fn after(self, live: bool) -> Option<Taken> {
        if live {
            return Some(Taken { seen: true, ..self });
        }
        (!self.seen && self.at.elapsed() < DIAL_SEEN).then_some(self)
    }
}

struct Phone {
    name: String,
    caps: WelcomeCalls,
    calls: Vec<Call>,
    muted: bool,
    /// Muted on this computer (the stream sent to the phone), until the calls end.
    muted_here: bool,
    connected: bool,
    cmd: mpsc::Sender<Ask>,
    /// The call whose voice runs over Otsvet, and its streams.
    voice: Option<(String, voice::Session)>,
    /// Calls answered or dialled through the hands-free link here.
    hfp: HashSet<String>,
    /// A call taken on this computer: only then does its sound come here (`settle`).
    taken: Option<Taken>,
    /// When BlueZ was last asked to connect the hands-free link, and what came of it.
    bluez: Option<(Instant, String)>,
    /// Where the phone's `calls_bt` lines go while a pairing or a check listens.
    bt: Option<mpsc::Sender<Value>>,
    /// A Bluetooth pairing over Otsvet runs.
    pairing: bool,
    /// Where that pairing is, for a window: `{step, passkey?}` (btpair::Progress).
    step: Option<Value>,
    /// BlueZ has the phone's bond and the phone says it has not: nothing is connected (the phone would ask its person
    /// to pair, and nobody answers here) until they pair again.
    forgotten: bool,
    /// A pairing or a voice check needs the hands-free link up though no call is taken here: how many.
    hold: u32,
    /// The phone's device in BlueZ, paired: once a pairing, a check or a look found it.
    bt_device: Option<String>,
    /// The last voice check's report.
    check: Option<Value>,
    /// Pairing was offered in a notification since otsvetd started.
    offered: bool,
}

/// The phone's word of calls as kept here: outside `voice` nothing of Bluetooth or of the voice is its business.
fn tamed(mut caps: WelcomeCalls) -> WelcomeCalls {
    if caps.mode() != proto::VOICE {
        caps.bt_name = None;
        caps.voice = None;
    }
    caps
}

/// The next thing to send: the one the connection was opened for, then what comes.
async fn next_ask(first: &mut Option<Ask>, rx: &mut mpsc::Receiver<Ask>) -> Option<Ask> {
    match first.take() {
        Some(a) => Some(a),
        None => rx.recv().await,
    }
}

struct Inner {
    phones: Mutex<BTreeMap<String, Phone>>,
    hands: Mutex<Hands>,
    /// One `settle` at a time.
    settling: tokio::sync::Mutex<()>,
    /// The phones whose calls may be taken here and their Bluetooth names, kept over restarts: their links are let go
    /// also while the phone is not on this network.
    known: Mutex<BTreeMap<String, String>>,
    /// When BlueZ was last asked to let a device's link go.
    let_go: Mutex<HashMap<String, Instant>>,
    me: Option<Arc<pair::Identity>>,
    sender_id: String,
    host: String,
    /// otsvetd's state, where the phones are found; None in tests, which give `targets`.
    st: Option<crate::Shared>,
    targets: Mutex<HashMap<String, Target>>,
    dbus: Mutex<Option<Connection>>,
    system: Mutex<Option<Connection>>,
    telephony: Mutex<Option<Telephony>>,
    voice_on: AtomicBool,
    /// Where the copies of phones' contacts are kept (book.rs); a directory of its own in tests.
    book_dir: Option<std::path::PathBuf>,
    /// Per phone, the loudness keeping of its call's voice (level.rs) while a call is up: dropped, it stops.
    levels: Mutex<HashMap<String, oneshot::Sender<()>>>,
    /// Per phone, its ringing here (ring.rs) while a call rings in: dropped, it stops.
    rings: Mutex<HashMap<String, oneshot::Sender<()>>>,
    /// The tests' microphone and speaker in place of the real ones.
    pipes: Mutex<Option<voice::MakePipes>>,
    /// Ringing calls' notifications: (phone, call) -> the notification's id.
    notes: Mutex<HashMap<(String, String), u32>>,
    /// Receivers asked whether they are phones with calls, since they were last listed.
    probed: Mutex<HashSet<String>>,
    /// The notifications that offer Bluetooth pairing: the notification's id -> the phone.
    offers: Mutex<HashMap<u32, String>>,
    /// The tests' `pw-dump` in place of the real one.
    pw_dump: Mutex<Option<Result<Value, String>>>,
}

/// Every phone's calls, and what is done with them.
#[derive(Clone)]
pub struct Hub(Arc<Inner>);

static HUB: OnceLock<Hub> = OnceLock::new();

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// When each call (`phone/call`) was first seen talking, Unix ms.
static SINCE: std::sync::LazyLock<Mutex<HashMap<String, u64>>> = std::sync::LazyLock::new(Mutex::default);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Where the choice of the experimental voice is kept.
fn voice_file() -> Option<std::path::PathBuf> {
    crate::config_dir().ok().map(|d| d.join("call-voice"))
}

/// Where the phones of `Inner::known` are kept: a line each, the id, a tab, the Bluetooth name.
fn known_file() -> Option<std::path::PathBuf> {
    crate::config_dir().ok().map(|d| d.join("call-phones"))
}

fn known_read(s: &str) -> BTreeMap<String, String> {
    s.lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(id, name)| !id.is_empty() && !name.trim().is_empty())
        .map(|(id, name)| (id.to_string(), name.trim().to_string()))
        .collect()
}

/// Starts calls in otsvetd: `dev.otsvet.Calls1` at `PATH` on `conn`, the notifications' buttons, and the watch for
/// phones among the receivers.
pub async fn start(
    st: crate::Shared,
    conn: &Connection,
    me: Option<Arc<pair::Identity>>,
    sender_id: &str,
    host: &str,
) {
    let voice_on = std::env::var("OTSVET_CALL_VOICE").is_ok_and(|v| v == "otsvet")
        || voice_file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .is_some_and(|s| s.trim() == "otsvet");
    let hub = Hub::new(me, sender_id, host, Some(st));
    hub.0.voice_on.store(voice_on, Ordering::Relaxed);
    otsvet_proto::crash::set_context("voice_over_net", if voice_on { "on" } else { "off" });
    if let Some(s) = known_file().and_then(|f| std::fs::read_to_string(f).ok()) {
        // Only those still paired with.
        let paired = |id: &String| {
            crate::config_dir().is_ok_and(|d| pair::pinned_fp(&d, id).is_some())
        };
        *lock(&hub.0.known) = known_read(&s).into_iter().filter(|(id, _)| paired(id)).collect();
    }
    *lock(&hub.0.dbus) = Some(conn.clone());
    if let Err(e) = conn.object_server().at(PATH, Api(hub.clone())).await {
        eprintln!("[otsvetd] calls: no {PATH} on D-Bus ({e})");
    }
    let _ = HUB.set(hub.clone());
    tokio::spawn(hub.clone().buttons(conn.clone()));
    tokio::spawn(hub.clone().links(conn.clone()));
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            hub.look(false).await;
            // PipeWire started anew, a call dialled here that never came: put right here at the latest.
            hub.settle().await;
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    });
}

/// The system bus, once otsvetd has it: BlueZ and oFono live there.
pub fn set_system(system: &Connection) {
    if let Some(h) = HUB.get() {
        *lock(&h.0.system) = Some(system.clone());
    }
}

/// Phone `id` was paired with (again): a connection of before is made anew, for what the phone allows now.
pub fn paired(id: &str) {
    if let Some(h) = HUB.get().cloned() {
        let id = id.to_string();
        h.offer(&id);
        tokio::spawn(async move { h.renew(&id).await });
    }
}

/// The phone `id` said on the ask port (4n) that its setting for this computer changed (asks.rs checked that it is
/// the one pinned under that id): it is connected to and asked.
pub fn setup_told(id: &str) {
    if let Some(h) = HUB.get() {
        h.offer(id);
        h.wake(id);
    }
}

impl Hub {
    pub fn new(
        me: Option<Arc<pair::Identity>>,
        sender_id: &str,
        host: &str,
        st: Option<crate::Shared>,
    ) -> Hub {
        Hub(Arc::new(Inner {
            phones: Mutex::default(),
            hands: Mutex::default(),
            settling: tokio::sync::Mutex::default(),
            known: Mutex::default(),
            let_go: Mutex::default(),
            me,
            sender_id: sender_id.into(),
            host: host.into(),
            st,
            targets: Mutex::default(),
            dbus: Mutex::new(None),
            system: Mutex::new(None),
            telephony: Mutex::new(None),
            voice_on: AtomicBool::new(false),
            pipes: Mutex::new(None),
            notes: Mutex::default(),
            probed: Mutex::default(),
            offers: Mutex::default(),
            pw_dump: Mutex::new(None),
            levels: Mutex::default(),
            rings: Mutex::default(),
            book_dir: if cfg!(test) {
                static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                Some(std::env::temp_dir().join(format!(
                    "otsvet-books-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::Relaxed)
                )))
            } else {
                book::dir()
            },
        }))
    }

    /// Where phone `id` is now: listed, with a TLS port, and paired. None ends its subscription.
    async fn target(&self, id: &str) -> Option<Target> {
        let Some(st) = &self.0.st else {
            return lock(&self.0.targets).get(id).cloned();
        };
        let (name, address, ifname, port) = {
            let s = st.lock().await;
            let r = s.found.get(id)?;
            (
                r.name.clone(),
                r.address.clone(),
                r.ifname.clone(),
                crate::tls_port_of(&s, r),
            )
        };
        // Never the plain port: no TLS, no calls.
        if port == 0 {
            return None;
        }
        let pin = pair::pinned_fp(&crate::config_dir().ok()?, id)?;
        Some(Target {
            name,
            addr: SocketAddr::new(address.parse().ok()?, port),
            ifname: Some(ifname).filter(|i| !i.is_empty()),
            pin,
        })
    }

    /// Subscribes to every paired phone listed, once since it was listed (`again`: every one anew).
    async fn look(&self, again: bool) {
        let (Some(st), Some(_)) = (&self.0.st, &self.0.me) else {
            return;
        };
        let ids: Vec<String> = st.lock().await.found.keys().cloned().collect();
        {
            let mut probed = lock(&self.0.probed);
            probed.retain(|p| ids.contains(p));
            if again {
                probed.clear();
            }
        }
        if again {
            // A phone with calls off is asked anew how it stands.
            let idle: Vec<String> = lock(&self.0.phones)
                .iter()
                .filter(|(_, p)| !p.connected)
                .map(|(id, _)| id.clone())
                .collect();
            for id in idle {
                self.wake(&id);
            }
        }
        for id in ids {
            if lock(&self.0.phones).contains_key(&id) || !lock(&self.0.probed).insert(id.clone()) {
                continue;
            }
            let Some(t) = self.target(&id).await else {
                continue;
            };
            // Every paired Otsvet phone is one for calls: its session's welcome tells how it stands (a probe's
            // welcome carries no `calls`, PROTOCOL.md 2).
            let _ = t;
            self.offer(&id);
        }
    }

    /// Subscribes to phone `id`, unless that runs already.
    pub fn offer(&self, id: &str) {
        let (tx, rx) = mpsc::channel(8);
        {
            let mut phones = lock(&self.0.phones);
            if phones.contains_key(id) {
                return;
            }
            phones.insert(
                id.to_string(),
                Phone {
                    name: String::new(),
                    caps: WelcomeCalls::default(),
                    calls: Vec::new(),
                    muted: false,
                    muted_here: false,
                    connected: false,
                    cmd: tx,
                    voice: None,
                    hfp: HashSet::new(),
                    taken: None,
                    bluez: None,
                    bt: None,
                    pairing: false,
                    step: None,
                    forgotten: false,
                    hold: 0,
                    bt_device: None,
                    check: None,
                    offered: false,
                },
            );
        }
        tokio::spawn(self.clone().run(id.to_string(), rx));
    }

    /// Has a phone that holds no connection (calls off) connected to once more, to hear how it stands now.
    fn wake(&self, id: &str) {
        let tx = lock(&self.0.phones)
            .get(id)
            .filter(|p| !p.connected)
            .map(|p| p.cmd.clone());
        if let Some(tx) = tx {
            let (reply, _) = oneshot::channel();
            let _ = tx.try_send(Ask {
                msg: Value::Null,
                wait: Wait::Sent,
                reply,
            });
        }
    }

    /// Ends the connection to phone `id`, which is then made anew; one not held is looked at once.
    async fn renew(&self, id: &str) {
        if self.cmd(id, json!({"t": "bye"}), Wait::Sent).await.is_err() {
            self.wake(id);
        }
    }

    /// The phone itself (its certificate is the one pinned) says that it is not paired with this computer: the pin
    /// is no use, and kept it would only say "paired" where nothing works. Its person is told, and may pair again.
    async fn unpaired(&self, id: &str, name: &str) {
        eprintln!("[otsvetd] calls: {name} has forgotten this computer: not paired any more");
        let Some(st) = &self.0.st else { return };
        // Being paired again right now.
        if st.lock().await.codes.contains_key(id) {
            return;
        }
        if let Err(e) = crate::config_dir().and_then(|d| pair::forget(&d, id)) {
            eprintln!("[otsvetd] calls: the pairing was not removed ({})", e.kind());
            return;
        }
        self.say(
            "dialog-warning",
            &format!("{} is not paired with this computer any more", otsvet_proto::short(name)),
            "It was forgotten on the phone. Open Otsvet here to pair again.",
            &[],
        )
        .await;
        let conn = lock(&self.0.dbus).clone();
        if let Some(c) = conn {
            crate::api::phones_changed(&c).await;
        }
    }

    /// One phone's subscription, for as long as it is listed, paired and has calls on for this computer.
    async fn run(self, id: String, mut rx: mpsc::Receiver<Ask>) {
        let mut wait = RETRY_FIRST;
        let mut first: Option<Ask> = None;
        'run: while let Some(t) = self.target(&id).await {
            match self.session(&id, &t, &mut rx, first.take()).await {
                Lost::Off => break,
                Lost::Idle => {
                    // Calls are off for this computer: no connection is held. One is made for a setup, or when
                    // the phone says on the ask port that its setting changed.
                    self.dropped(&id).await;
                    self.phones_changed().await;
                    first = loop {
                        tokio::select! {
                            a = rx.recv() => match a {
                                None => break 'run,
                                Some(a) if a.msg.is_null() || matches!(a.wait, Wait::Setup) => break Some(a),
                                Some(a) => {
                                    let _ = a.reply.send(Err(OFF_HERE.into()));
                                }
                            },
                            _ = tokio::time::sleep(IDLE_LOOK) => {
                                if self.target(&id).await.is_none() {
                                    break 'run;
                                }
                            }
                        }
                    };
                    wait = RETRY_FIRST;
                    continue;
                }
                Lost::Was(up) => {
                    if up {
                        wait = RETRY_FIRST;
                    }
                }
            }
            self.dropped(&id).await;
            // Meanwhile a command has nowhere to go.
            let until = tokio::time::Instant::now() + wait;
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(until) => break,
                    Some(a) = rx.recv() => {
                        let _ = a.reply.send(Err("the phone is not connected now".into()));
                    }
                }
            }
            wait = (wait * 2).min(RETRY_MOST);
        }
        self.dropped(&id).await;
        // Its pairing is forgotten, or calls are off for this computer: so is the copy of its contacts.
        self.book_forget(&id);
        lock(&self.0.phones).remove(&id);
        lock(&self.0.probed).remove(&id);
        self.changed().await;
        self.phones_changed().await;
    }

    /// One connection to the phone, until it ends.
    async fn session(
        &self,
        id: &str,
        t: &Target,
        rx: &mut mpsc::Receiver<Ask>,
        mut first: Option<Ask>,
    ) -> Lost {
        let Some(me) = &self.0.me else {
            return Lost::Off;
        };
        let mut hello = crate::hello(&self.0.sender_id, &self.0.host, None, false);
        hello["want"] = json!(["calls"]);
        let opened = tokio::time::timeout(OPEN_WITHIN, async {
            let stream = crate::connect_from(t.addr, t.ifname.as_deref(), OPEN_WITHIN).await?;
            crate::open_channel(stream, &hello, Some(me.as_ref()), Some(t.pin)).await
        })
        .await;
        let Ok(Ok(mut o)) = opened else {
            if let Some(a) = first {
                let _ = a.reply.send(Err("the phone could not be reached".into()));
            }
            return Lost::Was(false);
        };
        let caps = match o.first["t"].as_str() {
            Some("welcome") => otsvet_proto::msg::Welcome::read(&o.first).calls,
            // It forgot the pairing: calls are not this computer's any more.
            Some("pair" | "pair_refused") => {
                drop(o);
                self.unpaired(id, &t.name).await;
                if let Some(a) = first {
                    let _ = a.reply.send(Err("the phone has forgotten this computer: pair again".into()));
                }
                return Lost::Off;
            }
            _ => return Lost::Was(false),
        };
        let Some(caps) = caps else {
            let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
            eprintln!("[otsvetd] calls: {} has them off for this computer", t.name);
            return Lost::Off;
        };
        let caps = tamed(caps);
        let mode = caps.mode().to_string();
        // A connection that was only to hear the setting has heard it.
        if first.as_ref().is_some_and(|a| a.msg.is_null()) {
            first = None;
        }
        let stay = mode != proto::OFF || first.is_some();
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.name = t.name.clone();
            p.caps = caps;
            p.connected = stay;
        }
        if !stay {
            let _ = crate::send(&mut o.wr, &json!({"t": "bye"})).await;
            eprintln!(
                "[otsvetd] calls: {} has them off for this computer (otsvetctl call setup)",
                t.name
            );
            return Lost::Idle;
        }
        eprintln!("[otsvetd] calls: subscribed to {} ({mode})", t.name);
        self.remember(id);
        self.settle().await;
        self.changed().await;
        self.phones_changed().await;
        if mode == proto::VOICE {
            let hub = self.clone();
            let id = id.to_string();
            tokio::spawn(async move { hub.offer_pair(&id, false).await });
        }
        // read_msg is not safe to cancel half-way through a line: its own task, the lines through a channel.
        let (ltx, mut lines) = mpsc::channel::<Value>(16);
        let mut rd = o.rd;
        let reader = tokio::spawn(async move {
            while let Ok(Some(v)) = crate::read_msg(&mut rd).await {
                if ltx.send(v).await.is_err() {
                    break;
                }
            }
        });
        let mut wr = o.wr;
        // The copy of the phone's contacts and recent calls (4r): asked for at once in voice, with the tag it has.
        let mut parts = book::Parts::default();
        if mode == proto::VOICE && crate::send(&mut wr, &self.book_get(id)).await.is_err() {
            reader.abort();
            return Lost::Was(true);
        }
        let mut pending: Option<(Ask, tokio::time::Instant)> = None;
        let mut heard = Instant::now();
        let mut ping = tokio::time::interval(PING);
        ping.tick().await;
        let mut n = 0u64;
        let end = loop {
            let deadline = pending
                .as_ref()
                .map_or_else(tokio::time::Instant::now, |p| p.1);
            tokio::select! {
                line = lines.recv() => {
                    let Some(v) = line else { break Lost::Was(true) };
                    heard = Instant::now();
                    match v["t"].as_str() {
                        Some("calls") => self.heard(id, Calls::read(&v)).await,
                        Some("ping") => {
                            if crate::send(&mut wr, &json!({"t": "pong", "n": v["n"]})).await.is_err() {
                                break Lost::Was(true);
                            }
                        }
                        Some("error") if matches!(v["for"].as_str(), Some("call_cmd" | "call_voice" | "calls_setup")) => {
                            if let Some((a, _)) = pending.take() {
                                // A voice's start is told the refusal itself: `codec` is tried again otherwise.
                                let _ = a.reply.send(match a.wait {
                                    Wait::VoiceReady => Ok(v),
                                    _ => Err(proto::refusal(&v)),
                                });
                            }
                        }
                        // A refusal of calls_bt goes where its lines go, as a failure.
                        Some("error") if v["for"] == "calls_bt" => {
                            let not_allowed = v["code"] == "not_allowed";
                            let reason = if not_allowed { "not_allowed" } else { "refused" };
                            self.bt_line(id, CallsBt::failed(reason, &proto::refusal(&v)).to_value());
                            // This computer had the calls when the connection was made: that is so no more (its
                            // setting, or the pairing itself). The next connection's welcome says how it is.
                            if not_allowed {
                                eprintln!("[otsvetd] calls: {} allows less than it did: asked anew", t.name);
                                break Lost::Was(true);
                            }
                        }
                        Some("calls_bt") => self.bt_line(id, v),
                        Some("contacts") => match v["state"].as_str() {
                            Some("list") => {
                                if let Some(b) = parts.add(&v) {
                                    self.book_came(id, &t.name, &b);
                                }
                            }
                            Some("changed") if crate::send(&mut wr, &self.book_get(id)).await.is_err() => {
                                break Lost::Was(true);
                            }
                            _ => {}
                        },
                        Some("error") if v["for"] == "contacts" => {
                            eprintln!(
                                "[otsvetd] calls: {} keeps its contacts: {}",
                                t.name,
                                proto::redact::word(v["code"].as_str().unwrap_or_default())
                            );
                        }
                        Some("calls_setup") => {
                            let m = CallsSetup::read(&v);
                            match m.state.as_deref() {
                                Some("asking") => {
                                    eprintln!("[otsvetd] calls: the person at {} is asked", t.name);
                                    if let Some((Ask { wait: Wait::Setup, .. }, until)) = &mut pending {
                                        *until = tokio::time::Instant::now() + SETUP_ASKED;
                                    }
                                }
                                Some(state @ ("set" | "refused")) => {
                                    let mode = self.mode_set(id, &m).await;
                                    eprintln!("[otsvetd] calls: {}: the setting is {} ({state})", t.name, proto::redact::word(&mode));
                                    if mode != proto::VOICE {
                                        self.book_forget(id);
                                    } else if state == "set" && crate::send(&mut wr, &self.book_get(id)).await.is_err() {
                                        break Lost::Was(true);
                                    }
                                    if matches!(pending, Some((Ask { wait: Wait::Setup, .. }, _))) {
                                        if let Some((a, _)) = pending.take() {
                                            let _ = a.reply.send(if state == "set" { Ok(v) } else { Err(m.refusal()) });
                                        }
                                    }
                                    if mode == proto::OFF {
                                        break Lost::Idle;
                                    }
                                }
                                _ => {}
                            }
                        }
                        Some("call_voice") => match (v["state"].as_str(), &pending) {
                            (Some("ready"), Some((Ask { wait: Wait::VoiceReady, .. }, _))) => {
                                if let Some((a, _)) = pending.take() {
                                    let _ = a.reply.send(Ok(v));
                                }
                            }
                            (Some("stopped"), _) if v["reason"] == "phone" => {
                                // The person took the call on the phone: its sound stays there.
                                self.voice_ended(id, "taken to the phone").await;
                                self.take(id, None).await;
                                self.changed().await;
                            }
                            (Some("stopped"), _) => self.voice_ended(id, "the phone stopped it").await,
                            _ => {}
                        },
                        Some("bye") => break Lost::Was(true),
                        _ => {}
                    }
                }
                Some(a) = next_ask(&mut first, rx), if pending.is_none() => {
                    if a.msg.is_null() {
                        let _ = a.reply.send(Ok(Value::Null));
                        continue;
                    }
                    if crate::send(&mut wr, &a.msg).await.is_err() {
                        let _ = a.reply.send(Err("the phone is not connected now".into()));
                        break Lost::Was(true);
                    }
                    if a.msg["t"] == "bye" {
                        let _ = a.reply.send(Ok(Value::Null));
                        break Lost::Was(true);
                    }
                    let within = match a.wait {
                        Wait::Refusal => ANSWER,
                        Wait::VoiceReady => VOICE_READY,
                        Wait::Setup => SETUP_FIRST,
                        Wait::Sent => {
                            let _ = a.reply.send(Ok(Value::Null));
                            continue;
                        }
                    };
                    pending = Some((a, tokio::time::Instant::now() + within));
                }
                _ = tokio::time::sleep_until(deadline), if pending.is_some() => {
                    if let Some((a, _)) = pending.take() {
                        let off = matches!(a.wait, Wait::Setup);
                        let _ = a.reply.send(match a.wait {
                            Wait::Refusal | Wait::Sent => Ok(Value::Null),
                            Wait::VoiceReady | Wait::Setup => Err("the phone did not answer".into()),
                        });
                        // A connection made for a setup that came to nothing is not kept.
                        if off && lock(&self.0.phones).get(id).is_some_and(|p| p.caps.mode() == proto::OFF) {
                            break Lost::Idle;
                        }
                    }
                }
                _ = ping.tick() => {
                    n += 1;
                    if heard.elapsed() > DEAD
                        || crate::send(&mut wr, &json!({"t": "ping", "n": n})).await.is_err()
                    {
                        break Lost::Was(true);
                    }
                }
            }
        };
        reader.abort();
        if let Some((a, _)) = pending.take() {
            let _ = a
                .reply
                .send(Err("the phone's connection ended before it answered".into()));
        }
        let _ = crate::send(&mut wr, &json!({"t": "bye"})).await;
        eprintln!("[otsvetd] calls: the connection to {} ended", t.name);
        end
    }

    /// The phone's connection is gone: nothing is known of its calls, and nothing of them is left on the screen.
    async fn dropped(&self, id: &str) {
        let had = {
            let mut phones = lock(&self.0.phones);
            let Some(p) = phones.get_mut(id) else { return };
            let had = p.connected || !p.calls.is_empty();
            p.connected = false;
            p.calls.clear();
            p.hfp.clear();
            // A pairing or a check that listens hears no more.
            p.bt = None;
            had
        };
        self.voice_ended(id, "the phone's connection ended").await;
        if had {
            self.notes(id, &[]).await;
            self.changed().await;
        }
    }

    /// The phone's calls, as it just told them.
    async fn heard(&self, id: &str, now: Calls) {
        let (name, before, voice_over) = {
            let mut phones = lock(&self.0.phones);
            let Some(p) = phones.get_mut(id) else { return };
            let before = std::mem::replace(&mut p.calls, now.calls.clone());
            if now.calls.iter().all(|c| c.ended()) {
                p.muted_here = false;
            }
            p.muted = now.muted.unwrap_or(false) || p.muted_here;
            let live = |c: &str| now.calls.iter().any(|n| n.id == c && !n.ended());
            p.hfp.retain(|c| live(c));
            let over = p.voice.as_ref().is_some_and(|(c, _)| !live(c));
            (p.name.clone(), before, over)
        };
        for c in &now.calls {
            if before.iter().find(|b| b.id == c.id) != Some(c) {
                eprintln!("[otsvetd] calls: {name}: {}", c.log());
            }
        }
        {
            let mut states: Vec<String> = now.calls.iter().map(|c| c.state.to_string()).collect();
            states.sort();
            otsvet_proto::crash::set_context("calls", &states.join(","));
            otsvet_proto::crash::private(&name);
            let (over_net, hfp) = lock(&self.0.phones)
                .get(id)
                .map_or((false, false), |p| (p.voice.is_some(), p.bt_device.is_some()));
            otsvet_proto::crash::set_context(
                "voice_path",
                if over_net { "otsvet" } else if hfp { "hfp" } else { "phone" },
            );
        }
        if voice_over {
            self.voice_ended(id, "the call ended").await;
        }
        self.settle().await;
        // A call up: its voice, where it comes here over hands-free, kept at a common loudness (level.rs).
        let up = now.calls.iter().any(|c| c.state == proto::ACTIVE);
        if !up {
            lock(&self.0.levels).remove(id);
        } else if !lock(&self.0.levels).contains_key(id) {
            self.keep_level(id);
        }
        // A call ringing in: this computer rings too, where it is set to tell of calls.
        let ringing = now.calls.iter().any(|c| c.state == proto::RINGING);
        let ring = {
            let mut rings = lock(&self.0.rings);
            if !ringing {
                rings.remove(id);
                None
            } else if rings.contains_key(id) || cfg!(test) {
                None
            } else {
                let (tx, rx) = oneshot::channel();
                rings.insert(id.to_string(), tx);
                Some(rx)
            }
        };
        if let Some(rx) = ring {
            tokio::spawn(ring::ring(rx));
        }
        self.notes(id, &now.calls).await;
        self.changed().await;
    }

    /// Keeps the loudness of the voice of phone `id`'s call (level.rs), from the start when that ran already: it waits
    /// for the voice only a while, and a call's voice may be brought here later.
    fn keep_level(&self, id: &str) {
        if cfg!(test) {
            return;
        }
        let address = lock(&self.0.phones).get(id).and_then(bt_address);
        let (tx, rx) = oneshot::channel();
        let ran = lock(&self.0.levels).insert(id.to_string(), tx).is_some();
        tokio::spawn(level::keep(address, rx));
        if !ran {
            tokio::spawn(self.clone().meters(id.to_string()));
        }
    }

    // ---------- whose sound a call's is ----------

    /// This computer is on the phone over Bluetooth only for a call taken here (`Phone::taken`): any other time its
    /// hands-free link is let go, so that the phone has no computer to send its sound to. A link that comes up by
    /// itself (the phone came near) turns the sound away (PipeWire's `RejectSCO`) and is let go at once. The one place
    /// this is set, one at a time: what was wanted last is what stands. Only the links of phones in `voice`.
    async fn settle(&self) {
        struct Of {
            bt_name: Option<String>,
            /// The phone tells its calls now: with none taken here, no sound of its is wanted here.
            told: bool,
            taken: bool,
            hold: bool,
            /// Remembered only (`Inner::known`): its link is told by its address or name, never by being the only one.
            known: bool,
        }
        let _one = self.0.settling.lock().await;
        let of: Vec<Of> = {
            let mut phones = lock(&self.0.phones);
            let mut of: Vec<Of> = phones
                .values_mut()
                .filter(|p| p.caps.mode() == proto::VOICE)
                .map(|p| {
                    // Without a connection nothing is known of its calls: it stands.
                    if p.connected {
                        let live = p.calls.iter().any(|c| !c.ended());
                        p.taken = p.taken.and_then(|t| t.after(live));
                    }
                    Of {
                        bt_name: p.caps.bt_name.clone(),
                        told: p.connected,
                        taken: p.taken.is_some(),
                        hold: p.hold > 0,
                        known: false,
                    }
                })
                .collect();
            for (id, name) in lock(&self.0.known).iter() {
                if phones.get(id).is_none_or(|p| p.caps.mode() != proto::VOICE) {
                    of.push(Of { bt_name: Some(name.clone()), told: false, taken: false, hold: false, known: true });
                }
            }
            of
        };
        if of.is_empty() {
            return;
        }
        let (Some(t), hands) = self.hands().await else {
            return;
        };
        if hands.gateways.is_empty() {
            return;
        }
        let system = lock(&self.0.system).clone();
        for o in of {
            let device = match (&system, &o.bt_name) {
                (Some(s), Some(n)) => btpair::device(s, None, Some(n)).await,
                _ => None,
            };
            let Some(g) = link_of(&hands, o.bt_name.as_deref(), device.as_ref(), o.known) else {
                continue;
            };
            let away = !o.taken;
            if g.rejects == Some(!away) {
                match t.reject_sound(&g.path, away).await {
                    Ok(()) => eprintln!(
                        "[otsvetd] calls: the hands-free link {}",
                        if away { "leaves calls' sound on the phone" } else { "takes the call's sound" }
                    ),
                    Err(e) => eprintln!("[otsvetd] calls: whose sound a call's is: {e}"),
                }
            }
            // Sound running of a phone that tells nothing now may be a call taken here before its network went.
            if !away || o.hold || (g.sounding && !o.told) {
                continue;
            }
            let (Some(system), Some(d)) = (&system, device) else { continue };
            {
                let mut at = lock(&self.0.let_go);
                if at.get(&d.path).is_some_and(|t| t.elapsed() < LET_GO_AGAIN) {
                    continue;
                }
                at.insert(d.path.clone(), Instant::now());
            }
            match bluez::disconnect_hfp(system, &d.path).await {
                Ok(()) => eprintln!("[otsvetd] calls: no call is taken here: the hands-free link is let go"),
                Err(e) => eprintln!("[otsvetd] calls: the hands-free link was not let go ({e})"),
            }
        }
    }

    /// Keeps (or drops) phone `id` among those whose links are let go (`Inner::known`), as its setting is now.
    fn remember(&self, id: &str) {
        let name = lock(&self.0.phones)
            .get(id)
            .filter(|p| p.caps.mode() == proto::VOICE)
            .and_then(|p| p.caps.bt_name.as_deref().map(|n| n.replace(['\t', '\n', '\r'], " ")));
        let text = {
            let mut known = lock(&self.0.known);
            if known.get(id) == name.as_ref() {
                return;
            }
            match name {
                Some(n) => known.insert(id.to_string(), n),
                None => known.remove(id),
            };
            known.iter().map(|(id, n)| format!("{id}\t{n}\n")).collect::<String>()
        };
        if self.0.st.is_none() {
            return;
        }
        if let Some(Err(e)) = known_file().map(|f| std::fs::write(f, text)) {
            eprintln!("[otsvetd] calls: the phones were not kept ({})", e.kind());
        }
    }

    /// Marks the call of phone `id` as taken on this computer, or not (None), and sets its link so.
    async fn take(&self, id: &str, taken: Option<Taken>) {
        let device = lock(&self.0.phones).get_mut(id).and_then(|p| {
            p.taken = taken;
            p.bt_device.clone()
        });
        // Wanted by the person: now, not in a while.
        if let (None, Some(d)) = (taken, device) {
            lock(&self.0.let_go).remove(&d);
        }
        self.settle().await;
    }

    /// A pairing or a check begins (`on`) or ends for phone `id`: its link stays up meanwhile.
    fn hold(&self, id: &str, on: bool) {
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.hold = if on { p.hold + 1 } else { p.hold.saturating_sub(1) };
        }
    }

    /// A call was answered here: a phone that offered its sound while it rang (its own ringtone) was turned away then
    /// and may not offer it again, so it is asked for when it does not come by itself.
    async fn bring_sound(self, id: String) {
        for _ in 0..3 {
            tokio::time::sleep(SOUND_COMES).await;
            let bt = match lock(&self.0.phones).get(&id) {
                Some(p) if p.taken.is_some() => p.caps.bt_name.clone(),
                _ => return,
            };
            let (Some(t), hands) = self.hands().await else {
                return;
            };
            let Some(g) = plan::gateway(&hands, bt.as_deref()) else {
                return;
            };
            if g.rejects.is_none() || g.sounding {
                return;
            }
            let up = lock(&self.0.phones)
                .get(&id)
                .is_some_and(|p| p.calls.iter().any(|c| c.state == proto::ACTIVE));
            if !up && !g.calls.iter().any(|c| c.state == "active") {
                continue;
            }
            match t.ask_sound(&g.path).await {
                Ok(()) => eprintln!("[otsvetd] calls: the phone is asked for the call's sound"),
                Err(e) => eprintln!("[otsvetd] calls: the call's sound: {e}"),
            }
        }
    }

    /// Brings the sound of a call that goes on the phone to this computer; it stays until the call ends or the person
    /// takes it back on the phone. When the phone does not give it, all is as it was.
    pub async fn take_sound(&self, phone: &str, call: &str) -> Result<(), String> {
        let fits = |c: &Call| matches!(c.state.as_str(), proto::ACTIVE | proto::DIALING);
        let id = self.phone(phone, call, fits)?;
        let (c, caps) = self.call(&id, call, fits, "no call is active")?;
        if !fits(&c) {
            return Err("that call is not active".into());
        }
        if caps.mode() != proto::VOICE {
            return Err(format!("{NOT_VOICE} (otsvetctl setup voice)"));
        }
        let bt = caps.bt_name.as_deref();
        let (_, hands) = self.hands().await;
        let fresh = plan::gateway(&hands, bt).is_none();
        // Before the link: made for this call, it must not be let go, and the phone may send the sound at once.
        let before = {
            let mut phones = lock(&self.0.phones);
            let p = phones.get_mut(&id).ok_or("the phone is gone")?;
            // The person asks: BlueZ is asked again, whatever came of it before.
            p.bluez = None;
            p.taken
        };
        self.take(&id, Taken::now(true)).await;
        let (t, hands) = self.hands_for(&id, &caps).await;
        let (Some(t), Some(g)) = (t, plan::gateway(&hands, bt)) else {
            self.take(&id, before).await;
            let why = lock(&self.0.phones).get(&id).and_then(|p| p.bluez.as_ref().map(|b| b.1.clone()));
            self.changed().await;
            return Err(why.unwrap_or_else(|| "this computer is not the phone's Bluetooth hands-free now".into()));
        };
        self.settle().await;
        let sounds = |within: Duration| async move {
            let until = Instant::now() + within;
            loop {
                let (_, hands) = self.hands().await;
                if plan::gateway(&hands, bt).is_some_and(|g| g.sounding) {
                    return true;
                }
                if Instant::now() > until {
                    return false;
                }
                tokio::time::sleep(SOUND_LOOK).await;
            }
        };
        // A phone moves a call's sound to a hands-free that just came by itself; else it is asked.
        let mut done = Ok(());
        if !g.sounding && !(fresh && sounds(SOUND_COMES).await) {
            let asked = t.ask_sound(&g.path).await;
            if !sounds(SOUND_WITHIN).await {
                done = Err(asked.err().unwrap_or_else(|| "the phone did not give the call's sound".into()));
            }
        }
        match &done {
            Ok(()) => {
                eprintln!("[otsvetd] calls: the sound was brought here: {}", c.log());
                self.keep_level(&id);
            }
            Err(e) => {
                eprintln!("[otsvetd] calls: the sound was not brought here: {e}");
                self.take(&id, before).await;
            }
        }
        self.changed().await;
        done
    }

    /// Gives the sound of a call taken here back to the phone, where the call goes on; it can be brought here again.
    pub async fn return_sound(&self, phone: &str, call: &str) -> Result<(), String> {
        let fits = |c: &Call| !c.ended() && !c.ringing();
        let id = self.phone(phone, call, fits)?;
        let (c, _) = self.call(&id, call, fits, "no call is active")?;
        if !fits(&c) {
            return Err("that call is not active".into());
        }
        if lock(&self.0.phones).get(&id).is_some_and(|p| p.voice.is_some()) {
            self.voice_stop(&id).await?;
        }
        self.take(&id, None).await;
        eprintln!("[otsvetd] calls: the sound was given back to the phone: {}", c.log());
        self.changed().await;
        Ok(())
    }

    /// A hands-free link that comes up (the computer woke, the phone came near) is set at once.
    async fn links(self, conn: Connection) {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.freedesktop.DBus.ObjectManager")
            .and_then(|b| b.member("InterfacesAdded"))
            .and_then(|b| b.path(telephony::PW_ROOT))
            .map(|b| b.build());
        let Ok(rule) = rule else { return };
        let Ok(mut added) = zbus::MessageStream::for_match_rule(rule, &conn, None).await else {
            eprintln!("[otsvetd] calls: new hands-free links are not heard of at once");
            return;
        };
        while added.next().await.is_some() {
            self.settle().await;
        }
    }

    // ---------- notifications ----------

    async fn notifier(&self) -> Option<zbus::Proxy<'static>> {
        let conn = lock(&self.0.dbus).clone()?;
        zbus::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await
        .ok()
    }

    /// Brings the notifications of phone `id` in line with its `calls`: one for each ringing call, with Answer and
    /// Decline, gone when it rings no more; one that stays for a missed call.
    /// Whether the call window runs in this session (it owns `dev.otsvet.Call`).
    async fn window_runs(&self) -> bool {
        let Some(conn) = lock(&self.0.dbus).clone() else { return false };
        let Ok(d) = zbus::fdo::DBusProxy::new(&conn).await else { return false };
        match zbus::names::BusName::try_from("dev.otsvet.Call") {
            Ok(n) => d.name_has_owner(n).await.unwrap_or(false),
            Err(_) => false,
        }
    }

    async fn notes(&self, id: &str, calls: &[Call]) {
        let (name, caps) = lock(&self.0.phones)
            .get(id)
            .map(|p| (p.name.clone(), p.caps.clone()))
            .unwrap_or_default();
        let stale: Vec<u32> = {
            let mut notes = lock(&self.0.notes);
            let gone: Vec<(String, String)> = notes
                .keys()
                .filter(|(p, c)| p == id && !calls.iter().any(|k| &k.id == c && k.ringing()))
                .cloned()
                .collect();
            gone.iter().filter_map(|k| notes.remove(k)).collect()
        };
        // The call window (otsvet-call) shows a call ringing in itself, with its buttons: no notification then.
        let window = self.window_runs().await;
        let wanted: Vec<(&Call, Note)> = calls
            .iter()
            .filter_map(|c| Some((c, note(&name, c, &caps)?)))
            .filter(|(_, n)| !(window && n.ringing))
            .filter(|(c, _)| !lock(&self.0.notes).contains_key(&(id.to_string(), c.id.clone())))
            .collect();
        if stale.is_empty() && wanted.is_empty() {
            return;
        }
        let Some(proxy) = self.notifier().await else {
            return;
        };
        for nid in stale {
            let _: zbus::Result<()> = proxy.call("CloseNotification", &(nid,)).await;
        }
        for (c, n) in wanted {
            let mut hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
            if n.ringing {
                hints.insert("urgency", zbus::zvariant::Value::U8(2));
                hints.insert("category", zbus::zvariant::Value::from("call.incoming"));
            } else {
                hints.insert("resident", zbus::zvariant::Value::Bool(true));
                hints.insert("category", zbus::zvariant::Value::from("call.unanswered"));
            }
            let shown: zbus::Result<u32> = proxy
                .call(
                    "Notify",
                    &(
                        "Otsvet",
                        0u32,
                        if n.ringing {
                            "call-start"
                        } else {
                            "call-missed"
                        },
                        n.summary,
                        n.body,
                        n.actions,
                        hints,
                        0i32,
                    ),
                )
                .await;
            match shown {
                Ok(nid) if n.ringing => {
                    lock(&self.0.notes).insert((id.to_string(), c.id.clone()), nid);
                }
                Ok(_) => {}
                Err(_) => eprintln!("[otsvetd] calls: no notification could be shown"),
            }
        }
    }

    /// Answer and Decline on a ringing call's notification: the same as the D-Bus methods.
    async fn buttons(self, conn: Connection) {
        let Ok(proxy) = zbus::Proxy::new(
            &conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await
        else {
            return;
        };
        let Ok(mut clicks) = proxy.receive_signal("ActionInvoked").await else {
            return;
        };
        while let Some(m) = clicks.next().await {
            let Ok((nid, action)) = m.body().deserialize::<(u32, String)>() else {
                continue;
            };
            let offered = lock(&self.0.offers).remove(&nid);
            if let Some(phone) = offered {
                if matches!(action.as_str(), "pair" | "default") {
                    let hub = self.clone();
                    // What came of it is a notification of its own (pair_bluetooth).
                    tokio::spawn(async move { hub.pair_bluetooth(&phone).await });
                }
                continue;
            }
            let of = lock(&self.0.notes)
                .iter()
                .find(|(_, n)| **n == nid)
                .map(|(k, _)| k.clone());
            let Some((phone, call)) = of else { continue };
            let hub = self.clone();
            tokio::spawn(async move {
                let voice = hub.caps(&phone).is_ok_and(|c| c.mode() == proto::VOICE);
                let done = match action.as_str() {
                    // A press on the card itself answers only where this computer takes the phone's calls.
                    "default" if !voice => return,
                    "answer" | "default" => hub.answer(&phone, &call).await,
                    "decline" => hub.decline(&phone, &call).await,
                    _ => return,
                };
                if let Err(e) = done {
                    // The reason is the phone's words: for the person, not for the log.
                    eprintln!("[otsvetd] calls: a notification's {action} was not done");
                    if let Some(p) = hub.notifier().await {
                        let hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
                        let _: zbus::Result<u32> = p
                            .call(
                                "Notify",
                                &(
                                    "Otsvet",
                                    0u32,
                                    "dialog-warning",
                                    "The call could not be taken here",
                                    crate::markup(&e),
                                    Vec::<&str>::new(),
                                    hints,
                                    -1i32,
                                ),
                            )
                            .await;
                    }
                }
            });
        }
    }

    /// A plain notification of Luch's: its id.
    async fn say(&self, icon: &str, summary: &str, body: &str, actions: &[&str]) -> Option<u32> {
        let p = self.notifier().await?;
        let hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
        p.call(
            "Notify",
            &(
                "Otsvet",
                0u32,
                icon,
                summary,
                crate::markup(body),
                actions,
                hints,
                -1i32,
            ),
        )
        .await
        .ok()
    }

    /// Offers Bluetooth pairing for a phone in `voice` whose voice would stay on the phone: once per phone since
    /// otsvetd started, and again (`again`) when a call was just answered that way.
    async fn offer_pair(&self, id: &str, again: bool) {
        let (name, bt) = {
            let phones = lock(&self.0.phones);
            let Some(p) = phones.get(id) else { return };
            if p.caps.mode() != proto::VOICE || !p.connected || p.pairing || (p.offered && !again) {
                return;
            }
            (p.name.clone(), p.caps.bt_name.clone())
        };
        let (_, hands) = self.hands().await;
        // The phone's gateway found as calls find it (plan::gateway: by its name, or the only one there is): its
        // voice comes here already, nothing to offer. Only another phone's link is not this one's.
        if plan::gateway(&hands, bt.as_deref()).is_some() {
            return;
        }
        // Paired already: the link is made when a call is taken here. Unless the phone has forgotten it.
        let system = lock(&self.0.system).clone();
        if let (Some(s), Some(bt)) = (system, bt.as_deref()) {
            if let Some(d) = btpair::device(&s, None, Some(bt)).await {
                if let Some(p) = lock(&self.0.phones).get_mut(id) {
                    p.bt_device = Some(d.path);
                }
                let _ = self.phone_bt(id).await;
                self.changed().await;
                self.phones_changed().await;
                if !lock(&self.0.phones).get(id).is_some_and(|p| p.forgotten) {
                    return;
                }
            }
        }
        // A window that sets the phone up goes on to pair by itself: a moment for it, then the offer.
        if !cfg!(test) {
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        match lock(&self.0.phones).get_mut(id) {
            Some(p) if p.connected && !p.pairing && p.caps.mode() == proto::VOICE => p.offered = true,
            _ => return,
        }
        let name = match otsvet_proto::short(&name) {
            n if n.is_empty() => "the phone".to_string(),
            n => n,
        };
        let shown = self
            .say(
                "bluetooth",
                &format!("Calls from {name}: the voice stays on the phone"),
                "Pair over Bluetooth?",
                &["pair", "Pair"],
            )
            .await;
        if let Some(nid) = shown {
            lock(&self.0.offers).insert(nid, id.to_string());
        }
    }

    // ---------- the three settings ----------

    /// Takes the phone's `set` or `refused`: the setting and what the phone can do now. Gives the mode.
    async fn mode_set(&self, id: &str, m: &CallsSetup) -> String {
        let mode = {
            let mut phones = lock(&self.0.phones);
            let Some(p) = phones.get_mut(id) else {
                return String::new();
            };
            let before = p.caps.mode().to_string();
            if let Some(c) = m.calls.clone() {
                p.caps = c;
            }
            // The line's own mode is the one that counts.
            if let Some(mode) = &m.mode {
                p.caps.mode = Some(mode.clone());
            }
            p.caps = tamed(p.caps.clone());
            if p.caps.mode() != proto::VOICE {
                p.bluez = None;
                p.check = None;
            }
            if p.caps.mode() == proto::OFF {
                p.caps.can.clear();
            }
            if before != p.caps.mode() {
                p.offered = false;
            }
            p.caps.mode().to_string()
        };
        self.remember(id);
        self.settle().await;
        // The notifications follow what may be done now.
        self.changed().await;
        self.phones_changed().await;
        if mode == proto::VOICE {
            let hub = self.clone();
            let id = id.to_string();
            tokio::spawn(async move { hub.offer_pair(&id, false).await });
        }
        mode
    }

    /// Asks the phone for setting `mode` (`voice`, `notify` or `off`) for this computer; the phone's person is
    /// asked there when it is more than it has. Gives the setting as it is afterwards.
    pub async fn setup(&self, phone: &str, mode: &str) -> Result<String, String> {
        let want = CallsSetup::want(mode).ok_or("the setting is one of voice, notify and off")?;
        let id = self.phone(phone, "", |_| false)?;
        let tx = lock(&self.0.phones)
            .get(&id)
            .map(|p| p.cmd.clone())
            .ok_or("the phone is gone")?;
        let (reply, answer) = oneshot::channel();
        tx.send(Ask {
            msg: want.to_value(),
            wait: Wait::Setup,
            reply,
        })
        .await
        .map_err(|_| "the phone is gone".to_string())?;
        tokio::time::timeout(SETUP_FIRST + SETUP_ASKED + OPEN_WITHIN, answer)
            .await
            .map_err(|_| "the phone did not answer".to_string())?
            .map_err(|_| "the phone could not be reached".to_string())??;
        self.caps(&id).map(|c| c.mode().to_string())
    }

    // ---------- Bluetooth, paired over Otsvet ----------

    /// A `calls_bt` line of the phone: to the pairing or the check that listens; a bare `do: pair` with nobody
    /// listening is the phone asking this computer to begin.
    fn bt_line(&self, id: &str, v: Value) {
        let to = lock(&self.0.phones).get(id).and_then(|p| p.bt.clone());
        match to {
            Some(tx) => {
                let _ = tx.try_send(v);
            }
            None if v["do"] == "pair" => {
                let hub = self.clone();
                let id = id.to_string();
                tokio::spawn(async move { hub.pair_bluetooth(&id).await });
            }
            None => {}
        }
    }

    /// Pairs this computer's Bluetooth with the phone's over Otsvet (btpair.rs), brings the hands-free link up and
    /// runs the voice check. Gives a JSON report: `ok`, `paired`, `was_bonded`, `reason`, `detail`, `check`.
    pub async fn pair_bluetooth(&self, phone: &str) -> Result<String, String> {
        let id = self.phone(phone, "", |_| false)?;
        self.hold(&id, true);
        let r = self.pair_bluetooth_now(&id).await;
        self.hold(&id, false);
        self.settle().await;
        r
    }

    async fn pair_bluetooth_now(&self, id: &str) -> Result<String, String> {
        let id = id.to_string();
        let system = lock(&self.0.system).clone();
        // A check of the phone's bond may be on its way still: a moment, not a refusal.
        for _ in 0..50 {
            if !lock(&self.0.phones).get(&id).is_some_and(|p| p.bt.is_some() && !p.pairing) {
                break;
            }
            tokio::time::sleep(CHECK / 40).await;
        }
        let (rx, bt_name) = {
            let mut phones = lock(&self.0.phones);
            let p = phones.get_mut(&id).ok_or("the phone is gone")?;
            if p.caps.mode() != proto::VOICE {
                return Err(format!("{NOT_VOICE}: otsvetctl call setup voice"));
            }
            if !p.connected {
                return Err("the phone is not connected now".into());
            }
            if p.pairing || p.bt.is_some() {
                return Err("a pairing with this phone runs already".into());
            }
            let (tx, rx) = mpsc::channel(32);
            p.bt = Some(tx);
            p.pairing = true;
            p.step = Some(json!({"step": "ask"}));
            (rx, p.caps.bt_name.clone())
        };
        self.phones_changed().await;
        // The steps, one signal after the other, in their order.
        let (steps_tx, mut steps) = mpsc::unbounded_channel::<Value>();
        let teller = {
            let (hub, id) = (self.clone(), id.clone());
            tokio::spawn(async move {
                while let Some(s) = steps.recv().await {
                    if let Some(p) = lock(&hub.0.phones).get_mut(&id) {
                        p.step = Some(s);
                    }
                    hub.phones_changed().await;
                }
            })
        };
        let progress = move |step: &'static str, passkey: Option<&str>| {
            let mut s = json!({"step": step});
            if let Some(k) = passkey {
                s["passkey"] = k.into();
            }
            let _ = steps_tx.send(s);
        };
        eprintln!("[otsvetd] calls: pairing Bluetooth with the phone over Otsvet");
        let (out, mut lines) = mpsc::channel::<Value>(32);
        let sender = {
            let (hub, id) = (self.clone(), id.clone());
            tokio::spawn(async move {
                while let Some(v) = lines.recv().await {
                    let _ = hub.cmd(&id, v, Wait::Sent).await;
                }
            })
        };
        let done = match &system {
            None => {
                let f = CallsBt::failed(
                    "no_bluetooth",
                    "this computer has no system bus to ask BlueZ on",
                );
                let _ = out.send(f.to_value()).await;
                drop(out);
                Err(btpair::fail("no_bluetooth", f.detail.unwrap_or_default()))
            }
            Some(system) => {
                let gateway = {
                    let (hub, bt) = (self.clone(), bt_name.clone());
                    move || -> futures_util::future::BoxFuture<'static, bool> {
                        let (hub, bt) = (hub.clone(), bt.clone());
                        Box::pin(async move {
                            let (_, hands) = hub.hands().await;
                            plan::gateway(&hands, bt.as_deref()).is_some()
                        })
                    }
                };
                btpair::pair(
                    system,
                    out,
                    rx,
                    bt_name.as_deref(),
                    gateway,
                    btpair::Timings::real(),
                    &progress,
                )
                .await
            }
        };
        drop(progress);
        let _ = teller.await;
        // Everything said to the phone is on its way before anything else is.
        let _ = sender.await;
        if let Some(p) = lock(&self.0.phones).get_mut(&id) {
            p.bt = None;
            if let Ok(d) = &done {
                p.bt_device = Some(d.device.clone());
                p.bluez = None;
                p.forgotten = false;
                p.step = Some(json!({"step": "check"}));
            } else {
                p.pairing = false;
                p.step = None;
            }
        }
        self.phones_changed().await;
        let report = match done {
            Ok(d) => {
                eprintln!("[otsvetd] calls: Bluetooth is paired and the hands-free link is up");
                let check = self.check(&id).await;
                if let Some(p) = lock(&self.0.phones).get_mut(&id) {
                    p.pairing = false;
                    p.step = None;
                }
                json!({"ok": check["ok"], "paired": true, "was_bonded": d.was_bonded, "reason": "",
                       "code": check["code"], "detail": check["reason"], "check": check})
            }
            Err(f) => {
                eprintln!(
                    "[otsvetd] calls: Bluetooth pairing failed ({}{})",
                    f.reason,
                    f.phone.as_deref().map(|p| format!(", the phone says {}", proto::redact::word(p))).unwrap_or_default()
                );
                let code = match &f.phone {
                    Some(p) => check::phone_code(Some(p)),
                    None if f.reason == "not_bonded" => "phone_keeps",
                    None => f.reason,
                };
                otsvet_proto::crash::error("bt-pair", &format!("Bluetooth pairing failed: {} ({})", f.reason, f.detail));
                let report = json!({"ok": false, "reason": f.detail, "steps": []});
                self.say("dialog-warning", &check::title(&report), "", &[])
                    .await;
                json!({"ok": false, "paired": false, "was_bonded": false, "reason": f.reason,
                       "code": code, "detail": f.detail, "check": Value::Null})
            }
        };
        self.phones_changed().await;
        self.changed().await;
        Ok(report.to_string())
    }

    /// The address of this computer's adapter the phone `id` is paired with (BlueZ, by its device's path).
    async fn adapter_of(&self, id: &str) -> Option<String> {
        let (device, name) = lock(&self.0.phones).get(id).map(|p| (p.bt_device.clone(), p.caps.bt_name.clone()))?;
        let system = lock(&self.0.system).clone()?;
        let device = match device {
            Some(d) => d,
            None => btpair::device(&system, None, Some(name.as_deref()?)).await?.path,
        };
        let (adapter, _) = device.rsplit_once("/dev_")?;
        let p = zbus::Proxy::new(&system, "org.bluez", adapter.to_string(), "org.bluez.Adapter1").await.ok()?;
        p.get_property::<String>("Address").await.ok().filter(|a| !a.is_empty())
    }

    /// The phone's answer to `calls_bt` `check`; whether it still has the bond is kept (`Phone::forgotten`).
    async fn phone_bt(&self, id: &str) -> Result<CallsBt, String> {
        let addr = self.adapter_of(id).await;
        let mut rx = {
            let mut phones = lock(&self.0.phones);
            let p = phones.get_mut(id).ok_or("the phone is gone")?;
            if !p.connected {
                return Err("the phone is not connected now".into());
            }
            if p.bt.is_some() {
                return Err("a pairing with this phone runs now".into());
            }
            let (tx, rx) = mpsc::channel(8);
            p.bt = Some(tx);
            rx
        };
        let sent = self.cmd(id, CallsBt::check(addr.as_deref()).to_value(), Wait::Sent).await;
        let answer = tokio::time::timeout(CHECK, async {
            while let Some(v) = rx.recv().await {
                let m = CallsBt::read(&v);
                if matches!(m.state.as_deref(), Some("connected" | "bonded" | "failed")) {
                    return Some(m);
                }
            }
            None
        })
        .await;
        let answer = answer.ok().flatten();
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.bt = None;
            // Only a phone told which adapter is meant can say that.
            if let (Some(m), true) = (&answer, addr.is_some()) {
                match m.reason.as_deref() {
                    Some("not_bonded") => {
                        if !p.forgotten {
                            eprintln!("[otsvetd] calls: the phone has forgotten this computer's Bluetooth: to be paired again");
                        }
                        p.forgotten = true;
                        p.bt_device = None;
                    }
                    Some("no_hfp") | None => p.forgotten = false,
                    _ => {}
                }
            }
        }
        sent?;
        answer
            .ok_or_else(|| "the phone did not say how its Bluetooth stands".to_string())
    }

    /// `pw-dump`'s JSON.
    async fn pw_dump(&self) -> Result<Value, String> {
        if let Some(fake) = lock(&self.0.pw_dump).clone() {
            return fake;
        }
        let run = tokio::process::Command::new("pw-dump")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output();
        match tokio::time::timeout(Duration::from_secs(5), run).await {
            Err(_) => Err("pw-dump did not answer".into()),
            Ok(Err(e)) => Err(format!("pw-dump: {}", e.kind())),
            Ok(Ok(o)) if !o.status.success() => Err("pw-dump failed".into()),
            Ok(Ok(o)) => {
                serde_json::from_slice(&o.stdout).map_err(|_| "pw-dump's answer is not JSON".into())
            }
        }
    }

    /// The voice check of phone `id` (check.rs): kept for `Phones`, and said in a notification.
    async fn check(&self, id: &str) -> Value {
        let (bt_name, known) = lock(&self.0.phones)
            .get(id)
            .map(|p| (p.caps.bt_name.clone(), p.bt_device.clone()))
            .unwrap_or_default();
        let system = lock(&self.0.system).clone();
        let device = match &system {
            None => Err("this computer has no system bus to ask BlueZ on"),
            Some(s) => Ok(match known {
                Some(path) => btpair::device(s, Some(&path), None).await,
                None => btpair::device(s, None, bt_name.as_deref()).await,
            }),
        };
        let address = match &device {
            Ok(Some(d)) => d.address.clone(),
            _ => String::new(),
        };
        let said = self.phone_bt(id).await;
        let forgotten = lock(&self.0.phones).get(id).is_some_and(|p| p.forgotten);
        // The gateway's name is the device's, where the phone did not tell its own.
        let named = bt_name.or_else(|| match &device {
            Ok(Some(d)) if !d.alias.is_empty() => Some(d.alias.clone()),
            _ => None,
        });
        let (_, hands) = self.hands().await;
        let bluez_own = match (&system, &device) {
            (Some(s), Ok(Some(d))) => bluez::own_telephony(s, &d.path).await,
            _ => false,
        };
        // PipeWire's own telephony holding the phone's gateway is PipeWire's hands-free at work: nothing more to
        // ask. Otherwise (oFono) its card is read from pw-dump, which not every system has (ALT Atomic has not).
        let pipewire = if hands.service == Some("pipewire")
            && crate::calls::plan::gateway(&hands, named.as_deref()).is_some()
        {
            check::step("pipewire", check::PASS, "", "PipeWire's own hands-free has the phone's link")
        } else {
            let dump = self.pw_dump().await;
            check::pipewire(dump.as_ref().map_err(String::as_str), &address)
        };
        // Found by its name: its path is kept, for the check to tell the phone which adapter it is paired with.
        if let (Ok(Some(d)), Some(p), false) = (&device, lock(&self.0.phones).get_mut(id), forgotten) {
            p.bt_device.get_or_insert_with(|| d.path.clone());
        }
        let steps = [
            match &device {
                Ok(Some(_)) if forgotten => check::forgotten(),
                _ => check::bluetooth(device.as_ref().map(Option::as_ref).map_err(|e| *e)),
            },
            check::telephony(&hands, named.as_deref(), bluez_own),
            pipewire,
            check::phone(said.as_ref().map_err(String::as_str)),
            check::audio(),
        ];
        let report = check::report(&steps);
        eprintln!(
            "[otsvetd] calls: the voice check: {}",
            steps
                .iter()
                .map(|s| format!("{} {}", s.step, s.status))
                .collect::<Vec<_>>()
                .join(", ")
        );
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.check = Some(report.clone());
        }
        let icon = if report["ok"] == true {
            "call-start"
        } else {
            "dialog-warning"
        };
        self.say(icon, &check::title(&report), "", &[]).await;
        self.phones_changed().await;
        report
    }

    /// Checks whether a call of `phone` would have its voice here, without a call: a JSON report (check.rs).
    pub async fn test_voice(&self, phone: &str) -> Result<String, String> {
        let id = self.phone(phone, "", |_| false)?;
        let caps = self.caps(&id)?;
        if caps.mode() != proto::VOICE {
            return Err(format!("{NOT_VOICE}: otsvetctl call setup voice"));
        }
        // The link is up only for a call: made for the check, and let go after it.
        self.hold(&id, true);
        if let Some(p) = lock(&self.0.phones).get_mut(&id) {
            p.bluez = None;
        }
        // Asked first: a phone that has forgotten the bond is not connected to, it would ask its person to pair.
        if plan::gateway(&self.hands().await.1, caps.bt_name.as_deref()).is_none() {
            let _ = self.phone_bt(&id).await;
        }
        self.hands_for(&id, &caps).await;
        let report = self.check(&id).await;
        self.hold(&id, false);
        self.settle().await;
        Ok(report.to_string())
    }

    // ---------- what D-Bus tells ----------

    async fn phones_changed(&self) {
        let Some(conn) = lock(&self.0.dbus).clone() else {
            return;
        };
        let json = self.phones_json().await;
        if let Ok(e) = SignalEmitter::new(&conn, PATH) {
            let _ = Api::phones_changed(&e, &json).await;
        }
    }

    /// While the call of phone `id` has its voice here: the levels of the voice heard and the voice sent, 25 times a
    /// second, for a window to draw (`Levels`).
    async fn meters(self, id: String) {
        let Some(conn) = lock(&self.0.dbus).clone() else {
            return;
        };
        let Ok(e) = SignalEmitter::new(&conn, PATH) else { return };
        let mut quiet = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(40)).await;
            if !lock(&self.0.levels).contains_key(&id) {
                let _ = Api::levels(&e, &id, 0.0, 0.0).await;
                return;
            }
            let (heard, sent) = level::meters();
            // Silence is said once, not 25 times a second.
            quiet = if heard == 0.0 && sent == 0.0 { quiet + 1 } else { 0 };
            if quiet < 2 {
                let _ = Api::levels(&e, &id, heard, sent).await;
            }
        }
    }

    async fn changed(&self) {
        let Some(conn) = lock(&self.0.dbus).clone() else {
            return;
        };
        let json = self.calls_json().await;
        if let Ok(e) = SignalEmitter::new(&conn, PATH) {
            let _ = Api::calls_changed(&e, &json).await;
        }
    }

    async fn telephony(&self) -> Option<Telephony> {
        if let Some(t) = lock(&self.0.telephony).clone() {
            return Some(t);
        }
        let session = lock(&self.0.dbus).clone()?;
        let system = lock(&self.0.system).clone();
        Telephony::find(&session, system.as_ref()).await
    }

    /// The hands-free service's gateways and calls now, kept for what is told next.
    async fn hands(&self) -> (Option<Telephony>, Hands) {
        let t = self.telephony().await;
        let hands = match &t {
            Some(t) => t.hands().await,
            None => Hands::default(),
        };
        *lock(&self.0.hands) = hands.clone();
        (t, hands)
    }

    /// Every call of every phone, as `Calls` tells them.
    pub async fn calls_json(&self) -> String {
        let (_, hands) = self.hands().await;
        let phones = lock(&self.0.phones);
        let mut rows = Vec::new();
        let mut since = lock(&SINCE);
        let mut seen = std::collections::HashSet::new();
        for (id, p) in phones.iter() {
            for c in &p.calls {
                let over_net = p.voice.as_ref().is_some_and(|(v, _)| v == &c.id);
                let (way, mut detail) =
                    plan::voice(&hands, p.caps.bt_name.as_deref(), c, over_net);
                let (way, detail) = if p.caps.mode() != proto::VOICE {
                    ("phone", SHOWN_ONLY.to_string())
                } else {
                    let mut way = way;
                    let paired = p.bt_device.is_some() && hands.service.is_some();
                    if way == "phone" && p.taken.is_some() && plan::gateway(&hands, p.caps.bt_name.as_deref()).is_some_and(|g| g.sounding) {
                        // The link tells of no such call, but its sound runs here.
                        way = "hfp";
                        detail = "over Bluetooth hands-free".into();
                    } else if let (true, Some((_, why))) = (way == "phone", &p.bluez) {
                        detail = format!("control only: {why}");
                    } else if way == "phone" && paired && c.ringing() {
                        way = "hfp";
                        detail = "over Bluetooth hands-free, once answered here".into();
                    } else if way == "phone" && paired {
                        detail = plan::ON_PHONE.into();
                    }
                    if way == "phone" && !paired && detail != plan::ON_PHONE {
                        detail = format!(
                            "{detail}; to hear it here, pair over Bluetooth: otsvetctl call pair"
                        );
                    }
                    (way, detail)
                };
                let shown = plan::state(&hands, p.caps.bt_name.as_deref(), c);
                // Its sound can be brought here (`TakeSound`).
                let can_take = p.caps.mode() == proto::VOICE
                    && way == "phone"
                    && (detail == plan::ON_PHONE || (p.bt_device.is_some() && hands.service.is_some()))
                    && matches!(shown, proto::ACTIVE | proto::DIALING);
                // Its sound is here and can go back to the phone (`ReturnSound`).
                let can_return = way != "phone" && matches!(shown, proto::ACTIVE | proto::DIALING | proto::HELD);
                let mut row = json!({
                    "phone": id, "phone_name": p.name, "id": c.id, "state": shown, "muted": p.muted,
                    "voice": way, "voice_detail": detail, "can_take": can_take,
                    "can_return": can_return,
                });
                for (k, v) in [
                    ("dir", &c.dir),
                    ("end", &c.end),
                    ("number", &c.number),
                    ("name", &c.name),
                    ("line", &c.line),
                ] {
                    if let Some(v) = v {
                        row[k] = json!(v);
                    }
                }
                // When the talk began (Unix ms), as first seen here: a window shows how long it goes.
                let key = format!("{id}/{}", c.id);
                if shown == proto::ACTIVE || shown == proto::HELD {
                    let t = *since.entry(key.clone()).or_insert_with(now_ms);
                    row["since"] = json!(t);
                }
                seen.insert(key);
                rows.push(row);
            }
        }
        since.retain(|k, _| seen.contains(k));
        Value::Array(rows).to_string()
    }

    /// The phones with calls on for this computer, as `Phones` tells them.
    pub async fn phones_json(&self) -> String {
        let (_, hands) = self.hands().await;
        let over_net = self.0.voice_on.load(Ordering::Relaxed);
        let phones = lock(&self.0.phones);
        let rows: Vec<Value> = phones
            .iter()
            .map(|(id, p)| {
                let bt = p.caps.bt_name.as_deref();
                let mode = p.caps.mode();
                let (hfp, detail) = match (plan::gateway(&hands, bt), &p.bluez) {
                    _ if mode == proto::OFF => (false, OFF_HERE.to_string()),
                    _ if mode == proto::NOTIFY => (false, SHOWN_ONLY.to_string()),
                    (None, _) if p.forgotten => (false, format!("control only: {}", check::FORGOTTEN)),
                    (Some(_), _) => (
                        true,
                        format!(
                            "this computer is the phone's Bluetooth hands-free ({})",
                            hands.service.unwrap_or("?")
                        ),
                    ),
                    (None, Some((_, why))) if p.bt_device.is_some() => (false, format!("control only: {why}")),
                    (None, Some((_, why))) => (false, format!("control only: {why}; {PAIR_HINT}")),
                    (None, None) if p.bt_device.is_some() && hands.service.is_some() => (
                        true,
                        "paired over Bluetooth: connected only for a call taken here".into(),
                    ),
                    (None, None) => (
                        false,
                        match plan::dial(&hands, bt) {
                            Step::Net(why) => format!("{why}; {PAIR_HINT}"),
                            _ => String::new(),
                        },
                    ),
                };
                json!({
                    "id": id, "name": p.name, "connected": p.connected, "mode": mode, "can": p.caps.can,
                    "pairing": p.pairing, "pair_step": p.step.clone().unwrap_or(Value::Null),
                    "bond": if p.forgotten { "forgotten" } else if p.bt_device.is_some() { "paired" } else { "none" },
                    "hfp_check": p.check.clone().unwrap_or(Value::Null),
                    "voice": p.caps.voice.clone().unwrap_or_default(),
                    "voice_over_net": over_net && p.caps.voice_net(),
                    "bt_name": bt.unwrap_or(""), "hfp": hfp,
                    "hfp_service": hands.service.unwrap_or(""), "hfp_detail": detail,
                })
            })
            .collect();
        Value::Array(rows).to_string()
    }

    // ---------- what is done ----------

    // ---------- the copy of a phone's contacts (4r, "Contacts and recent calls") ----------

    fn book_dir(&self) -> Option<std::path::PathBuf> {
        self.0.book_dir.clone()
    }

    /// `contacts get` with the tag of the copy held.
    fn book_get(&self, id: &str) -> Value {
        let mut m = json!({"t": "contacts", "do": "get"});
        if let Some(b) = self.book_dir().and_then(|d| book::load(&d, id)) {
            m["have"] = b.tag.into();
        }
        m
    }

    fn book_came(&self, id: &str, name: &str, b: &book::Book) {
        let Some(d) = self.book_dir() else { return };
        match book::save(&d, id, b) {
            Ok(()) => eprintln!(
                "[otsvetd] calls: {name}: the copy of its contacts: {}",
                b.counts()
            ),
            Err(e) => {
                eprintln!("[otsvetd] calls: {name}: its contacts could not be kept: {}", e.kind());
                otsvet_proto::crash::error("contacts", &format!("the copy of the contacts could not be kept: {}", e.kind()));
            }
        }
    }

    fn book_forget(&self, id: &str) {
        if let Some(d) = self.book_dir() {
            if book::remove(&d, id) {
                eprintln!("[otsvetd] calls: the copy of a phone's contacts is deleted");
            }
        }
    }

    /// The copy of `phone` (its id or name; empty: the only one there is), with the phone's id.
    pub fn book(&self, phone: &str) -> Result<(String, book::Book), String> {
        let d = self
            .book_dir()
            .ok_or("no place for the copy of a phone's contacts")?;
        let id = match self.phone(phone, "", |_| true) {
            Ok(id) => id,
            // A phone away has its copy still.
            Err(e) => {
                let ids: Vec<String> = std::fs::read_dir(&d)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter_map(|f| {
                        f.file_name()
                            .to_str()?
                            .strip_suffix(".json")
                            .map(String::from)
                    })
                    .filter(|i| phone.is_empty() || i == phone)
                    .collect();
                match ids.as_slice() {
                    [one] => one.clone(),
                    _ => return Err(e),
                }
            }
        };
        let b = book::load(&d, &id).ok_or(
            "no copy of this phone's contacts yet: it comes when the phone takes calls here and may read them",
        )?;
        Ok((id, b))
    }

    /// The contacts a search finds, a JSON array of `name`, `number`, `kind`, `star`.
    pub fn find_contacts(&self, phone: &str, q: &str, limit: u32) -> Result<String, String> {
        let (_, b) = self.book(phone)?;
        Ok(
            serde_json::to_string(&book::find(&b, q, limit.clamp(1, 200) as usize))
                .unwrap_or_default(),
        )
    }

    /// The recent calls, newest first, a JSON array of `number`, `name` (the copy's), `dir`, `end`, `at`, `line`.
    pub fn recent_calls(&self, phone: &str) -> Result<String, String> {
        let (_, b) = self.book(phone)?;
        let rows: Vec<Value> = b
            .recent
            .iter()
            .flatten()
            .map(|r| {
                let mut v = serde_json::to_value(r).unwrap_or_default();
                if let Some(n) = r.number.as_deref().and_then(|n| b.name_of(n)) {
                    v["name"] = n.into();
                }
                v
            })
            .collect();
        Ok(Value::Array(rows).to_string())
    }

    /// The phone meant by `phone` (its id or its name; empty: the one that has call `call`, else the one with a
    /// call `fits`, else the only one), with its name for people's errors.
    fn phone(
        &self,
        phone: &str,
        call: &str,
        fits: impl Fn(&Call) -> bool,
    ) -> Result<String, String> {
        let phones = lock(&self.0.phones);
        if !phone.is_empty() {
            return phones
                .iter()
                .find(|(id, p)| id.as_str() == phone || p.name.eq_ignore_ascii_case(phone))
                .map(|(id, _)| id.clone())
                .ok_or_else(|| {
                    "no phone of that id or name has calls on for this computer".to_string()
                });
        }
        let one = |ids: Vec<&String>, none: &str| match ids.as_slice() {
            [id] => Ok((*id).clone()),
            [] => Err(none.to_string()),
            _ => Err("more than one phone fits: say which (its id or name)".to_string()),
        };
        if !call.is_empty() {
            let has = phones
                .iter()
                .filter(|(_, p)| p.calls.iter().any(|c| c.id == call))
                .map(|(id, _)| id)
                .collect();
            return one(has, "there is no such call now");
        }
        let fitting: Vec<&String> = phones
            .iter()
            .filter(|(_, p)| p.calls.iter().any(&fits))
            .map(|(id, _)| id)
            .collect();
        if !fitting.is_empty() {
            return one(fitting, "");
        }
        one(
            phones.keys().collect(),
            "no paired phone that tells of its calls is in reach",
        )
    }

    /// Call `call` of phone `id` (empty: its only call that `fits`), with what the phone can do.
    fn call(
        &self,
        id: &str,
        call: &str,
        fits: impl Fn(&Call) -> bool,
        none: &str,
    ) -> Result<(Call, WelcomeCalls), String> {
        let phones = lock(&self.0.phones);
        let p = phones.get(id).ok_or("the phone is gone")?;
        let c = if call.is_empty() {
            let mut all = p.calls.iter().filter(|c| fits(c));
            match (all.next(), all.next()) {
                (Some(c), None) => c,
                (None, _) => return Err(none.to_string()),
                _ => return Err("more than one call fits: say which (its id)".to_string()),
            }
        } else {
            p.calls
                .iter()
                .find(|c| c.id == call)
                .ok_or("there is no such call now")?
        };
        Ok((c.clone(), p.caps.clone()))
    }

    fn caps(&self, id: &str) -> Result<WelcomeCalls, String> {
        lock(&self.0.phones)
            .get(id)
            .map(|p| p.caps.clone())
            .ok_or_else(|| "the phone is gone".to_string())
    }

    /// Sends `msg` on the phone's connection and waits as `wait` says.
    async fn cmd(&self, id: &str, msg: Value, wait: Wait) -> Result<Value, String> {
        let tx = {
            let phones = lock(&self.0.phones);
            let p = phones.get(id).ok_or("the phone is gone")?;
            if !p.connected {
                return Err("the phone is not connected now".into());
            }
            p.cmd.clone()
        };
        let (reply, answer) = oneshot::channel();
        tx.send(Ask { msg, wait, reply })
            .await
            .map_err(|_| "the phone is not connected now".to_string())?;
        tokio::time::timeout(Duration::from_secs(8), answer)
            .await
            .map_err(|_| "the phone did not answer".to_string())?
            .map_err(|_| "the phone is not connected now".to_string())?
    }

    /// A `do` over Otsvet, when the phone lists it.
    async fn luch(&self, id: &str, caps: &WelcomeCalls, cmd: CallCmd) -> Result<(), String> {
        if !lock(&self.0.phones).get(id).is_some_and(|p| p.connected) {
            return Err("the phone is not connected now".into());
        }
        if !caps.can(&cmd.do_) {
            return Err(format!(
                "the phone cannot {} from a computer now (a permission is missing on it)",
                proto::redact::word(&cmd.do_)
            ));
        }
        self.cmd(id, cmd.to_value(), Wait::Refusal)
            .await
            .map(|_| ())
    }

    /// The hands-free service's state for an action on phone `id`; where the phone has no gateway there, BlueZ is
    /// asked once (per `BLUEZ_AGAIN`) to connect the hands-free link of the paired device of the phone's name.
    /// Outside `voice` nothing of Bluetooth is looked at or touched.
    async fn hands_for(&self, id: &str, caps: &WelcomeCalls) -> (Option<Telephony>, Hands) {
        if caps.mode() != proto::VOICE {
            return (None, Hands::default());
        }
        let (t, mut hands) = self.hands().await;
        let (Some(tel), Some(bt)) = (&t, caps.bt_name.as_deref()) else {
            return (t, hands);
        };
        if plan::gateway(&hands, Some(bt)).is_some() {
            if let Some(p) = lock(&self.0.phones).get_mut(id) {
                p.bluez = None;
            }
            return (t, hands);
        }
        if lock(&self.0.phones).get(id).is_some_and(|p| p.forgotten) {
            if let Some(p) = lock(&self.0.phones).get_mut(id) {
                p.bluez = Some((Instant::now(), check::FORGOTTEN.into()));
            }
            return (t, hands);
        }
        let lately = lock(&self.0.phones)
            .get(id)
            .and_then(|p| p.bluez.as_ref().map(|b| b.0.elapsed() < BLUEZ_AGAIN))
            .unwrap_or(false);
        let system = lock(&self.0.system).clone();
        if let (false, Some(system)) = (lately, system) {
            let outcome = bluez::connect_hfp(&system, bt).await;
            if outcome == bluez::Outcome::Connected {
                // The gateway comes a moment after the profile.
                for _ in 0..4 {
                    tokio::time::sleep(Duration::from_millis(if cfg!(test) { 20 } else { 500 }))
                        .await;
                    hands = tel.hands().await;
                    if plan::gateway(&hands, Some(bt)).is_some() {
                        break;
                    }
                }
                *lock(&self.0.hands) = hands.clone();
            }
            let found = plan::gateway(&hands, Some(bt)).is_some();
            if !found {
                eprintln!("[otsvetd] calls: {}", outcome.words());
            }
            // Refused: whether the phone still has the bond is asked aside, the call does not wait for it.
            if matches!(outcome, bluez::Outcome::Failed(_)) {
                let (hub, id) = (self.clone(), id.to_string());
                tokio::spawn(async move {
                    let _ = hub.phone_bt(&id).await;
                    hub.phones_changed().await;
                    hub.changed().await;
                });
            }
            let device = btpair::device(&system, None, Some(bt)).await;
            if let Some(p) = lock(&self.0.phones).get_mut(id) {
                if let Some(d) = device {
                    p.bt_device = Some(d.path);
                }
                p.bluez = (!found).then(|| (Instant::now(), outcome.words()));
            }
        }
        (t, hands)
    }

    /// Answers a ringing call: on the hands-free link when the call is there (the voice then comes to this
    /// computer), else over Otsvet (the voice stays on the phone, or runs over Otsvet where that is switched on).
    pub async fn answer(&self, phone: &str, call: &str) -> Result<(), String> {
        let id = self.phone(phone, call, Call::ringing)?;
        let (c, caps) = self.call(&id, call, Call::ringing, "no call is ringing")?;
        if !c.ringing() {
            return Err("that call is not ringing".into());
        }
        if caps.mode() != proto::VOICE {
            return Err(format!(
                "{NOT_VOICE}: to take them here, otsvetctl call setup voice"
            ));
        }
        // Taken before the link is made and before the answer: the phone sends the sound at once.
        self.take(&id, Taken::now(true)).await;
        let bt = caps.bt_name.as_deref();
        let (t, mut hands) = self.hands_for(&id, &caps).await;
        self.settle().await;
        let linked = plan::gateway(&hands, bt).is_some_and(|g| g.rejects.is_some());
        if let Some(t) = &t {
            // A link made just now tells of the ringing call a moment later.
            let until = Instant::now() + CALL_TOLD;
            while linked
                && matches!(plan::on_call(&hands, bt, &c), Step::Net(_))
                && Instant::now() < until
            {
                tokio::time::sleep(SOUND_LOOK).await;
                hands = self.hands().await.1;
            }
            if let Step::HfCall(path) = plan::on_call(&hands, bt, &c) {
                match t.answer(&path).await {
                    Ok(()) => {
                        eprintln!(
                            "[otsvetd] calls: answered over Bluetooth hands-free: {}",
                            c.log()
                        );
                        if let Some(p) = lock(&self.0.phones).get_mut(&id) {
                            p.hfp.insert(c.id.clone());
                        }
                        tokio::spawn(self.clone().bring_sound(id));
                        return Ok(());
                    }
                    // The service's refusal names no number (telephony.rs).
                    Err(e) => eprintln!("[otsvetd] calls: {e}; answering over Otsvet"),
                }
            }
        }
        if linked {
            // The link is up but does not answer: answered over Otsvet, the sound comes over the link all the same.
            if let Err(e) = self.luch(&id, &caps, CallCmd::answer(&c.id)).await {
                self.take(&id, None).await;
                return Err(e);
            }
            eprintln!("[otsvetd] calls: answered over Otsvet, the sound over hands-free: {}", c.log());
            tokio::spawn(self.clone().bring_sound(id));
            return Ok(());
        }
        self.take(&id, None).await;
        self.luch(&id, &caps, CallCmd::answer(&c.id)).await?;
        eprintln!("[otsvetd] calls: answered over Otsvet: {}", c.log());
        if self.0.voice_on.load(Ordering::Relaxed) && caps.voice_net() {
            // Why not may be the phone's own words: for D-Bus (`Voice`), not for the log.
            if self.voice_start(&id, &c.id).await.is_err() {
                eprintln!(
                    "[otsvetd] calls: the voice did not start over Otsvet; it stays on the phone"
                );
            }
        }
        // Control only is never left at that: the voice is on the phone, and pairing is offered.
        let on_luch = lock(&self.0.phones)
            .get(&id)
            .is_some_and(|p| p.voice.is_some());
        if !on_luch {
            let hub = self.clone();
            tokio::spawn(async move { hub.offer_pair(&id, true).await });
        }
        Ok(())
    }

    /// Ends hands-free call of `c`, for a phone that does not end calls for a computer over Otsvet (a permission
    /// is missing on it) but is on this computer's hands-free link.
    async fn hf_hangup(&self, caps: &WelcomeCalls, c: &Call) -> Option<Result<(), String>> {
        if caps.mode() != proto::VOICE {
            return None;
        }
        let (t, hands) = self.hands().await;
        match (t, plan::on_call(&hands, caps.bt_name.as_deref(), c)) {
            (Some(t), Step::HfCall(path)) => Some(t.hangup(&path).await),
            _ => None,
        }
    }

    /// Declines a ringing call.
    pub async fn decline(&self, phone: &str, call: &str) -> Result<(), String> {
        let id = self.phone(phone, call, Call::ringing)?;
        let (c, caps) = self.call(&id, call, Call::ringing, "no call is ringing")?;
        if !c.ringing() {
            return Err("that call is not ringing".into());
        }
        if !caps.can("decline") {
            if let Some(done) = self.hf_hangup(&caps, &c).await {
                return done;
            }
        }
        self.luch(&id, &caps, CallCmd::decline(&c.id)).await
    }

    /// Ends call `call`; every call of the phone without one.
    pub async fn hangup(&self, phone: &str, call: &str) -> Result<(), String> {
        let live = |c: &Call| !c.ended();
        let id = self.phone(phone, call, live)?;
        if call.is_empty() {
            let caps = self.caps(&id)?;
            let done = self.luch(&id, &caps, CallCmd::hangup(None)).await;
            // A phone that cannot over Otsvet, or a call dialled over the hands-free link that the phone has not
            // told of yet: the link ends them.
            if done.is_err() && caps.mode() == proto::VOICE {
                let (t, hands) = self.hands().await;
                if let (Some(t), Some(g)) = (t, plan::gateway(&hands, caps.bt_name.as_deref())) {
                    return t.hangup_all(&g.path).await;
                }
            }
            return done;
        }
        let (c, caps) = self.call(&id, call, live, "there is no call")?;
        if !caps.can("hangup") {
            if let Some(done) = self.hf_hangup(&caps, &c).await {
                return done;
            }
        }
        self.luch(&id, &caps, CallCmd::hangup(Some(&c.id))).await
    }

    /// Dials `number` on the phone: through its hands-free gateway when this computer is one (the voice then comes
    /// here), else over Otsvet.
    pub async fn dial(&self, phone: &str, number: &str) -> Result<(), String> {
        let cmd = CallCmd::dial(number)?;
        let id = self.phone(phone, "", |_| false)?;
        let caps = self.caps(&id)?;
        // Taken before the link is made, so that it is not let go, and anew once it is there.
        let before = lock(&self.0.phones).get(&id).and_then(|p| p.taken);
        self.take(&id, Taken::now(false)).await;
        let (t, hands) = self.hands_for(&id, &caps).await;
        if let (Some(t), Step::HfGateway(g)) = (&t, plan::dial(&hands, caps.bt_name.as_deref())) {
            self.take(&id, Taken::now(false)).await;
            match t.dial(&g, cmd.number.as_deref().unwrap_or_default()).await {
                Ok(()) => {
                    eprintln!("[otsvetd] calls: dialled over Bluetooth hands-free: {cmd:?}");
                    return Ok(());
                }
                Err(e) => {
                    eprintln!("[otsvetd] calls: {e}; dialling over Otsvet");
                }
            }
        }
        self.take(&id, before).await;
        self.luch(&id, &caps, cmd.clone()).await?;
        eprintln!("[otsvetd] calls: dialled over Otsvet: {cmd:?}");
        Ok(())
    }

    /// DTMF tones in a call.
    pub async fn tones(&self, phone: &str, call: &str, tones: &str) -> Result<(), String> {
        let tones = proto::check_tones(tones)?;
        let talking = |c: &Call| c.state == proto::ACTIVE;
        let id = self.phone(phone, call, talking)?;
        let (c, caps) = self.call(&id, call, talking, "no call is active")?;
        // A link is not made for tones: a call on the phone stays there.
        let (t, hands) = if caps.mode() == proto::VOICE {
            self.hands().await
        } else {
            (None, Hands::default())
        };
        match plan::tones(&hands, caps.bt_name.as_deref(), caps.can("tones"), &c)? {
            Step::HfGateway(g) => match t {
                Some(t) => t.tones(&g, &tones).await,
                None => Err("the Bluetooth telephony service is gone".into()),
            },
            _ => self.luch(&id, &caps, CallCmd::tones(&c.id, &tones)?).await,
        }
    }

    /// Mutes or opens the phone's microphone in its call.
    pub async fn mute(&self, phone: &str, on: bool) -> Result<(), String> {
        let id = self.phone(phone, "", |c| !c.ended())?;
        let caps = self.caps(&id)?;
        // The voice over hands-free comes from this computer's microphone: muted here, so that nothing leaves.
        let address = lock(&self.0.phones)
            .get(&id)
            .and_then(|p| p.bt_device.as_deref()?.rsplit_once("dev_").map(|(_, a)| a.to_string()));
        let here = !cfg!(test) && level::mute_sent(address.as_deref(), on).await;
        let there = self.luch(&id, &caps, CallCmd::mute(on)).await;
        if here {
            if let Some(p) = lock(&self.0.phones).get_mut(&id) {
                p.muted = on;
                p.muted_here = on;
            }
            eprintln!("[otsvetd] calls: the microphone sent to the phone {}", if on { "muted" } else { "on again" });
            self.changed().await;
            return Ok(());
        }
        there
    }

    // ---------- the experimental voice over Otsvet ----------

    /// Starts the voice of call `call` over Otsvet: `call_voice` `start` with this computer's port, the phone's
    /// `ready` with its port and the two keys, then both streams (voice.rs).
    pub async fn voice_start(&self, id: &str, call: &str) -> Result<(), String> {
        let r = self.voice_start_now(id, call).await;
        if let Err(e) = &r {
            // Switched off here is the person's choice, not a failure.
            if !e.contains("switched off") {
                otsvet_proto::crash::error("voice", &format!("the voice over Otsvet did not start: {e}"));
            }
        }
        r
    }

    async fn voice_start_now(&self, id: &str, call: &str) -> Result<(), String> {
        const NOT: &str = "voice over Otsvet is not available";
        if !self.0.voice_on.load(Ordering::Relaxed) {
            return Err(format!(
                "{NOT}: it is experimental and switched off (VoiceOverOtsvet)"
            ));
        }
        let caps = self.caps(id)?;
        if !caps.voice_net() {
            return Err(format!(
                "{NOT}: the phone cannot hand a call's voice to Otsvet (it needs Shizuku and a modem that allows it)"
            ));
        }
        if lock(&self.0.phones)
            .get(id)
            .is_some_and(|p| p.voice.is_some())
        {
            return Err("the voice of a call runs over Otsvet already".into());
        }
        let real = lock(&self.0.pipes).is_none();
        let have =
            |e: &str| gstreamer::init().is_ok() && gstreamer::ElementFactory::find(e).is_some();
        // Opus first; plain samples to a phone that carries none (an Android phone), or where there is no Opus here.
        let mut up = if real && !(have("opusenc") && have("opusdec")) {
            voice::Format::PCM
        } else {
            voice::Format::OPUS
        };
        let t = self.target(id).await.ok_or("the phone is gone")?;
        let sock = voice::socket(t.addr.ip(), t.ifname.as_deref())
            .map_err(|e| format!("{NOT}: no UDP port ({e})"))?;
        let port = sock.local_addr().map_err(|e| e.to_string())?.port();
        let answer = loop {
            let start = CallVoice::start(call, port, up.audio());
            let v = self.cmd(id, start.to_value(), Wait::VoiceReady).await?;
            if v["t"] != "error" {
                break v;
            }
            if v["code"] == "codec" && !up.pcm {
                eprintln!("[otsvetd] calls: the phone carries no Opus: the voice is offered as plain samples");
                up = voice::Format::PCM;
                continue;
            }
            return Err(proto::refusal(&v));
        };
        let ready = CallVoice::read(&answer);
        let stop = || async {
            let _ = self
                .cmd(id, CallVoice::stop().to_value(), Wait::Refusal)
                .await;
        };
        let Some(down) = ready.audio.as_ref().and_then(voice::Format::of) else {
            stop().await;
            return Err(format!(
                "{NOT}: the phone sends its voice in a format otsvetd does not play"
            ));
        };
        let missing = voice::Pipes::missing(&up, &down);
        if real && !missing.is_empty() {
            stop().await;
            return Err(format!("{NOT}: GStreamer has no {}", missing.join(", ")));
        }
        use base64::Engine;
        let b64 = |k: &Option<String>| {
            k.as_deref()
                .and_then(|k| base64::engine::general_purpose::STANDARD.decode(k).ok())
                .filter(|k| k.len() == otsvet_proto::crypt::KEY)
        };
        let (Some(key), Some(key_up), Some(up_port)) =
            (b64(&ready.key), b64(&ready.key_up), ready.port)
        else {
            stop().await;
            return Err(format!("{NOT}: the phone's answer has no keys"));
        };
        let phone = SocketAddr::new(t.addr.ip(), up_port);
        let pipes = match *lock(&self.0.pipes) {
            Some(f) => f(&up, &down),
            None => voice::Pipes::real(&up, &down),
        };
        let session = tokio::task::spawn_blocking(move || {
            voice::Session::start(sock, phone, &key, &key_up, up, &pipes)
        })
        .await
        .map_err(|_| format!("{NOT}: the sound did not start"))?;
        let session = match session {
            Ok(s) => s,
            Err(e) => {
                stop().await;
                return Err(e);
            }
        };
        if let Some(p) = lock(&self.0.phones).get_mut(id) {
            p.voice = Some((call.to_string(), session));
        }
        // The hands-free link's own copy of the call silenced while this runs, again when it comes back mid-call.
        {
            let (hub, id) = (self.clone(), id.to_string());
            tokio::spawn(async move {
                loop {
                    let (running, address, muted) = {
                        let phones = lock(&hub.0.phones);
                        let Some(p) = phones.get(&id) else { break };
                        (p.voice.is_some(), bt_address(p), p.muted_here)
                    };
                    if cfg!(test) {
                        break;
                    }
                    level::hfp_quiet(address.as_deref(), running, muted).await;
                    if !running {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });
        }
        eprintln!(
            "[otsvetd] calls: the voice runs over Otsvet (experimental; up {}, down {})",
            if up.pcm { "pcm" } else { "opus" },
            if down.pcm { "pcm" } else { "opus" }
        );
        self.changed().await;
        Ok(())
    }

    /// Stops the voice over Otsvet of phone `id` and tells the phone.
    pub async fn voice_stop(&self, id: &str) -> Result<(), String> {
        if lock(&self.0.phones)
            .get(id)
            .is_none_or(|p| p.voice.is_none())
        {
            return Err("no call's voice runs over Otsvet".into());
        }
        let _ = self
            .cmd(id, CallVoice::stop().to_value(), Wait::Refusal)
            .await;
        self.voice_ended(id, "stopped here").await;
        self.changed().await;
        Ok(())
    }

    async fn voice_ended(&self, id: &str, why: &str) {
        let session = lock(&self.0.phones)
            .get_mut(id)
            .and_then(|p| p.voice.take());
        if let Some((_, s)) = session {
            eprintln!("[otsvetd] calls: the voice over Otsvet ended ({why})");
            // Stopping GStreamer and the stream's thread may take a moment.
            let _ = tokio::task::spawn_blocking(move || drop(s)).await;
        }
    }
}

/// The hands-free link of the phone named `bt_name`: by its device's address, else its name; for one that is `known`
/// only by its name, never just because it is the only link there is.
fn link_of<'a>(
    hands: &'a Hands,
    bt_name: Option<&str>,
    device: Option<&btpair::Device>,
    known: bool,
) -> Option<&'a plan::Gateway> {
    if let Some(d) = device.filter(|d| !d.address.is_empty()) {
        let same = |g: &&plan::Gateway| g.address.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(&d.address));
        if let Some(g) = hands.gateways.iter().find(same) {
            return Some(g);
        }
    }
    plan::gateway(hands, bt_name)
        .filter(|g| device.is_none() || g.address.is_none())
        .filter(|g| !known || g.name.is_some())
}

/// How a subscription's connection ended.
enum Lost {
    /// The receiver says nothing of calls to this computer (no phone, or the pairing is gone): no more tries.
    Off,
    /// The phone has calls off for this computer: it stays listed, without a connection.
    Idle,
    /// Lost; true when it had been up.
    Was(bool),
}

const OFF_HERE: &str = "calls are off for this computer on the phone: otsvetctl call setup";
const SHOWN_ONLY: &str =
    "shown only: this computer shows this phone's calls and takes none (otsvetctl call setup voice)";
const NOT_VOICE: &str = "this computer does not take this phone's calls";
const PAIR_HINT: &str = "to hear calls here, pair over Bluetooth: otsvetctl call pair";

/// A call's notification.
#[derive(Debug, PartialEq)]
pub struct Note {
    pub summary: String,
    pub body: String,
    /// Pairs of key and label, as org.freedesktop.Notifications takes them.
    pub actions: Vec<&'static str>,
    /// Ringing: urgent, until answered; else a missed call's, which stays.
    pub ringing: bool,
}

/// Who a call is with, for a person: the contact's name, else the number, else "Unknown caller". One plain line.
pub fn who(c: &Call) -> String {
    let line = |s: &String| otsvet_proto::short(s);
    c.name
        .as_ref()
        .map(line)
        .filter(|s| !s.is_empty())
        .or_else(|| c.number.as_ref().map(line).filter(|s| !s.is_empty()))
        .unwrap_or_else(|| "Unknown caller".into())
}

/// The notification for call `c` of the phone named `phone`: one with Answer and Decline while it rings, one that
/// stays when it was missed, none otherwise. The one place a number and a name are put on the screen.
pub fn note(phone: &str, c: &Call, caps: &WelcomeCalls) -> Option<Note> {
    let phone = match otsvet_proto::short(phone) {
        p if p.is_empty() => "the phone".to_string(),
        p => p,
    };
    // The number under the name; alone it is the title already.
    let mut parts: Vec<String> = Vec::new();
    if let (Some(_), Some(n)) = (&c.name, &c.number) {
        parts.push(otsvet_proto::short(n));
    }
    if let Some(l) = &c.line {
        parts.push(otsvet_proto::short(l));
    }
    parts.push(format!("on {phone}"));
    let body = crate::markup(&parts.join(" · "));
    if c.ringing() {
        Some(Note {
            summary: format!("Incoming call: {}", who(c)),
            body,
            actions: match (caps.mode(), caps.can("decline")) {
                (proto::VOICE, _) => vec!["answer", "Answer", "decline", "Decline"],
                // Shown only: nothing is answered here.
                (_, true) => vec!["decline", "Decline"],
                _ => Vec::new(),
            },
            ringing: true,
        })
    } else if c.missed() {
        Some(Note {
            summary: format!("Missed call: {}", who(c)),
            body,
            actions: Vec::new(),
            ringing: false,
        })
    } else {
        None
    }
}

/// `dev.otsvet.Calls1` (docs/calls.md).
pub struct Api(pub Hub);

fn failed<T>(r: Result<T, String>) -> fdo::Result<T> {
    r.map_err(fdo::Error::Failed)
}

#[interface(name = "dev.otsvet.Calls1")]
impl Api {
    /// Every call of every phone, a JSON array: `phone`, `phone_name`, `id`, `state`, `dir`, `end`, `number`,
    /// `name`, `line`, `muted`, `voice` (`hfp`, `otsvet` or `phone`), `voice_detail`, `can_take` (`TakeSound` can
    /// bring its sound here) and `can_return` (`ReturnSound` can give it back to the phone).
    async fn calls(&self) -> String {
        self.0.calls_json().await
    }

    /// The phones that tell this computer of calls, a JSON array; `mode` is `voice`, `notify` or `off`.
    async fn phones(&self) -> String {
        self.0.phones_json().await
    }

    /// Asks the phone for the setting `mode` (`voice`, `notify`, `off`) for this computer. The phone's person is
    /// asked there when it is more than it has (up to a minute). Gives the setting as it is afterwards.
    async fn setup(&self, phone: String, mode: String) -> fdo::Result<String> {
        failed(self.0.setup(&phone, &mode).await)
    }

    /// Pairs this computer's Bluetooth with the phone's over Otsvet and connects hands-free, then runs the voice
    /// check (up to two and a half minutes). A JSON report.
    async fn pair_bluetooth(&self, phone: String) -> fdo::Result<String> {
        failed(self.0.pair_bluetooth(&phone).await)
    }

    /// Checks, without a call, whether the phone's calls would have their voice here. A JSON report.
    async fn test_voice(&self, phone: String) -> fdo::Result<String> {
        failed(self.0.test_voice(&phone).await)
    }

    /// The phone's contacts that `query` finds in the copy kept here (by the start of a name's words, or by digits;
    /// empty: the favourites), at most `limit` numbers: a JSON array of `name`, `number`, `kind`, `star`. `phone`:
    /// its id or name, empty for the only one.
    async fn find_contacts(&self, phone: String, query: String, limit: u32) -> fdo::Result<String> {
        failed(self.0.find_contacts(&phone, &query, limit))
    }

    /// The phone's recent calls from the copy kept here, newest first: a JSON array of `number`, `name`, `dir`,
    /// `end` (`missed`, `declined`, `answered`), `at` (Unix seconds), `line`.
    async fn recent_calls(&self, phone: String) -> fdo::Result<String> {
        failed(self.0.recent_calls(&phone))
    }

    /// Asks every paired receiver again whether it is a phone with calls on for this computer.
    async fn refresh(&self) {
        let hub = self.0.clone();
        tokio::spawn(async move { hub.look(true).await });
    }

    async fn answer(&self, phone: String, call: String) -> fdo::Result<()> {
        failed(self.0.answer(&phone, &call).await)
    }

    /// Brings the sound of a call answered or dialled on the phone to this computer, until it ends (up to 10 s).
    async fn take_sound(&self, phone: String, call: String) -> fdo::Result<()> {
        failed(self.0.take_sound(&phone, &call).await)
    }

    /// Gives the sound of a call taken here back to the phone; the call goes on there.
    async fn return_sound(&self, phone: String, call: String) -> fdo::Result<()> {
        failed(self.0.return_sound(&phone, &call).await)
    }

    async fn decline(&self, phone: String, call: String) -> fdo::Result<()> {
        failed(self.0.decline(&phone, &call).await)
    }

    async fn hangup(&self, phone: String, call: String) -> fdo::Result<()> {
        failed(self.0.hangup(&phone, &call).await)
    }

    async fn dial(&self, phone: String, number: String) -> fdo::Result<()> {
        failed(self.0.dial(&phone, &number).await)
    }

    async fn send_tones(&self, phone: String, call: String, tones: String) -> fdo::Result<()> {
        failed(self.0.tones(&phone, &call, &tones).await)
    }

    async fn mute(&self, phone: String, on: bool) -> fdo::Result<()> {
        failed(self.0.mute(&phone, on).await)
    }

    /// Experimental: starts (`on`) or stops the voice of a call over Otsvet.
    async fn voice(&self, phone: String, call: String, on: bool) -> fdo::Result<()> {
        let live = |c: &Call| !c.ended();
        let id = failed(self.0.phone(&phone, &call, live))?;
        if !on {
            return failed(self.0.voice_stop(&id).await);
        }
        let (c, _) = failed(self.0.call(&id, &call, live, "there is no call"))?;
        failed(self.0.voice_start(&id, &c.id).await)
    }

    /// Experimental, off by default: a call answered over Otsvet has its voice carried over Otsvet too, with a phone
    /// that can (`voice` lists `otsvet`). Kept in `~/.config/otsvet/call-voice`.
    #[zbus(property)]
    fn voice_over_net(&self) -> bool {
        self.0 .0.voice_on.load(Ordering::Relaxed)
    }

    #[zbus(property)]
    fn set_voice_over_net(&self, on: bool) {
        self.0 .0.voice_on.store(on, Ordering::Relaxed);
        otsvet_proto::crash::set_context("voice_over_net", if on { "on" } else { "off" });
        if let Some(f) = voice_file() {
            let _ = if on {
                std::fs::write(f, "otsvet\n")
            } else {
                std::fs::remove_file(f)
            };
        }
    }

    /// The loudness of the call's voice of phone `phone` as heard (`heard`) and as sent (`sent`), each 0 (silence) to 1
    /// (full scale), by its RMS over the last 40 ms on a dB scale from -60 dB. Only while the voice is here.
    #[zbus(signal)]
    async fn levels(e: &SignalEmitter<'_>, phone: &str, heard: f64, sent: f64) -> zbus::Result<()>;

    /// The calls changed: `calls` is what `Calls` would say now.
    #[zbus(signal)]
    async fn calls_changed(e: &SignalEmitter<'_>, calls: &str) -> zbus::Result<()>;

    /// A phone came or went, or its setting, its pairing or its voice check changed: `phones` is what `Phones`
    /// would say now.
    #[zbus(signal)]
    async fn phones_changed(e: &SignalEmitter<'_>, phones: &str) -> zbus::Result<()>;
}
