//! otsvet-call: the window of a phone's call on this computer, GTK 4 and libadwaita. Who (avatar and name), how
//! long, the voice heard (left half) and sent (right half), mute, keypad, hang up; answer and decline when it rings.
//! It runs in the session (`--service`) and comes up by itself when a call rings or is made; `--call tel:…` opens it
//! with a number to call (nothing is dialled until Call is pressed); `--setup` opens the window that pairs a phone
//! (setup.rs). Everything goes through otsvetd on D-Bus.

mod model;
mod phones;
mod setup;

use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    time::{Duration, Instant},
};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use model::{words, Shown};

const APP_ID: &str = "dev.otsvet.Call";
const BUS: &str = "dev.otsvet.Otsvet1";
const PATH: &str = "/dev/otsvet/Calls1";
const IFACE: &str = "dev.otsvet.Calls1";
/// Bars on each half of the voice.
const BARS: usize = 18;

const CSS: &str = r#"
.otsvet-call { padding: 18px 20px 20px 20px; }
.otsvet-call .call-button { min-width: 54px; min-height: 54px; padding: 0; }
.otsvet-call .call-button image { -gtk-icon-size: 22px; }
.otsvet-call button.answer { background-color: @success_bg_color; color: @success_fg_color; }
.otsvet-call button.end { background-color: @destructive_bg_color; color: @destructive_fg_color; }
.otsvet-call button.end:hover { filter: brightness(1.08); }
.otsvet-call button.end:active { filter: brightness(0.92); }
.otsvet-call button.answer:hover { filter: brightness(1.08); }
.otsvet-call button.answer:active { filter: brightness(0.92); }
.otsvet-call togglebutton.call-button:checked { background-color: @window_fg_color; color: @window_bg_color; }
.otsvet-call .number { font-size: 1.9em; font-weight: 300; min-height: 1.5em; }
.otsvet-call .number-name { opacity: 0.7; min-height: 1.3em; }
.otsvet-call .keypad button { min-width: 64px; min-height: 46px; padding: 2px 0; }
.otsvet-call .keypad .digit { font-size: 1.35em; font-weight: 500; }
.otsvet-call .keypad .letters { font-size: 0.62em; opacity: 0.6; letter-spacing: 1px; }
.otsvet-call .typed { font-size: 1.4em; font-feature-settings: "tnum"; min-height: 1.6em; }
.setup-card { padding: 18px 16px; }
.setup-code { font-size: 2.1em; font-weight: 600; letter-spacing: 4px; }
.otsvet-call .call-name { font-weight: 700; font-size: 1.25em; }
"#;

#[derive(Default)]
struct State {
    shown: Option<Shown>,
    /// The voice heard and sent, newest first.
    heard: VecDeque<f32>,
    sent: VecDeque<f32>,
    /// The last levels told, and when.
    level: (f32, f32, Option<Instant>),
    /// A number to call (`--call`), not dialled yet.
    to_dial: Option<String>,
    /// "Call ended" is shown until then.
    ended_until: Option<Instant>,
    /// An error shown in place of the note until then.
    error: Option<(String, Instant)>,
    /// Tones typed in this call.
    typed: String,
    /// Keys pressed while the call was still being dialled: sent as tones once it is answered.
    pending: String,
    /// The sound is being moved (`TakeSound`, `ReturnSound`): not asked twice.
    taking: bool,
    /// A demo call (`--demo`): nothing goes to otsvetd.
    demo: bool,
    /// The dialer is open: search the contacts, the recent calls, a number.
    dialer: bool,
    /// The newest search asked; older answers are dropped.
    asked: u32,
    /// The number typed on the dialer's keypad.
    number: String,
    /// The newest name looked up for it.
    named: u32,
}

