//! The window that sets a phone up: the phones found, the code the phone shows, the calls allowed on the phone,
//! Bluetooth paired with the number both ends show, and the voice check; what failed, why, and a button to try again.
//! Pressed once, it goes on from step to step by itself. otsvetd does the work, on D-Bus.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

use adw::prelude::*;
use gtk::{gio, glib};
use serde_json::{json, Value};

use crate::phones::{self, problem, t, Phone, Stage};

const BUS: &str = "dev.otsvet.Otsvet1";
const OTSVET: (&str, &str) = ("/dev/otsvet/Otsvet1", "dev.otsvet.Otsvet1");
const CALLS: (&str, &str) = ("/dev/otsvet/Calls1", "dev.otsvet.Calls1");

#[derive(Default)]
struct State {
    phones: Vec<Phone>,
    /// The phone shown.
    chosen: Option<String>,
    /// Otsvet's pairing as `PairChanged` tells it, by phone.
    pairing: HashMap<String, Value>,
    /// What this window has asked for and waits on.
    busy: Option<(String, Stage)>,
    /// What failed last: the phone, the stage, the code and otsvetd's own words.
    failed: Option<(String, Stage, String, String)>,
    /// Goes on to the next step by itself.
    going: bool,
    /// otsvetd answers, and has told of the phones.
    service: bool,
    told: bool,
    demo: bool,
}

pub struct Setup {
    window: adw::ApplicationWindow,
    banner: adw::Banner,
    phones: gtk::ListBox,
    address: adw::EntryRow,
    address_error: gtk::Label,
    code_box: gtk::Box,
    code: gtk::Entry,
    key_box: gtk::Box,
    key: gtk::Label,
    of_phone: gtk::Box,
    steps: gtk::ListBox,
    check: gtk::ListBox,
    forget: gtk::ListBox,
    st: RefCell<State>,
    bus: RefCell<Option<gio::DBusConnection>>,
    /// Told whenever the phones changed: the dialer's banner.
    pub on_change: RefCell<Option<Box<dyn Fn(&[Phone])>>>,
    again: Cell<bool>,
    asking: Cell<bool>,
    me: Weak<Setup>,
}

fn list() -> gtk::ListBox {
    gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build()
}

fn heading(text: &str) -> gtk::Label {
    gtk::Label::builder().label(text).xalign(0.0).css_classes(["heading"]).build()
}

fn clear(l: &gtk::ListBox) {
    while let Some(r) = l.first_child() {
        l.remove(&r);
    }
}

fn row(title: &str, sub: &str) -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(glib::markup_escape_text(title).as_str())
        .subtitle(glib::markup_escape_text(sub).as_str())
        .build()
}

fn icon(name: &str, class: &str) -> gtk::Image {
    let i = gtk::Image::from_icon_name(name);
    if !class.is_empty() {
        i.add_css_class(class);
    }
    i
}

/// Beside a step: done, failed, being done, or its turn is to come.
fn mark(done: bool, failed: bool, busy: bool) -> gtk::Widget {
    if busy {
        adw::Spinner::builder().width_request(16).height_request(16).build().upcast()
    } else if failed {
        icon("dialog-warning-symbolic", "warning").upcast()
    } else if done {
        icon("object-select-symbolic", "success").upcast()
    } else {
        icon("media-record-symbolic", "dim-label").upcast()
    }
}

impl Setup {
    pub fn build(app: &adw::Application) -> Rc<Setup> {
        let banner = adw::Banner::builder().title(t("no_service")).button_label(t("start")).build();
        let phones = list();
        let address = adw::EntryRow::builder().title(t("address")).show_apply_button(true).build();
        let address_list = list();
        address_list.append(&address);
        let address_error = gtk::Label::builder()
            .label(t("add_failed"))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["error", "caption"])
            .visible(false)
            .build();