struct Ui {
    window: adw::ApplicationWindow,
    avatar: adw::Avatar,
    name: gtk::Label,
    sub: gtk::Label,
    note: gtk::Label,
    wave: gtk::DrawingArea,
    keypad: gtk::Revealer,
    typed: gtk::Label,
    mute: gtk::ToggleButton,
    keys: gtk::ToggleButton,
    take: gtk::Button,
    give_back: gtk::Button,
    hang_up: gtk::Button,
    decline: gtk::Button,
    answer: gtk::Button,
    call: gtk::Button,
    cancel: gtk::Button,
    controls: gtk::WindowControls,
    top: gtk::Box,
    buttons: gtk::Box,
    dialer: gtk::Box,
    trouble: adw::Banner,
    setup: Rc<setup::Setup>,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    pages: gtk::Stack,
    number: gtk::Label,
    number_name: gtk::Label,
    st: RefCell<State>,
    bus: RefCell<Option<gio::DBusConnection>>,
    /// Itself, for what comes back later.
    me: std::rc::Weak<Ui>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn round_button(icon: &str, tip: &str, classes: &[&str]) -> gtk::Button {
    let b = gtk::Button::from_icon_name(icon);
    b.set_tooltip_text(Some(tip));
    b.add_css_class("circular");
    b.add_css_class("call-button");
    for c in classes {
        b.add_css_class(c);
    }
    b.set_halign(gtk::Align::Center);
    b.update_property(&[gtk::accessible::Property::Label(tip)]);
    b
}

fn round_toggle(icon: &str, tip: &str) -> gtk::ToggleButton {
    let b = gtk::ToggleButton::new();
    b.set_icon_name(icon);
    b.set_tooltip_text(Some(tip));
    b.add_css_class("circular");
    b.add_css_class("call-button");
    b.set_halign(gtk::Align::Center);
    b.update_property(&[gtk::accessible::Property::Label(tip)]);
    b
}

const KEYS: [(&str, &str); 12] = [
    ("1", ""),
    ("2", "ABC"),
    ("3", "DEF"),
    ("4", "GHI"),
    ("5", "JKL"),
    ("6", "MNO"),
    ("7", "PQRS"),
    ("8", "TUV"),
    ("9", "WXYZ"),
    ("*", ""),
    ("0", "+"),
    ("#", ""),
];

impl Ui {
    fn build(app: &adw::Application) -> Rc<Ui> {
        let w = words();
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Otsvet")
            .default_width(440)
            .resizable(false)
            .hide_on_close(true)
            .build();

        let avatar = adw::Avatar::new(56, None, true);
        avatar.set_valign(gtk::Align::Center);
        let name = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(20)
            .css_classes(["call-name"])
            .build();
        // The number is never cut: the line wraps when it does not fit.
        let sub = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .css_classes(["dim-label", "numeric"])
            .build();
        let note = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption"])
            .visible(false)
            .build();
        let texts = gtk::Box::new(gtk::Orientation::Vertical, 2);
        texts.set_valign(gtk::Align::Center);
        texts.set_hexpand(true);
        texts.append(&name);
        texts.append(&sub);
        texts.append(&note);
        let wave = gtk::DrawingArea::builder()
            .content_width(150)
            .content_height(40)
            .valign(gtk::Align::Center)
            .build();
        wave.update_property(&[gtk::accessible::Property::Label("Voice")]);
        let top = gtk::Box::new(gtk::Orientation::Horizontal, 14);
        top.append(&avatar);
        top.append(&texts);
        top.append(&wave);

        // The keypad, above the buttons.
        let typed = gtk::Label::builder().css_classes(["typed", "numeric"]).ellipsize(gtk::pango::EllipsizeMode::Start).build();
        let grid = gtk::Grid::builder()
            .row_spacing(8)
            .column_spacing(14)
            .halign(gtk::Align::Center)
            .css_classes(["keypad"])
            .build();
        let pad = gtk::Box::new(gtk::Orientation::Vertical, 8);
        pad.set_margin_top(4);
        pad.append(&typed);
        pad.append(&grid);
        let keypad = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .child(&pad)
            .build();

        let mute = round_toggle("microphone-disabled-symbolic", w.mute);
        let keys = round_toggle("input-dialpad-symbolic", w.keypad);
        let take = round_button("audio-speakers-symbolic", w.take, &[]);
        let give_back = round_button("phone-symbolic", w.give_back, &[]);
        let hang_up = round_button("call-stop-symbolic", w.hang_up, &["end"]);
        let decline = round_button("call-stop-symbolic", w.decline, &["end"]);
        let answer = round_button("call-start-symbolic", w.answer, &["answer"]);
        let call = round_button("call-start-symbolic", w.call, &["answer"]);
        let cancel = round_button("window-close-symbolic", "Cancel", &[]);
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        buttons.set_homogeneous(true);
        for b in [mute.upcast_ref::<gtk::Widget>(), keys.upcast_ref(), take.upcast_ref(), give_back.upcast_ref(), cancel.upcast_ref(), decline.upcast_ref(), answer.upcast_ref(), call.upcast_ref(), hang_up.upcast_ref()] {
            buttons.append(b);
        }

        // The dialer: a name or a number, the contacts found or the recent calls; a row calls.
        let search = gtk::SearchEntry::builder().placeholder_text(w.search).hexpand(true).build();
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(320)
            .max_content_height(320)
            .child(&list)
            .build();
        let contacts = gtk::Box::new(gtk::Orientation::Vertical, 12);
        contacts.append(&search);
        contacts.append(&scroll);

        // The keypad page: the number typed, whose it is, the keys, erase and call.
        let number = gtk::Label::builder()
            .css_classes(["number", "numeric"])
            .ellipsize(gtk::pango::EllipsizeMode::Start)
            .selectable(false)
            .build();
        let number_name = gtk::Label::builder().css_classes(["number-name"]).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let dial_grid = gtk::Grid::builder()
            .row_spacing(8)
            .column_spacing(14)
            .halign(gtk::Align::Center)
            .css_classes(["keypad"])
            .build();
        let dial_call = round_button("call-start-symbolic", w.call, &["answer"]);
        let erase = gtk::Button::from_icon_name("edit-clear-symbolic");
        erase.add_css_class("flat");
        erase.add_css_class("circular");
        erase.set_valign(gtk::Align::Center);
        erase.set_tooltip_text(Some(w.erase));
        let dial_row = gtk::CenterBox::new();
        dial_row.set_center_widget(Some(&dial_call));
        dial_row.set_end_widget(Some(&erase));
        dial_row.set_margin_start(64);
        dial_row.set_margin_end(64);
        let dial_page = gtk::Box::new(gtk::Orientation::Vertical, 8);
        dial_page.append(&number);
        dial_page.append(&number_name);
        dial_page.append(&dial_grid);
        dial_page.append(&dial_row);

        let pages = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vhomogeneous(false).build();
        pages.add_titled(&dial_page, Some("keypad"), w.keypad_tab);
        pages.add_titled(&contacts, Some("contacts"), w.contacts_tab);
        let switcher = gtk::StackSwitcher::builder().stack(&pages).halign(gtk::Align::Center).build();
        // The phone's own window beside the pages, and what is wrong with it over them.
        let phone = gtk::Button::from_icon_name("phone-symbolic");
        phone.add_css_class("flat");
        phone.add_css_class("circular");
        phone.set_tooltip_text(Some(phones::t("title")));
        phone.update_property(&[gtk::accessible::Property::Label(phones::t("title"))]);
        let head = gtk::CenterBox::new();
        head.set_start_widget(Some(&phone));
        head.set_center_widget(Some(&switcher));
        let trouble = adw::Banner::builder().button_label(phones::t("set_up")).build();
        let dialer = gtk::Box::new(gtk::Orientation::Vertical, 12);
        dialer.append(&head);
        dialer.append(&trouble);
        dialer.append(&pages);
        dialer.set_visible(false);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 16);
        root.add_css_class("otsvet-call");
        root.append(&top);
        root.append(&keypad);
        root.append(&buttons);
        root.append(&dialer);
        // The whole window drags, as a header bar would.
        let handle = gtk::WindowHandle::new();
        handle.set_child(Some(&root));
        // The window's own buttons (as the desktop lays them out), in the corner, only while no call is on: a call
        // is not closed, it is hung up.
        let controls = gtk::WindowControls::builder()
            .side(gtk::PackType::End)
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(6)
            .margin_end(6)
            .build();
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&handle));
        overlay.add_overlay(&controls);
        controls.set_visible(false);
        window.set_content(Some(&overlay));

        let ui = Rc::new_cyclic(|me| Ui {
            window,
            avatar,
            name,
            sub,
            note,
            wave,
            keypad,
            typed,
            mute,
            keys,
            take,
            give_back,
            hang_up,
            decline,
            answer,
            call,
            cancel,
            controls,
            top,
            buttons,
            dialer,
            trouble,
            setup: setup::Setup::build(app),
            search,
            list,
            pages,
            number,
            number_name,
            st: RefCell::new(State {
                heard: VecDeque::from(vec![0.0; BARS]),
                sent: VecDeque::from(vec![0.0; BARS]),
                ..Default::default()
            }),
            bus: RefCell::new(None),
            me: me.clone(),
        });

        {
            let s = Rc::downgrade(&ui.setup);
            let open = move || {
                if let Some(s) = s.upgrade() {
                    s.present();
                }
            };
            let o = open.clone();
            phone.connect_clicked(move |_| o());
            ui.trouble.connect_button_clicked(move |_| open());
            let u = Rc::downgrade(&ui);
            *ui.setup.on_change.borrow_mut() = Some(Box::new(move |p| {
                if let Some(u) = u.upgrade() {
                    let wrong = phones::trouble(p).filter(|_| !u.st.borrow().demo);
                    u.trouble.set_title(wrong.unwrap_or_default());
                    u.trouble.set_revealed(wrong.is_some());
                }
            }));
        }
        for (i, (d, letters)) in KEYS.iter().enumerate() {
            let b = gtk::Button::new();
            b.add_css_class("flat");
            let v = gtk::Box::new(gtk::Orientation::Vertical, 0);
            v.append(&gtk::Label::builder().label(*d).css_classes(["digit"]).build());
            v.append(&gtk::Label::builder().label(if letters.is_empty() { " " } else { letters }).css_classes(["letters"]).build());
            b.set_child(Some(&v));
            b.update_property(&[gtk::accessible::Property::Label(d)]);
            let u = Rc::downgrade(&ui);
            let d = d.to_string();
            b.connect_clicked(move |_| {
                if let Some(u) = u.upgrade() {
                    u.key(&d);
                }
            });
            grid.attach(&b, (i % 3) as i32, (i / 3) as i32, 1, 1);
        }
        for (i, (d, letters)) in KEYS.iter().enumerate() {
            let b = gtk::Button::new();
            b.add_css_class("flat");
            let v = gtk::Box::new(gtk::Orientation::Vertical, 0);
            v.append(&gtk::Label::builder().label(*d).css_classes(["digit"]).build());
            v.append(&gtk::Label::builder().label(if letters.is_empty() { " " } else { letters }).css_classes(["letters"]).build());
            b.set_child(Some(&v));
            b.update_property(&[gtk::accessible::Property::Label(d)]);
            let u = Rc::downgrade(&ui);
            let key = d.to_string();
            b.connect_clicked(move |_| {
                if let Some(u) = u.upgrade() {
                    u.type_number(Some(&key));
                }
            });
            // Holding 0 gives +, as on a phone.
            if *d == "0" {
                let hold = gtk::GestureLongPress::new();
                let u = Rc::downgrade(&ui);
                hold.connect_pressed(move |g, _, _| {
                    if let Some(u) = u.upgrade() {
                        g.set_state(gtk::EventSequenceState::Claimed);
                        u.type_number(Some("+"));
                    }
                });
                b.add_controller(hold);
            }
            dial_grid.attach(&b, (i % 3) as i32, (i / 3) as i32, 1, 1);
        }
        {
            let u = Rc::downgrade(&ui);
            erase.connect_clicked(move |_| {
                if let Some(u) = u.upgrade() {
                    u.type_number(None);
                }
            });
            let u = Rc::downgrade(&ui);
            dial_call.connect_clicked(move |_| {
                if let Some(u) = u.upgrade() {
                    u.call_number();
                }
            });
            let u = Rc::downgrade(&ui);
            ui.pages.connect_visible_child_name_notify(move |p| {
                if let Some(u) = u.upgrade() {
                    if p.visible_child_name().as_deref() == Some("contacts") {
                        u.search.grab_focus();
                    } else {
                        GtkWindowExt::set_focus(&u.window, None::<&gtk::Widget>);
                    }
                }
            });
        }
        // Keys typed on the keyboard too, while the keypad is open.
        let typing = gtk::EventControllerKey::new();
        {
            let u = Rc::downgrade(&ui);
            typing.connect_key_pressed(move |_, key, _, _| {
                let Some(u) = u.upgrade() else { return glib::Propagation::Proceed };
                if u.dialer.is_visible() && u.pages.visible_child_name().as_deref() == Some("keypad") {
                    match key {
                        gdk::Key::BackSpace => u.type_number(None),
                        gdk::Key::Return | gdk::Key::KP_Enter => u.call_number(),
                        gdk::Key::Escape => u.window.set_visible(false),
                        _ => match key.to_unicode() {
                            Some(c) if c.is_ascii_digit() || "*#+".contains(c) => u.type_number(Some(&c.to_string())),
                            _ => return glib::Propagation::Proceed,
                        },
                    }
                    return glib::Propagation::Stop;
                }
                let Some(c) = key.to_unicode() else { return glib::Propagation::Proceed };
                if (c.is_ascii_digit() || c == '*' || c == '#' || c == '+') && (u.keypad.reveals_child() || u.st.borrow().to_dial.is_some()) {
                    u.key(&c.to_string());
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::BackSpace && u.st.borrow().to_dial.is_some() {
                    let mut st = u.st.borrow_mut();
                    if let Some(n) = st.to_dial.as_mut() {
                        n.pop();
                    }
                    drop(st);
                    u.render();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        ui.window.add_controller(typing);
        {
            // While a call is on, the window stays (Alt+F4 too): the call is ended with its red button.
            let u = Rc::downgrade(&ui);
            ui.window.connect_close_request(move |_| {
                if u.upgrade().is_some_and(|u| u.st.borrow().shown.is_some()) {
                    glib::Propagation::Stop
                } else {
                    glib::Propagation::Proceed
                }
            });
        }
        {
            let u = Rc::downgrade(&ui);
            ui.search.connect_search_changed(move |_| {
                if let Some(u) = u.upgrade() {
                    u.find();
                }
            });
            let u = Rc::downgrade(&ui);
            // Enter calls the first row.
            ui.search.connect_activate(move |_| {
                if let Some(u) = u.upgrade() {
                    if let Some(r) = u.list.row_at_index(0) {
                        r.activate();
                    }
                }
            });
            let u = Rc::downgrade(&ui);
            ui.search.connect_stop_search(move |_| {
                if let Some(u) = u.upgrade() {
                    u.window.set_visible(false);
                }
            });
        }

        let u = Rc::downgrade(&ui);
        ui.keys.connect_toggled(move |b| {
            if let Some(u) = u.upgrade() {
                u.keypad.set_reveal_child(b.is_active());
            }
        });
        let on = |b: &gtk::Button, f: fn(&Ui)| {
            let u = Rc::downgrade(&ui);
            b.connect_clicked(move |_| {
                if let Some(u) = u.upgrade() {
                    f(&u);
                }
            });
        };
        on(&ui.hang_up, |u| u.command("Hangup"));
        on(&ui.decline, |u| u.command("Decline"));
        on(&ui.answer, |u| u.command("Answer"));
        on(&ui.take, |u| u.move_sound(true));
        on(&ui.give_back, |u| u.move_sound(false));
        on(&ui.call, |u| u.dial());
        on(&ui.cancel, |u| {
            u.st.borrow_mut().to_dial = None;
            u.render();
        });
        {
            let u = Rc::downgrade(&ui);
            ui.mute.connect_clicked(move |b| {
                if let Some(u) = u.upgrade() {
                    u.set_mute(b.is_active());
                }
            });
        }
        {
            let u = Rc::downgrade(&ui);
            ui.wave.set_draw_func(move |_, cr, w, h| {
                if let Some(u) = u.upgrade() {
                    u.draw_wave(cr, w as f64, h as f64);
                }
            });
        }
        ui.render();
        ui
    }

    /// Calls `method` on otsvetd with `args`; an error is shown for a while.
    fn send(&self, method: &'static str, args: glib::Variant) {
        self.send_then(method, args, |_| {});
    }

    /// `send`, and `then` once otsvetd has answered.
    fn send_then(&self, method: &'static str, args: glib::Variant, then: impl FnOnce(&Ui) + 'static) {
        if self.st.borrow().demo {
            return;
        }
        let Some(bus) = self.bus.borrow().clone() else {
            then(self);
            self.error("otsvetd is not running");
            return;
        };
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            let r = bus
                .call_future(Some(BUS), PATH, IFACE, method, Some(&args), None, gio::DBusCallFlags::NONE, 20_000)
                .await;
            let Some(u) = me.upgrade() else { return };
            then(&u);
            if let Err(e) = r {
                // The reason otsvetd gave, without D-Bus's error name before it.
                let text = e.message().rsplit_once(": ").map(|(_, m)| m.to_string()).unwrap_or_else(|| e.message().to_string());
                // Kept in the state: the text is drawn anew 25 times a second.
                u.error(&text);
            }
        });
    }

    fn error(&self, e: &str) {
        self.st.borrow_mut().error = Some((e.to_string(), Instant::now() + Duration::from_secs(5)));
        self.render();
    }

    fn command(&self, method: &'static str) {
        let Some(s) = self.st.borrow().shown.clone() else { return };
        self.send(method, (s.phone, s.call).to_variant());
        if self.st.borrow().demo {
            if method == "Answer" {
                let mut st = self.st.borrow_mut();
                if let Some(s) = st.shown.as_mut() {
                    s.state = "active".into();
                    s.since = Some(now_ms());
                }
            } else {
                self.calls_now(&[]);
            }
            self.render();
        }
    }

    /// Brings the sound of the call that goes on the phone here, or gives it back to the phone.
    fn move_sound(&self, here: bool) {
        let Some(s) = self.st.borrow().shown.clone() else { return };
        if self.st.borrow().demo {
            if let Some(s) = self.st.borrow_mut().shown.as_mut() {
                s.voice = if here { "hfp" } else { "phone" }.into();
                s.can_take = !here;
                s.can_return = here;
            }
            self.render();
            return;
        }
        self.st.borrow_mut().taking = true;
        self.render();
        self.send_then(if here { "TakeSound" } else { "ReturnSound" }, (s.phone, s.call).to_variant(), |u| {
            u.st.borrow_mut().taking = false;
            u.render();
        });
    }

    fn set_mute(&self, on: bool) {
        let Some(s) = self.st.borrow().shown.clone() else { return };
        self.send("Mute", (s.phone, on).to_variant());
        if let Some(s) = self.st.borrow_mut().shown.as_mut() {
            s.muted = on;
        }
    }

    fn key(&self, d: &str) {
        let mut st = self.st.borrow_mut();
        if let Some(n) = st.to_dial.as_mut() {
            n.push_str(d);
            drop(st);
            self.render();
            return;
        }
        let Some(s) = st.shown.clone() else { return };
        if s.state == "dialing" {
            st.typed.push_str(d);
            st.pending.push_str(d);
            drop(st);
            self.render();
            return;
        }
        if s.state != "active" {
            return;
        }
        st.typed.push_str(d);
        drop(st);
        self.send("SendTones", (s.phone, s.call, d.to_string()).to_variant());
        self.render();
    }

    /// Dials the number from `--call` on the only paired phone (otsvetd picks it: an empty phone).
    fn dial(&self) {
        let Some(n) = self.st.borrow().to_dial.clone().filter(|n| !n.is_empty()) else { return };
        self.st.borrow_mut().to_dial = None;
        self.send("Dial", (String::new(), n).to_variant());
        self.render();
    }

    /// A key on the dialer's keypad (None: erase one), and whose the number is, from the contacts.
    fn type_number(self: &Rc<Ui>, d: Option<&str>) {
        let (n, asked) = {
            let mut st = self.st.borrow_mut();
            match d {
                Some(d) => st.number.push_str(d),
                None => {
                    st.number.pop();
                }
            }
            st.named += 1;
            (st.number.clone(), st.named)
        };
        self.number.set_label(&n);
        self.number_name.set_label("");
        if n.len() < 3 || self.st.borrow().demo {
            return;
        }
        let Some(bus) = self.bus.borrow().clone() else { return };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let found = bus
                .call_future(Some(BUS), PATH, IFACE, "FindContacts", Some(&(String::new(), n.clone(), 5u32).to_variant()), Some(glib::VariantTy::new("(s)").unwrap()), gio::DBusCallFlags::NONE, 5_000)
                .await
                .ok()
                .and_then(|v| v.get::<(String,)>())
                .and_then(|(s,)| serde_json::from_str::<Vec<serde_json::Value>>(&s).ok())
                .unwrap_or_default();
            let Some(me) = weak.upgrade() else { return };
            if me.st.borrow().named != asked {
                return;
            }
            // Only a contact whose number is the one typed (not one that merely contains it).
            let name = found
                .iter()
                .find(|c| model::same_number(c["number"].as_str().unwrap_or_default(), &n))
                .and_then(|c| c["name"].as_str())
                .map(String::from);
            me.number_name.set_label(&name.unwrap_or_default());
        });
    }

    /// A tel: or callto: link: the dialer's keypad with its number typed, to call with the green button.
    fn open_link(self: &Rc<Ui>, link: &str) {
        let n = model::number_of_link(link).unwrap_or_default();
        eprintln!("otsvet-call: a link opened, {} digits", n.chars().filter(char::is_ascii_digit).count());
        if self.st.borrow().shown.is_some() {
            // A call is on: the link waits on nothing; the window comes up with the call.
            return;
        }
        self.open_dialer();
        for c in n.chars() {
            self.type_number(Some(&c.to_string()));
        }
    }

    /// Calls the number on the dialer's keypad.
    fn call_number(&self) {
        let n = model::dialable(&self.st.borrow().number);
        if n.is_empty() {
            return;
        }
        {
            let mut st = self.st.borrow_mut();
            st.number.clear();
            st.dialer = false;
            st.to_dial = Some(n);
        }
        self.number.set_label("");
        self.number_name.set_label("");
        self.dial();
    }

    /// Opens the dialer on its keypad; the contacts and the recent calls are the other page.
    fn open_dialer(self: &Rc<Ui>) {
        self.st.borrow_mut().dialer = true;
        self.st.borrow_mut().number.clear();
        self.number.set_label("");
        self.number_name.set_label("");
        self.pages.set_visible_child_name("keypad");
        self.search.set_text("");
        self.render();
        self.find();
        self.window.present();
        GtkWindowExt::set_focus(&self.window, None::<&gtk::Widget>);
    }

    /// Asks otsvetd for what the search finds (or the recent calls) and lists it.
    fn find(self: &Rc<Ui>) {
        let q = self.search.text().to_string();
        let n = {
            let mut st = self.st.borrow_mut();
            st.asked += 1;
            st.asked
        };
        // A demo (screenshots) never asks otsvetd: the person's own contacts would be in the picture.
        if self.st.borrow().demo {
            let (found, recent) = if q.trim().is_empty() { (Vec::new(), demo_recent()) } else { (demo_book(&q), Vec::new()) };
            self.list_rows(&q, &found, &recent);
            return;
        }
        let Some(bus) = self.bus.borrow().clone() else {
            self.list_rows(&q, &[], &[]);
            return;
        };
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let ask = |m: &'static str, args: glib::Variant| {
                let bus = bus.clone();
                async move {
                    bus.call_future(Some(BUS), PATH, IFACE, m, Some(&args), Some(glib::VariantTy::new("(s)").unwrap()), gio::DBusCallFlags::NONE, 5_000)
                        .await
                        .ok()
                        .and_then(|v| v.get::<(String,)>())
                        .and_then(|(s,)| serde_json::from_str::<Vec<serde_json::Value>>(&s).ok())
                        .unwrap_or_default()
                }
            };
            let (found, recent) = if q.trim().is_empty() {
                (Vec::new(), ask("RecentCalls", (String::new(),).to_variant()).await)
            } else {
                (ask("FindContacts", (String::new(), q.clone(), 30u32).to_variant()).await, Vec::new())
            };
            let Some(me) = weak.upgrade() else { return };
            if me.st.borrow().asked != n {
                return;
            }
            me.list_rows(&q, &found, &recent);
        });
    }

    fn list_rows(self: &Rc<Ui>, q: &str, found: &[serde_json::Value], recent: &[serde_json::Value]) {
        while let Some(r) = self.list.first_child() {
            self.list.remove(&r);
        }
        let today = glib::DateTime::now_local().ok().map(|d| d.format("%F").map(|s| s.to_string()).unwrap_or_default());
        let when = |t: i64| {
            let Ok(d) = glib::DateTime::from_unix_local(t) else { return String::new() };
            let day = d.format("%F").map(|s| s.to_string()).unwrap_or_default();
            let f = if Some(day) == today { "%H:%M" } else { "%e %b, %H:%M" };
            d.format(f).map(|s| s.trim().to_string()).unwrap_or_default()
        };
        let rows = model::rows(q, found, recent, &when);
        if rows.is_empty() {
            let r = adw::ActionRow::builder().title(words().nothing_found).css_classes(["dim-label"]).build();
            self.list.append(&r);
            return;
        }
        for row in rows {
            let r = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&row.title).as_str())
                .subtitle(glib::markup_escape_text(&row.sub).as_str())
                .activatable(true)
                .build();
            let avatar = adw::Avatar::new(36, Some(&row.title), row.named);
            r.add_prefix(&avatar);
            let b = gtk::Button::from_icon_name("call-start-symbolic");
            b.add_css_class("flat");
            b.add_css_class("circular");
            b.set_valign(gtk::Align::Center);
            b.set_tooltip_text(Some(words().call));
            r.add_suffix(&b);
            let (me, number) = (Rc::downgrade(self), row.number.clone());
            let call = move || {
                let Some(u) = me.upgrade() else { return };
                u.st.borrow_mut().dialer = false;
                u.st.borrow_mut().to_dial = Some(number.clone());
                u.dial();
            };
            let c = call.clone();
            r.connect_activated(move |_| c());
            b.connect_clicked(move |_| call());
            self.list.append(&r);
        }
    }

    /// `Calls` as otsvetd says it now.
    fn calls_now(&self, rows: &[serde_json::Value]) {
        let shown = model::pick(rows);
        let was = {
            let mut st = self.st.borrow_mut();
            let was = st.shown.clone();
            if shown.as_ref().map(|s| (&s.phone, &s.call)) != was.as_ref().map(|s| (&s.phone, &s.call)) {
                st.typed.clear();
                st.pending.clear();
            }
            if was.is_some() && shown.is_none() {
                st.ended_until = Some(Instant::now() + Duration::from_millis(1600));
            }
            if shown.is_some() {
                st.ended_until = None;
                st.to_dial = None;
                st.dialer = false;
            }
            st.shown = shown.clone();
            was
        };
        if shown.is_none() {
            self.keys.set_active(false);
        }
        // Answered: the keys pressed while it was dialled go now.
        if let Some(s) = shown.as_ref().filter(|s| s.state == "active") {
            let tones = std::mem::take(&mut self.st.borrow_mut().pending);
            if !tones.is_empty() {
                self.send("SendTones", (s.phone.clone(), s.call.clone(), tones).to_variant());
            }
        }
        self.render();
        // Up when a call starts or rings; it stays where it was put otherwise.
        let ringing_now = shown.as_ref().is_some_and(|s| s.state == "ringing");
        let ringing_was = was.as_ref().is_some_and(|s| s.state == "ringing");
        if shown.is_some() && (was.is_none() || (ringing_now && !ringing_was)) {
            self.window.present();
        }
    }

    fn levels(&self, heard: f64, sent: f64) {
        self.st.borrow_mut().level = (heard as f32, sent as f32, Some(Instant::now()));
    }

    /// 25 times a second: the voice moves on, the clock goes on, "Call ended" goes.
    fn tick(&self) {
        let talking = {
            let mut st = self.st.borrow_mut();
            let talking = st.shown.as_ref().is_some_and(|s| s.state == "active");
            let (h, s, at) = st.level;
            let fresh = at.is_some_and(|t| t.elapsed() < Duration::from_millis(150));
            let (h, s) = if fresh && talking { (h, s) } else { (st.heard[0] * 0.6, st.sent[0] * 0.6) };
            if !fresh {
                st.level = (h, s, at);
            }
            st.heard.push_front(h);
            st.heard.truncate(BARS);
            st.sent.push_front(s);
            st.sent.truncate(BARS);
            if st.ended_until.is_some_and(|t| Instant::now() > t) {
                st.ended_until = None;
                if st.shown.is_none() && st.to_dial.is_none() && !st.dialer {
                    drop(st);
                    self.window.set_visible(false);
                    self.render();
                    return;
                }
            }
            if st.error.as_ref().is_some_and(|(_, t)| Instant::now() > *t) {
                st.error = None;
            }
            talking
        };
        if self.window.is_visible() {
            if talking || self.st.borrow().heard.iter().chain(self.st.borrow().sent.iter()).any(|v| *v > 0.01) {
                self.wave.queue_draw();
            }
            self.render_text();
        }
    }

    fn render_text(&self) {
        let st = self.st.borrow();
        let w = words();
        let (sub, note) = match (&st.shown, &st.to_dial) {
            (Some(s), _) => (model::subtitle(s, now_ms()), model::note(s)),
            (None, Some(_)) => (w.call.to_string(), None),
            (None, None) => (if st.ended_until.is_some() { w.ended.to_string() } else { String::new() }, None),
        };
        let note = st.error.as_ref().map(|(e, _)| e.clone()).or(note);
        if self.sub.label() != sub {
            self.sub.set_label(&sub);
        }
        self.note.set_visible(note.is_some());
        if let Some(n) = note {
            if self.note.label() != n {
                self.note.set_label(&n);
            }
            if st.error.is_some() {
                self.note.add_css_class("error");
            } else {
                self.note.remove_css_class("error");
            }
        }
        if self.typed.label() != st.typed {
            self.typed.set_label(&st.typed);
        }
    }

    fn render(&self) {
        {
            let st = self.st.borrow();
            let shown = st.shown.as_ref();
            let state = shown.map(|s| s.state.as_str()).unwrap_or("");
            let dialing_out = st.to_dial.is_some() && shown.is_none();
            let (title, named) = match (shown, &st.to_dial) {
                (Some(s), _) => (s.title.clone(), s.named),
                (None, Some(n)) => (if n.is_empty() { "…".into() } else { n.clone() }, false),
                (None, None) => (self.name.label().to_string(), self.avatar.shows_initials()),
            };
            self.name.set_label(&title);
            self.avatar.set_text(Some(&title));
            self.avatar.set_show_initials(named);
            let ringing = state == "ringing";
            let live = matches!(state, "active" | "dialing" | "held");
            self.decline.set_visible(ringing);
            self.answer.set_visible(ringing);
            self.mute.set_visible(live);
            self.keys.set_visible(matches!(state, "active" | "dialing"));
            self.take.set_visible(shown.is_some_and(|s| s.can_take));
            self.take.set_sensitive(!st.taking);
            self.give_back.set_visible(shown.is_some_and(|s| s.can_return));
            self.give_back.set_sensitive(!st.taking);
            self.hang_up.set_visible(live);
            self.call.set_visible(dialing_out);
            self.cancel.set_visible(dialing_out);
            self.call.set_sensitive(st.to_dial.as_ref().is_some_and(|n| !n.is_empty()));
            self.mute.set_active(shown.is_some_and(|s| s.muted));
            // The voice only while it is talked here.
            // The voice only once it is talked: while dialling or ringing it is flat and takes the number's room.
            self.wave.set_visible(shown.is_some_and(|s| s.voice != "phone" && matches!(s.state.as_str(), "active" | "held")));
            if !live {
                self.keypad.set_reveal_child(false);
                self.keys.set_active(false);
            }
            let dialer = st.dialer && shown.is_none() && st.to_dial.is_none();
            self.controls.set_visible(shown.is_none());
            self.dialer.set_visible(dialer);
            self.top.set_visible(!dialer);
            self.buttons.set_visible(!dialer);
        }
        self.render_text();
    }

    /// The voice: heard on the left half, sent on the right, the newest at the middle; rounded bars that fade as
    /// they move out, a dot where there is silence.
    fn draw_wave(&self, cr: &gtk::cairo::Context, w: f64, h: f64) {
        let st = self.st.borrow();
        let sm = adw::StyleManager::default();
        let accent = sm.accent_color();
        let heard = accent.to_rgba();
        let other = if matches!(accent, adw::AccentColor::Green | adw::AccentColor::Teal) {
            adw::AccentColor::Blue
        } else {
            adw::AccentColor::Green
        };
        // Muted: what the microphone hears is drawn grey, for nothing of it leaves.
        let muted = st.shown.as_ref().is_some_and(|s| s.muted);
        let sent = if muted { gdk::RGBA::new(0.55, 0.55, 0.58, 1.0) } else { other.to_rgba() };
        let mid = w / 2.0;
        let step = (mid - 3.0) / BARS as f64;
        let bar = (step * 0.5).clamp(2.0, 4.0);
        cr.set_line_cap(gtk::cairo::LineCap::Round);
        cr.set_line_width(bar);
        let half = h / 2.0 - bar / 2.0;
        for (side, color, dir) in [(&st.heard, heard, -1.0), (&st.sent, sent, 1.0)] {
            for (i, v) in side.iter().enumerate() {
                let x = mid + dir * (3.0 + step * (i as f64 + 0.5));
                let fade = 1.0 - 0.6 * i as f64 / BARS as f64;
                // A level's square root: quiet speech still moves the bars.
                let len = (half * (*v as f64).sqrt()).max(0.01);
                cr.set_source_rgba(
                    color.red() as f64,
                    color.green() as f64,
                    color.blue() as f64,
                    if *v > 0.02 { fade * if muted && dir > 0.0 { 0.45 } else { 1.0 } } else { 0.35 * fade },
                );
                cr.move_to(x, h / 2.0 - len);
                cr.line_to(x, h / 2.0 + len);
                let _ = cr.stroke();
            }
        }
    }
}

fn on_bus(ui: &Rc<Ui>, bus: gio::DBusConnection) {
    *ui.bus.borrow_mut() = Some(bus.clone());
    ui.setup.on_bus(&bus);
    let u = Rc::downgrade(ui);
    let calls = move |s: &str| {
        if let (Some(u), Ok(serde_json::Value::Array(rows))) = (u.upgrade(), serde_json::from_str(s)) {
            if u.st.borrow().demo {
                return;
            }
            u.calls_now(&rows);
        }
    };
    let c = calls.clone();
    #[allow(deprecated)]
    bus.signal_subscribe(Some(BUS), Some(IFACE), Some("CallsChanged"), Some(PATH), None, gio::DBusSignalFlags::NONE, move |_, _, _, _, _, p| {
        if let Some((s,)) = p.get::<(String,)>() {
            c(&s);
        }
    });
    let u = Rc::downgrade(ui);
    #[allow(deprecated)]
    bus.signal_subscribe(Some(BUS), Some(IFACE), Some("Levels"), Some(PATH), None, gio::DBusSignalFlags::NONE, move |_, _, _, _, _, p| {
        if let (Some(u), Some((_, heard, sent))) = (u.upgrade(), p.get::<(String, f64, f64)>()) {
            if u.st.borrow().demo {
                return;
            }
            u.levels(heard, sent);
        }
    });
    // otsvetd (re)starting: what it says now.
    let c = calls.clone();
    let b = bus.clone();
    #[allow(deprecated)]
    bus.signal_subscribe(
        Some("org.freedesktop.DBus"),
        Some("org.freedesktop.DBus"),
        Some("NameOwnerChanged"),
        Some("/org/freedesktop/DBus"),
        Some(BUS),
        gio::DBusSignalFlags::NONE,
        move |_, _, _, _, _, _| {
            let (c, b) = (c.clone(), b.clone());
            glib::spawn_future_local(async move { ask(&b, &c).await });
        },
    );
    glib::spawn_future_local(async move { ask(&bus, &calls).await });
}