        let code = gtk::Entry::builder()
            .max_length(6)
            .width_chars(7)
            .max_width_chars(7)
            .halign(gtk::Align::Center)
            .xalign(0.5)
            .input_purpose(gtk::InputPurpose::Digits)
            .css_classes(["setup-code", "numeric"])
            .build();
        code.update_property(&[gtk::accessible::Property::Label(t("code_title"))]);
        let card = |title: &str| {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 10);
            b.add_css_class("card");
            b.add_css_class("setup-card");
            b.append(&gtk::Label::builder().label(title).css_classes(["heading"]).wrap(true).justify(gtk::Justification::Center).build());
            b.set_visible(false);
            b
        };
        let code_box = card(t("code_title"));
        code_box.append(&code);
        let key = gtk::Label::builder().css_classes(["setup-code", "numeric"]).selectable(false).build();
        let key_box = card(t("key_title"));
        key_box.append(&key);
        key_box.append(&gtk::Label::builder().label(t("key_sub")).wrap(true).justify(gtk::Justification::Center).css_classes(["dim-label"]).build());

        let steps = list();
        let check = list();
        let forget = list();
        let section = |title: &str, l: &gtk::ListBox| {
            let b = gtk::Box::new(gtk::Orientation::Vertical, 8);
            b.append(&heading(title));
            b.append(l);
            b
        };
        let of_phone = gtk::Box::new(gtk::Orientation::Vertical, 20);
        of_phone.append(&code_box);
        of_phone.append(&key_box);
        of_phone.append(&section(t("steps"), &steps));
        of_phone.append(&section(t("check"), &check));
        of_phone.append(&forget);

        let found = section(t("phones"), &phones);
        found.append(&address_list);
        found.append(&address_error);
        let all = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(20)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(16)
            .margin_end(16)
            .build();
        all.append(&found);
        all.append(&of_phone);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&adw::Clamp::builder().maximum_size(560).child(&all).build())
            .build();
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.add_top_bar(&banner);
        view.set_content(Some(&scroll));
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title(t("title"))
            .default_width(480)
            .default_height(720)
            .width_request(340)
            .height_request(360)
            .hide_on_close(true)
            .content(&view)
            .build();

        let s = Rc::new_cyclic(|me| Setup {
            window,
            banner,
            phones,
            address,
            address_error,
            code_box,
            code,
            key_box,
            key,
            of_phone,
            steps,
            check,
            forget,
            st: RefCell::new(State { service: true, ..Default::default() }),
            bus: RefCell::new(None),
            on_change: RefCell::new(None),
            again: Cell::new(false),
            asking: Cell::new(false),
            me: me.clone(),
        });
        let on = |f: fn(&Rc<Setup>)| {
            let me = s.me.clone();
            move || {
                if let Some(s) = me.upgrade() {
                    f(&s);
                }
            }
        };
        let f = on(|s| s.start_service());
        s.banner.connect_button_clicked(move |_| f());
        let f = on(|s| s.add());
        s.address.connect_apply(move |_| f());
        let f = on(|s| s.address_error.set_visible(false));
        s.address.connect_changed(move |_| f());
        // Six digits are the whole code: no button to press after them.
        let f = on(|s| {
            let typed: String = s.code.text().chars().filter(char::is_ascii_digit).collect();
            if typed.len() == 6 {
                s.send_code(typed);
            }
        });
        s.code.connect_changed(move |_| f());
        s.render();
        s
    }

    pub fn present(&self) {
        self.window.present();
    }

    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    /// otsvetd has told of the phones, and none is paired: there is nothing to dial with yet.
    pub fn nobody(&self) -> bool {
        let st = self.st.borrow();
        st.told && st.service && !st.demo && !st.phones.iter().any(|p| p.paired)
    }

    // ---------- otsvetd ----------

    /// Listens to otsvetd on `bus`, and asks how things stand.
    pub fn on_bus(self: &Rc<Self>, bus: &gio::DBusConnection) {
        *self.bus.borrow_mut() = Some(bus.clone());
        for (path, iface) in [OTSVET, CALLS] {
            let me = self.me.clone();
            #[allow(deprecated)]
            bus.signal_subscribe(Some(BUS), Some(iface), Some("PhonesChanged"), Some(path), None, gio::DBusSignalFlags::NONE, move |_, _, _, _, _, _| {
                if let Some(s) = me.upgrade() {
                    s.refresh();
                }
            });
        }
        let me = self.me.clone();
        #[allow(deprecated)]
        bus.signal_subscribe(Some(BUS), Some(OTSVET.1), Some("PairChanged"), Some(OTSVET.0), None, gio::DBusSignalFlags::NONE, move |_, _, _, _, _, p| {
            if let (Some(s), Some((id, state))) = (me.upgrade(), p.get::<(String, String)>()) {
                s.pair_changed(&id, serde_json::from_str(&state).unwrap_or_default());
            }
        });
        let me = self.me.clone();
        #[allow(deprecated)]
        bus.signal_subscribe(
            Some("org.freedesktop.DBus"),
            Some("org.freedesktop.DBus"),
            Some("NameOwnerChanged"),
            Some("/org/freedesktop/DBus"),
            Some(BUS),
            gio::DBusSignalFlags::NONE,
            move |_, _, _, _, _, _| {
                if let Some(s) = me.upgrade() {
                    // Whatever was going on went with the service.
                    s.st.borrow_mut().pairing.clear();
                    s.refresh();
                }
            },
        );
        self.refresh();
    }

    /// Calls otsvetd: its answer (a string, or nothing) or its reason.
    async fn ask(&self, to: (&'static str, &'static str), method: &'static str, args: Option<glib::Variant>, secs: i32) -> Result<String, String> {
        let bus = self.bus.borrow().clone().ok_or("no session bus")?;
        bus.call_future(Some(BUS), to.0, to.1, method, args.as_ref(), None, gio::DBusCallFlags::NONE, secs * 1000)
            .await
            .map(|v| v.get::<(String,)>().map(|(s,)| s).unwrap_or_default())
            .map_err(|e| e.message().split_once(": ").map_or(e.message().to_string(), |(_, m)| m.to_string()))
    }

    /// Both lists anew. Asked again meanwhile: once more after.
    fn refresh(self: &Rc<Self>) {
        if self.st.borrow().demo {
            return;
        }
        if self.asking.replace(true) {
            self.again.set(true);
            return;
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            loop {
                me.again.set(false);
                let found = me.ask(OTSVET, "Phones", None, 5).await;
                let calls = me.ask(CALLS, "Phones", None, 8).await;
                let rows = |s: &Result<String, String>| -> Vec<Value> {
                    s.as_ref().ok().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default()
                };
                me.told(phones::phones(&rows(&found), &rows(&calls)), found.is_ok());
                if !me.again.get() {
                    break;
                }
            }
            me.asking.set(false);
        });
    }

    fn told(self: &Rc<Self>, now: Vec<Phone>, service: bool) {
        let began = {
            let mut st = self.st.borrow_mut();
            // A Bluetooth pairing that began elsewhere (a notification, the phone) is shown here too.
            let began = now
                .iter()
                .find(|p| p.pairing && !st.phones.iter().any(|o| o.id == p.id && o.pairing))
                .map(|p| p.id.clone());
            st.phones = now;
            st.service = service;
            st.told = true;
            if let Some(id) = &began {
                st.chosen = Some(id.clone());
            }
            if !st.chosen.as_ref().is_some_and(|c| st.phones.iter().any(|p| &p.id == c)) {
                st.chosen = phones::first(&st.phones);
            }
            began
        };
        if let Some(f) = &*self.on_change.borrow() {
            f(&self.st.borrow().phones);
        }
        self.render();
        if began.is_some() {
            self.window.present();
        }
        self.go_on();
    }

    fn pair_changed(self: &Rc<Self>, id: &str, state: Value) {
        {
            let mut st = self.st.borrow_mut();
            if state["step"] == "failed" {
                st.failed = Some((
                    id.to_string(),
                    Stage::Pair,
                    state["code"].as_str().unwrap_or_default().into(),
                    state["reason"].as_str().unwrap_or_default().into(),
                ));
                st.going = false;
            }
            st.pairing.insert(id.to_string(), state.clone());
        }
        self.code.set_text("");
        self.code.set_sensitive(true);
        self.render();
        if state["step"] == "code" && self.st.borrow().chosen.as_deref() == Some(id) {
            self.window.present();
            self.code.grab_focus();
        }
        self.refresh();
    }

    // ---------- what is done ----------

    /// The next step of the phone shown, when the person has set it going and nothing else is on.
    fn go_on(self: &Rc<Self>) {
        let next = {
            let st = self.st.borrow();
            if !st.going || st.busy.is_some() {
                return;
            }
            let Some(p) = st.phones.iter().find(|p| Some(&p.id) == st.chosen.as_ref()) else { return };
            match p.next() {
                // Paired just now: its calls' connection comes a moment later.
                Some(Stage::Allow | Stage::Bluetooth) if !p.reached => return,
                Some(Stage::Pair) | None => None,
                s => s,
            }
        };
        match next {
            Some(s) => self.run(s),
            None if self.shown().is_some_and(|p| p.next().is_none()) => self.st.borrow_mut().going = false,
            None => {}
        }
    }

    fn shown(&self) -> Option<Phone> {
        let st = self.st.borrow();
        st.phones.iter().find(|p| Some(&p.id) == st.chosen.as_ref()).cloned()
    }

    fn begin(self: &Rc<Self>, s: Stage) {
        self.st.borrow_mut().going = s != Stage::Check;
        self.run(s);
    }

    fn run(self: &Rc<Self>, stage: Stage) {
        let Some(p) = self.shown() else { return };
        {
            let mut st = self.st.borrow_mut();
            if st.busy.is_some() || st.demo {
                return;
            }
            st.busy = Some((p.id.clone(), stage));
            st.failed = None;
        }
        self.render();
        let me = self.clone();
        glib::spawn_future_local(async move {
            let id = p.id.clone();
            let one = Some((id.clone(),).to_variant());
            let failed: Option<(String, String)> = match stage {
                // What fails here comes as PairChanged; only a service that is gone does not.
                Stage::Pair => me.ask(OTSVET, "Pair", one, 25).await.err().map(|e| {
                    let st = me.st.borrow();
                    let told = st.failed.as_ref().filter(|f| f.0 == id && f.1 == Stage::Pair);
                    told.map_or(("broken".into(), e), |f| (f.2.clone(), f.3.clone()))
                }),
                // The phone's person has a minute to answer.
                Stage::Allow => me
                    .ask(CALLS, "Setup", Some((id.clone(), "voice").to_variant()), 95)
                    .await
                    .err()
                    .map(|e| (phones::setup_code(&e).into(), e)),
                // Two minutes for the pairing, then the link and the check.
                Stage::Bluetooth => match me.ask(CALLS, "PairBluetooth", one, 240).await {
                    Err(e) => Some((String::new(), e)),
                    Ok(r) => {
                        let r: Value = serde_json::from_str(&r).unwrap_or_default();
                        (r["paired"] != true).then(|| {
                            (r["code"].as_str().unwrap_or_default().into(), r["detail"].as_str().unwrap_or_default().into())
                        })
                    }
                },
                Stage::Check => me.ask(CALLS, "TestVoice", one, 60).await.err().map(|e| (String::new(), e)),
            };
            {
                let mut st = me.st.borrow_mut();
                st.busy = None;
                if let Some((code, detail)) = failed {
                    st.going = false;
                    st.failed = Some((id, stage, code, detail));
                }
            }
            me.render();
            me.refresh();
        });
    }

    fn send_code(self: &Rc<Self>, code: String) {
        let Some(p) = self.shown() else { return };
        if self.st.borrow().demo {
            return;
        }
        self.code.set_sensitive(false);
        let me = self.clone();
        glib::spawn_future_local(async move {
            // Right or wrong comes as PairChanged too.
            let r = me.ask(OTSVET, "PairCode", Some((p.id.clone(), code).to_variant()), 30).await;
            me.code.set_sensitive(true);
            if r.is_ok() {
                // Typed here or not, the rest follows.
                me.st.borrow_mut().going = true;
            }
            me.refresh();
        });
    }

    fn add(self: &Rc<Self>) {
        let typed = self.address.text().trim().to_string();
        if typed.is_empty() || self.st.borrow().demo {
            return;
        }
        let me = self.clone();
        glib::spawn_future_local(async move {
            match me.ask(OTSVET, "Add", Some((typed,).to_variant()), 20).await {
                Ok(id) => {
                    me.address.set_text("");
                    me.st.borrow_mut().chosen = Some(id);
                    me.refresh();
                }
                Err(_) => me.address_error.set_visible(true),
            }
        });
    }

    fn ask_forget(self: &Rc<Self>) {
        let Some(p) = self.shown() else { return };
        let d = adw::AlertDialog::new(Some(&format!("{}: {}?", p.name, t("forget_do").to_lowercase())), Some(t("forget_sub")));
        d.add_responses(&[("cancel", t("cancel")), ("forget", t("forget_do"))]);
        d.set_response_appearance("forget", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        d.set_close_response("cancel");
        let me = self.clone();
        d.connect_response(Some("forget"), move |_, _| {
            let (me, id) = (me.clone(), p.id.clone());
            if me.st.borrow().demo {
                return;
            }
            glib::spawn_future_local(async move {
                let _ = me.ask(OTSVET, "Forget", Some((id.clone(),).to_variant()), 10).await;
                {
                    let mut st = me.st.borrow_mut();
                    st.pairing.remove(&id);
                    st.failed = None;
                    st.going = false;
                }
                me.refresh();
            });
        });
        d.present(Some(&self.window));
    }

    fn start_service(self: &Rc<Self>) {
        let started = gio::Subprocess::newv(
            &["systemctl", "--user", "start", "otsvetd.service"].map(std::ffi::OsStr::new),
            gio::SubprocessFlags::NONE,
        );
        if let Err(e) = started {
            eprintln!("otsvet-call: otsvetd could not be started: {e}");
        }
    }

    fn bluetooth_settings(&self) {
        // GNOME's page; elsewhere nothing opens, and the words say what to do.
        let shown = gio::Subprocess::newv(
            &["gnome-control-center", "bluetooth"].map(std::ffi::OsStr::new),
            gio::SubprocessFlags::STDERR_SILENCE,
        );
        if let Err(e) = shown {
            eprintln!("otsvet-call: no Bluetooth settings to open: {e}");
        }
    }

    // ---------- what is shown ----------

    fn button(self: &Rc<Self>, label: &str, main: bool, f: impl Fn(&Rc<Setup>) + 'static) -> gtk::Button {
        let b = gtk::Button::builder().label(label).valign(gtk::Align::Center).build();
        if main {
            b.add_css_class("suggested-action");
        }
        let me = self.me.clone();
        b.connect_clicked(move |_| {
            if let Some(s) = me.upgrade() {
                f(&s);
            }
        });
        b
    }

    fn render(self: &Rc<Self>) {
        let st = self.st.borrow();
        self.banner.set_revealed(!st.service);
        clear(&self.phones);
        if st.phones.is_empty() {
            let r = row(t("looking"), t("looking_sub"));
            r.set_subtitle_lines(0);
            r.add_prefix(&adw::Spinner::builder().width_request(16).height_request(16).build());
            self.phones.append(&r);
        }
        for p in &st.phones {
            let r = row(&p.name, &format!("{} · {}", p.address, t(if p.paired { "paired" } else { "not_paired" })));
            r.add_prefix(&icon("phone-symbolic", ""));
            if Some(&p.id) == st.chosen.as_ref() && st.phones.len() > 1 {
                r.add_suffix(&icon("object-select-symbolic", "accent"));
            }
            r.set_activatable(st.phones.len() > 1);
            // One of several, not the one shown: chosen and paired with one press.
            if !p.paired && Some(&p.id) != st.chosen.as_ref() && st.busy.is_none() {
                let id = p.id.clone();
                r.add_suffix(&self.button(t("pair"), false, move |s| {
                    s.st.borrow_mut().chosen = Some(id.clone());
                    s.begin(Stage::Pair);
                }));
            }
            let (me, id) = (self.me.clone(), p.id.clone());
            r.connect_activated(move |_| {
                if let Some(s) = me.upgrade() {
                    {
                        let mut st = s.st.borrow_mut();
                        st.chosen = Some(id.clone());
                        st.going = false;
                    }
                    s.render();
                }
            });
            self.phones.append(&r);
        }
        let shown = st.phones.iter().find(|p| Some(&p.id) == st.chosen.as_ref());
        self.of_phone.set_visible(shown.is_some());
        let Some(p) = shown else { return };

        let code = st.pairing.get(&p.id).is_some_and(|s| s["step"] == "code") && !p.paired;
        self.code_box.set_visible(code);
        self.key_box.set_visible(p.pairing && p.step == "confirm" && p.passkey.is_some());
        self.key.set_label(&phones::spaced(p.passkey.as_deref().unwrap_or_default()));

        let busy = st.busy.as_ref().filter(|(id, _)| id == &p.id).map(|(_, s)| *s);
        let idle = st.busy.is_none() && !p.pairing && !code;
        clear(&self.steps);
        for stage in [Stage::Pair, Stage::Allow, Stage::Bluetooth] {
            self.steps.append(&self.step_row(&st, p, stage, busy, code, idle));
        }
        clear(&self.check);
        self.check_rows(&st, p, busy, idle);
        clear(&self.forget);
        self.forget.set_visible(p.paired || st.failed.as_ref().is_some_and(|f| f.0 == p.id && f.2 == "changed"));
        let r = row(t("forget"), t("forget_sub"));
        r.set_subtitle_lines(0);
        r.add_css_class("error");
        r.set_activatable(true);
        let me = self.me.clone();
        r.connect_activated(move |_| {
            if let Some(s) = me.upgrade() {
                s.ask_forget();
            }
        });
        self.forget.append(&r);
    }

    fn step_row(self: &Rc<Self>, st: &State, p: &Phone, stage: Stage, busy: Option<Stage>, code: bool, idle: bool) -> adw::ActionRow {
        let done = p.done(stage);
        let turn = p.next() == Some(stage);
        let on = busy == Some(stage) || (stage == Stage::Bluetooth && p.pairing) || (stage == Stage::Pair && code);
        let failed = st.failed.as_ref().filter(|f| f.0 == p.id && f.1 == stage && turn && !on);
        // Bluetooth forgotten by the phone is a failure nobody has tried to mend yet.
        let forgotten = stage == Stage::Bluetooth && turn && !on && p.bond == "forgotten" && failed.is_none();
        let (title, sub) = match stage {
            Stage::Pair => (t("s_pair"), if code { t("s_pair_code") } else if on { t("s_pair_busy") } else { t("s_pair_sub") }),
            Stage::Allow => (
                t("s_allow"),
                if on {
                    t("s_allow_busy")
                } else if turn && !p.reached {
                    t("s_allow_wait")
                } else if p.mode == "notify" {
                    t("s_allow_notify")
                } else {
                    t("s_allow_sub")
                },
            ),
            _ => (
                t("s_bt"),
                match (on, p.step.as_str()) {
                    (false, _) => t("s_bt_sub"),
                    (_, "window") => t("b_window"),
                    (_, "confirm") => t("b_confirm"),
                    (_, "bonded") => t("b_bonded"),
                    (_, "connect") => t("b_connect"),
                    (_, "check") => t("b_check"),
                    _ => t("b_ask"),
                },
            ),
        };
        let sub = match failed {
            Some((_, _, code, detail)) => problem(stage, code, detail),
            None if forgotten => problem(stage, "forgotten", ""),
            None if done && !on => t("done").to_string(),
            None => sub.to_string(),
        };
        let r = row(title, &sub);
        r.set_subtitle_lines(0);
        r.add_prefix(&mark(done, failed.is_some() || forgotten, on));
        let bad = failed.is_some() || forgotten;
        if turn && idle && (stage == Stage::Pair || p.reached) {
            if failed.is_some_and(|f| phones::wants_settings(&f.2)) && stage == Stage::Bluetooth {
                let b = self.button("", false, |s| s.bluetooth_settings());
                b.set_icon_name("bluetooth-active-symbolic");
                b.set_tooltip_text(Some(t("settings")));
                r.add_suffix(&b);
            }
            let label = match stage {
                _ if forgotten => t("repair"),
                _ if bad => t("again"),
                Stage::Allow => t("allow"),
                _ => t("pair"),
            };
            r.add_suffix(&self.button(label, true, move |s| s.begin(stage)));
        }
        // A step whose turn is not yet is there to be seen, not pressed.
        r.set_sensitive(done || turn || on);
        r
    }

    fn check_rows(self: &Rc<Self>, st: &State, p: &Phone, busy: Option<Stage>, idle: bool) {
        let on = busy == Some(Stage::Check) || (p.pairing && p.step == "check");
        let ready = p.next().is_none();
        let failed = st.failed.as_ref().filter(|f| f.0 == p.id && f.1 == Stage::Check && !on);
        // A check of before says nothing of a phone that is to be set up anew.
        let report = Some(&p.check).filter(|c| c.is_object() && ready && !on);
        let ok = report.is_some_and(|c| c["ok"] == true);
        let sub = match (on, failed, report) {
            (true, ..) => t("check_busy").to_string(),
            (_, Some((_, _, code, detail)), _) => problem(Stage::Check, code, detail),
            (_, _, Some(_)) => t(if ok { "check_ok" } else { "check_bad" }).to_string(),
            _ => t("check_none").to_string(),
        };
        let head = row(t("check"), &sub);
        head.set_subtitle_lines(0);
        head.add_prefix(&mark(ok, failed.is_some() || (report.is_some() && !ok), on));
        head.set_sensitive(ready || on);
        if ready && idle {
            head.add_suffix(&self.button(t(if report.is_some() { "again" } else { "check_run" }), false, |s| s.begin(Stage::Check)));
        }
        self.check.append(&head);
        for s in report.and_then(|c| c["steps"].as_array()).into_iter().flatten() {
            let (step, status) = (s["step"].as_str().unwrap_or_default(), s["status"].as_str().unwrap_or_default());
            let title = match step {
                "bluetooth" => t("c_bluetooth"),
                "telephony" => t("c_telephony"),
                "pipewire" => t("c_pipewire"),
                "phone" => t("c_phone"),
                "audio" => t("c_audio"),
                other => other,
            };
            let detail = s["detail"].as_str().unwrap_or_default();
            let bad = status == "fail";
            let sub = match (status, step) {
                ("fail", _) => problem(Stage::Check, s["code"].as_str().unwrap_or_default(), detail),
                ("skipped", "audio") => t("c_audio_sub").to_string(),
                ("skipped", _) => t("c_skipped").to_string(),
                _ => String::new(),
            };
            let r = row(title, &sub);
            r.set_subtitle_lines(0);
            r.set_tooltip_text(Some(detail).filter(|d| !d.is_empty()));
            r.add_prefix(&mark(status == "pass", bad, false));
            // Paired on both ends and still no link: pairing anew is what is left to try.
            if bad && step == "bluetooth" && idle && s["code"] != "no_bluetooth" {
                r.add_suffix(&self.button(t("repair"), true, |s| s.begin(Stage::Bluetooth)));
            } else if bad && step == "bluetooth" && idle {
                r.add_suffix(&self.button(t("settings"), true, |s| s.bluetooth_settings()));
            }
            self.check.append(&r);
        }
    }

    // ---------- a look at it without a phone ----------

    /// `--demo-setup STATE`: made-up phones; nothing goes to otsvetd.
    pub fn demo(self: &Rc<Self>, state: &str) {
        let paired = !matches!(state, "found" | "several" | "code" | "wrong");
        let found = json!({"id": "a", "name": "Pixel 8", "address": "192.0.2.20", "paired": paired});
        let other = json!({"id": "b", "name": "OnePlus 6", "address": "192.0.2.31", "paired": false});
        let steps = |bt: (&str, &str), link: (&str, &str)| {
            json!([
                {"step": "bluetooth", "status": bt.0, "code": bt.1}, {"step": "telephony", "status": link.0, "code": link.1},
                {"step": "pipewire", "status": if link.0 == "pass" { "pass" } else { "skipped" }, "code": ""},
                {"step": "phone", "status": link.0, "code": if link.1.is_empty() { "" } else { "no_link" }},
                {"step": "audio", "status": "skipped", "code": ""},
            ])
        };
        let mut c = json!({"id": "a", "mode": "voice", "connected": true, "pairing": false, "bond": "none"});
        match state {
            "allow" => (c["mode"], c["connected"]) = (json!("off"), json!(false)),
            "passkey" => (c["pairing"], c["pair_step"]) = (json!(true), json!({"step": "confirm", "passkey": "482915"})),
            "forgotten" => c["bond"] = json!("forgotten"),
            "ok" => (c["bond"], c["hfp_check"]) = (json!("paired"), json!({"ok": true, "steps": steps(("pass", ""), ("pass", ""))})),
            "bad" => {
                (c["bond"], c["hfp_check"]) =
                    (json!("paired"), json!({"ok": false, "steps": steps(("fail", "not_connected"), ("fail", "no_gateway"))}))
            }
            _ => {}
        }
        let list = match state {
            "empty" => vec![],
            "found" | "several" => phones::phones(&[found, other], &[]),
            _ => phones::phones(&[found], &[c]),
        };
        {
            let mut st = self.st.borrow_mut();
            st.demo = true;
            st.chosen = (!matches!(state, "empty" | "several")).then(|| "a".to_string());
            st.phones = list;
            let mut fail = |stage, code: &str| st.failed = Some(("a".into(), stage, code.into(), String::new()));
            match state {
                "wrong" => fail(Stage::Pair, "wrong_code"),
                "keeps" => fail(Stage::Bluetooth, "phone_keeps"),
                "allow" => st.busy = Some(("a".into(), Stage::Allow)),
                "code" => {
                    st.pairing.insert("a".into(), json!({"step": "code"}));
                }
                _ => {}
            }
        }
        self.render();
        self.window.present();
    }
}