async fn ask(bus: &gio::DBusConnection, then: &impl Fn(&str)) {
    if let Ok(v) = bus
        .call_future(Some(BUS), PATH, IFACE, "Calls", None, Some(glib::VariantTy::new("(s)").unwrap()), gio::DBusCallFlags::NONE, 5_000)
        .await
    {
        if let Some((s,)) = v.get::<(String,)>() {
            then(&s);
        }
    }
}

/// `--demo`: a call that talks, with voices made up, to look at the window without a phone.
/// The demo's recent calls: made up, as every number and name a demo shows (555-01xx are fictional).
fn demo_recent() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({"number": "+15550100", "name": "Alice Example", "dir": "in", "end": "answered", "at": glib::DateTime::now_local().map(|d| d.to_unix()).unwrap_or(0) - 3600}),
        serde_json::json!({"number": "+15550177", "dir": "in", "end": "missed", "at": 1797500000}),
        serde_json::json!({"number": "+15550111", "name": "Bob Builder", "dir": "out", "end": "answered", "at": 1797400000}),
    ]
}

/// The demo's address book, searched as otsvetd searches (a name's words or the number's digits).
fn demo_book(q: &str) -> Vec<serde_json::Value> {
    const BOOK: [(&str, &str, &str); 8] = [
        ("Alice Example", "+15550100", "mobile"),
        ("Bob Builder", "+15550111", "mobile"),
        ("Carol Rivers", "+15550123", "mobile"),
        ("Dmitry Orlov", "+15550142", "work"),
        ("Rosa Martin", "+15550156", "mobile"),
        ("Robin Park", "+15550168", "home"),
        ("Grace Morrow", "+15550182", "mobile"),
        ("Corner Bakery", "+15550199", "work"),
    ];
    let q = q.trim().to_lowercase();
    let digits: String = q.chars().filter(|c| c.is_ascii_digit()).collect();
    BOOK.iter()
        .filter(|(name, number, _)| {
            name.to_lowercase().split(' ').any(|w| w.starts_with(&q))
                || name.to_lowercase().starts_with(&q)
                || (!digits.is_empty() && number.contains(&digits))
        })
        .map(|(name, number, kind)| serde_json::json!({"name": name, "number": number, "kind": kind}))
        .collect()
}

fn demo(ui: &Rc<Ui>, state: &str) {
    {
        let mut st = ui.st.borrow_mut();
        st.demo = true;
    }
    ui.calls_now(&[serde_json::json!({
        "phone": "demo", "phone_name": "Pixel 8", "id": "1", "state": state,
        "name": "Alice Example", "number": "+1 555 0100", "since": now_ms() - 27_000, "muted": false, "voice": "hfp",
        "can_return": state != "ringing"
    })]);
    let u = Rc::downgrade(ui);
    let start = Instant::now();
    glib::timeout_add_local(Duration::from_millis(40), move || {
        let Some(u) = u.upgrade() else { return glib::ControlFlow::Break };
        let t = start.elapsed().as_secs_f64();
        // Two people taking turns, each with syllables.
        let syll = |t: f64, f: f64| ((t * f).sin().abs() * (0.6 + 0.4 * (t * 1.7 * f).sin())).max(0.0);
        // Both at once for a moment at the start, so that a picture shows the two halves.
        let both = t < 2.6;
        let them = if both || (t / 3.0) as u64 % 2 == 0 { syll(t, 7.0) * 0.8 } else { 0.0 };
        let me = if both || (t / 3.0) as u64 % 2 == 1 { syll(t + 0.3, 6.0) * 0.7 } else { 0.0 };
        u.levels(them, me);
        glib::ControlFlow::Continue
    });
}

fn main() -> glib::ExitCode {
    // Error reports: a panic of the call window (otsvet-proto's crash.rs), with its log; off with otsvetctl.
    otsvet_proto::crash::tee_stderr();
    otsvet_proto::crash::install("otsvet-call", env!("CARGO_PKG_VERSION"));
    std::thread::spawn(otsvet_proto::crash::desktop_context);
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let ui: Rc<RefCell<Option<Rc<Ui>>>> = Rc::default();
    {
        let ui = ui.clone();
        app.connect_startup(move |app| {
            let css = gtk::CssProvider::new();
            css.load_from_string(CSS);
            if let Some(d) = gdk::Display::default() {
                gtk::style_context_add_provider_for_display(&d, &css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
            }
            let u = Ui::build(app);
            {
                let u = Rc::downgrade(&u);
                glib::timeout_add_local(Duration::from_millis(40), move || match u.upgrade() {
                    Some(u) => {
                        u.tick();
                        glib::ControlFlow::Continue
                    }
                    None => glib::ControlFlow::Break,
                });
            }
            let w = Rc::downgrade(&u);
            glib::spawn_future_local(async move {
                match gio::bus_get_future(gio::BusType::Session).await {
                    Ok(bus) => {
                        if let Some(u) = w.upgrade() {
                            on_bus(&u, bus);
                        }
                    }
                    Err(e) => eprintln!("otsvet-call: no session bus: {e}"),
                }
            });
            *ui.borrow_mut() = Some(u);
        });
    }
    {
        // Activated (the shell's call entry, the desktop): the call when one is on, the dialer otherwise.
        let ui = ui.clone();
        app.connect_activate(move |_| {
            if let Some(u) = ui.borrow().clone() {
                if u.st.borrow().shown.is_some() {
                    u.window.present();
                } else if u.setup.nobody() {
                    u.setup.present();
                } else {
                    u.open_dialer();
                }
            }
        });
    }
    let held = Rc::new(RefCell::new(None::<gio::ApplicationHoldGuard>));
    app.connect_command_line(move |app, cmd| {
        let args: Vec<String> = cmd.arguments().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let Some(u) = ui.borrow().clone() else { return glib::ExitCode::FAILURE };
        let mut it = args.iter().skip(1);
        let mut shown = false;
        let mut setup = false;
        while let Some(a) = it.next() {
            match a.as_str() {
                "--service" => {
                    if held.borrow().is_none() {
                        *held.borrow_mut() = Some(app.hold());
                    }
                }
                "--call" => {
                    let link = it.next().cloned().unwrap_or_default();
                    u.open_link(&link);
                    shown = true;
                }
                "--demo" => {
                    demo(&u, "active");
                    shown = true;
                }
                "--demo-keypad" => {
                    u.st.borrow_mut().demo = true;
                    u.open_dialer();
                    for d in ["+", "1", "5", "5", "5", "0", "1", "0", "0"] {
                        u.type_number(Some(d));
                    }
                    u.number_name.set_label("Alice Example");
                    shown = true;
                }
                "--demo-dialer" => {
                    u.st.borrow_mut().demo = true;
                    u.st.borrow_mut().dialer = true;
                    u.render();
                    u.pages.set_visible_child_name("contacts");
                    u.list_rows("", &[], &demo_recent());
                    shown = true;
                }
                "--demo-search" => {
                    // The contacts' page with a search typed: the demo book, never the person's.
                    let q = it.next().cloned().unwrap_or_else(|| "r".into());
                    u.st.borrow_mut().demo = true;
                    u.st.borrow_mut().dialer = true;
                    u.render();
                    u.pages.set_visible_child_name("contacts");
                    u.search.set_text(&q);
                    u.find();
                    shown = true;
                }
                "--demo-muted" => {
                    demo(&u, "active");
                    if let Some(s) = u.st.borrow_mut().shown.as_mut() {
                        s.muted = true;
                    }
                    u.render();
                    shown = true;
                }
                "--demo-phone" => {
                    // A call answered on the phone, its sound there.
                    demo(&u, "active");
                    if let Some(s) = u.st.borrow_mut().shown.as_mut() {
                        s.voice = "phone".into();
                        s.can_take = true;
                        s.can_return = false;
                    }
                    u.render();
                    shown = true;
                }
                "--demo-dialing" => {
                    demo(&u, "dialing");
                    shown = true;
                }
                "--demo-ringing" => {
                    demo(&u, "ringing");
                    shown = true;
                }
                "--setup" => {
                    u.setup.present();
                    setup = true;
                }
                "--demo-setup" => {
                    u.setup.demo(it.next().map(String::as_str).unwrap_or("found"));
                    setup = true;
                }
                "--shot" => {
                    // A picture of the window to FILE after a moment, then quit: to look at it from afar.
                    let file = it.next().cloned().unwrap_or_else(|| "otsvet-call.png".into());
                    let w = if setup { u.setup.window() } else { &u.window };
                    let (w, app) = (w.clone(), app.clone());
                    glib::timeout_add_local_once(Duration::from_millis(2500), move || {
                        let p = gtk::WidgetPaintable::new(Some(&w));
                        let snap = gtk::Snapshot::new();
                        p.snapshot(&snap, w.width() as f64, w.height() as f64);
                        if let (Some(node), Some(r)) = (snap.to_node(), w.native().and_then(|n| n.renderer())) {
                            let _ = r.render_texture(node, None).save_to_png(&file);
                        }
                        app.quit();
                    });
                }
                "--dark" => adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark),
                "--keypad" => {
                    u.keys.set_active(true);
                }
                "--help" | "-h" => {
                    print!(
                        "otsvet-call [--service] [--setup] [--call tel:NUMBER] [--demo | --demo-ringing]\n\
                         --setup    pair a phone, and check the voice\n\
                         --service  stay in the session and come up for calls\n\
                         --call     open with a number to call (dialled when Call is pressed)\n",
                    );
                    return glib::ExitCode::SUCCESS;
                }
                link if link.starts_with("tel:") || link.starts_with("callto:") => {
                    u.open_link(link);
                    shown = true;
                }
                _ => {}
            }
        }
        let service = args.iter().any(|a| a == "--service");
        if shown || u.st.borrow().shown.is_some() {
            u.window.present();
        } else if !service && !setup && u.setup.nobody() {
            u.setup.present();
        } else if !service && !setup {
            u.open_dialer();
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}
