//! What the window shows, from `Calls` (dev.otsvet.Calls1): which call, who, and the line under the name. No GTK here.

use serde_json::Value;

/// The call the window is about, and what it shows of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub phone: String,
    pub call: String,
    pub state: String,
    /// The name, else the number, else "Unknown caller".
    pub title: String,
    /// Whether `title` is a person's name (the avatar then has initials).
    pub named: bool,
    /// The number under a name, if both are known.
    pub number: Option<String>,
    pub phone_name: String,
    /// Unix ms the talk began, while it goes.
    pub since: Option<u64>,
    pub muted: bool,
    /// `hfp`, `otsvet`: the voice is here; `phone`: it stays on the phone.
    pub voice: String,
    /// The voice is on the phone and can be brought here.
    pub can_take: bool,
    /// The voice is here and can go back to the phone.
    pub can_return: bool,
    /// Other calls of the phone not shown (held, waiting).
    pub others: usize,
}

fn rank(state: &str) -> u8 {
    match state {
        "ringing" => 0,
        "active" => 1,
        "dialing" => 2,
        "held" => 3,
        _ => 9,
    }
}

/// The call to show: one ringing in first (it wants an answer), then the one talking, dialling, held. None when no
/// call goes on.
pub fn pick(rows: &[Value]) -> Option<Shown> {
    let live: Vec<&Value> = rows
        .iter()
        .filter(|r| rank(r["state"].as_str().unwrap_or("")) < 9)
        .collect();
    let c = live.iter().min_by_key(|r| rank(r["state"].as_str().unwrap_or("")))?;
    let s = |k: &str| c[k].as_str().filter(|v| !v.is_empty()).map(String::from);
    let (name, number) = (s("name"), s("number"));
    Some(Shown {
        phone: s("phone").unwrap_or_default(),
        call: s("id").unwrap_or_default(),
        state: s("state").unwrap_or_default(),
        title: name.clone().or(number.clone()).unwrap_or_else(|| words().unknown.into()),
        named: name.is_some(),
        number: name.and(number),
        phone_name: s("phone_name").unwrap_or_default(),
        since: c["since"].as_u64(),
        muted: c["muted"] == true,
        voice: s("voice").unwrap_or_default(),
        can_take: c["can_take"] == true,
        can_return: c["can_return"] == true,
        others: live.len() - 1,
    })
}

/// `0:07`, `12:30`, `1:02:03`.
pub fn clock(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// The words, in the desktop's language (en, ru, uk).
pub struct Words {
    pub unknown: &'static str,
    pub incoming: &'static str,
    pub calling: &'static str,
    pub on_hold: &'static str,
    pub ended: &'static str,
    pub on_phone: &'static str,
    pub take: &'static str,
    pub give_back: &'static str,
    pub more: &'static str,
    pub mute: &'static str,
    pub keypad: &'static str,
    pub hang_up: &'static str,
    pub answer: &'static str,
    pub decline: &'static str,
    pub call: &'static str,
    pub search: &'static str,
    pub call_to: &'static str,
    pub incoming_short: &'static str,
    pub outgoing_short: &'static str,
    pub missed_short: &'static str,
    pub nothing_found: &'static str,
    pub keypad_tab: &'static str,
    pub contacts_tab: &'static str,
    pub erase: &'static str,
}

const EN: Words = Words {
    unknown: "Unknown caller",
    incoming: "Incoming call",
    calling: "Calling",
    on_hold: "On hold",
    ended: "Call ended",
    on_phone: "voice on the phone",
    take: "Bring the sound here",
    give_back: "Send the sound to the phone",
    more: "more on the line",
    mute: "Mute",
    keypad: "Keypad",
    hang_up: "Hang up",
    answer: "Answer",
    decline: "Decline",
    call: "Call",
    search: "Name or number",
    call_to: "Call",
    incoming_short: "incoming",
    outgoing_short: "outgoing",
    missed_short: "missed",
    nothing_found: "Nobody found",
    keypad_tab: "Keypad",
    contacts_tab: "Contacts",
    erase: "Erase",
};

const RU: Words = Words {
    unknown: "Неизвестный номер",
    incoming: "Входящий вызов",
    calling: "Вызов",
    on_hold: "На удержании",
    ended: "Вызов завершён",
    on_phone: "звук на телефоне",
    take: "Перевести звук сюда",
    give_back: "Вернуть звук на телефон",
    more: "ещё на линии",
    mute: "Выключить микрофон",
    keypad: "Клавиатура",
    hang_up: "Завершить",
    answer: "Ответить",
    decline: "Отклонить",
    call: "Позвонить",
    search: "Имя или номер",
    call_to: "Позвонить",
    incoming_short: "входящий",
    outgoing_short: "исходящий",
    missed_short: "пропущенный",
    nothing_found: "Никого не нашлось",
    keypad_tab: "Набрать",
    contacts_tab: "Контакты",
    erase: "Стереть",
};

const UK: Words = Words {
    unknown: "Невідомий номер",
    incoming: "Вхідний виклик",
    calling: "Виклик",
    on_hold: "На утриманні",
    ended: "Виклик завершено",
    on_phone: "звук на телефоні",
    take: "Перевести звук сюди",
    give_back: "Повернути звук на телефон",
    more: "ще на лінії",
    mute: "Вимкнути мікрофон",
    keypad: "Клавіатура",
    hang_up: "Завершити",
    answer: "Відповісти",
    decline: "Відхилити",
    call: "Зателефонувати",
    search: "Ім'я або номер",
    call_to: "Зателефонувати",
    incoming_short: "вхідний",
    outgoing_short: "вихідний",
    missed_short: "пропущений",
    nothing_found: "Нікого не знайдено",
    keypad_tab: "Набрати",
    contacts_tab: "Контакти",
    erase: "Стерти",
};

fn lang_of(vars: &[Option<String>]) -> &'static Words {
    let l = vars
        .iter()
        .flatten()
        .find(|v| !v.is_empty())
        .map(|v| v.split(':').next().unwrap_or("").to_lowercase())
        .unwrap_or_default();
    if l.starts_with("ru") {
        &RU
    } else if l.starts_with("uk") {
        &UK
    } else {
        &EN
    }
}

pub fn words() -> &'static Words {
    static W: std::sync::OnceLock<&'static Words> = std::sync::OnceLock::new();
    W.get_or_init(|| {
        lang_of(&["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"].map(|k| std::env::var(k).ok()))
    })
}

/// The desktop's language: 0 English, 1 Russian, 2 Ukrainian.
pub fn lang() -> usize {
    match words().incoming {
        w if w == RU.incoming => 1,
        w if w == UK.incoming => 2,
        _ => 0,
    }
}

/// The line under the name, at `now_ms`.
pub fn subtitle(s: &Shown, now_ms: u64) -> String {
    let w = words();
    let mut parts: Vec<String> = Vec::new();
    if let Some(n) = &s.number {
        parts.push(n.clone());
    }
    match s.state.as_str() {
        "ringing" => parts.push(w.incoming.into()),
        "dialing" => parts.push(w.calling.into()),
        "held" => parts.push(w.on_hold.into()),
        _ => {}
    }
    if parts.is_empty() && !s.phone_name.is_empty() {
        parts.push(s.phone_name.clone());
    }
    if let (Some(t), "active" | "held") = (s.since, s.state.as_str()) {
        parts.push(clock(now_ms.saturating_sub(t) / 1000));
    }
    parts.join(" · ")
}

/// Under the subtitle, when it is so: the voice stays on the phone, or more calls are on the line.
pub fn note(s: &Shown) -> Option<String> {
    let w = words();
    let mut parts = Vec::new();
    if s.voice == "phone" && s.state != "ringing" {
        parts.push(w.on_phone.to_string());
    }
    if s.others > 0 {
        parts.push(format!("+{} {}", s.others, w.more));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// One row of the dialer: who, the number to call, and a line under them.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub title: String,
    pub named: bool,
    pub number: String,
    pub sub: String,
}

/// The dialer's rows for `query` from `FindContacts` (`found`), or the recent calls (`recent`) when it is empty:
/// a number typed comes first as itself; a recent number is listed once, newest first. `when` writes a time.
pub fn rows(query: &str, found: &[Value], recent: &[Value], when: &dyn Fn(i64) -> String) -> Vec<Row> {
    let w = words();
    let mut out = Vec::new();
    let typed = dialable(query);
    if !typed.is_empty() && typed.len() * 2 >= query.trim().len() {
        out.push(Row { title: typed.clone(), named: false, number: typed, sub: w.call_to.into() });
    }
    let s = |v: &Value, k: &str| v[k].as_str().filter(|x| !x.is_empty()).map(String::from);
    if query.trim().is_empty() {
        let mut seen = std::collections::HashSet::new();
        for r in recent {
            let Some(number) = s(r, "number") else { continue };
            if !seen.insert(dialable(&number)) {
                continue;
            }
            let how = match (r["dir"].as_str(), r["end"].as_str()) {
                (_, Some("missed")) => w.missed_short,
                (Some("out"), _) => w.outgoing_short,
                _ => w.incoming_short,
            };
            let at = r["at"].as_i64().map(when).unwrap_or_default();
            let name = s(r, "name");
            out.push(Row {
                title: name.clone().unwrap_or_else(|| number.clone()),
                named: name.is_some(),
                sub: [if name.is_some() { number.clone() } else { String::new() }, how.to_string(), at]
                    .into_iter()
                    .filter(|x| !x.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
                number,
            });
        }
    } else {
        for c in found {
            let Some(number) = s(c, "number") else { continue };
            if out.iter().any(|r| dialable(&r.number) == dialable(&number)) {
                continue;
            }
            let name = s(c, "name");
            out.push(Row {
                title: name.clone().unwrap_or_else(|| number.clone()),
                named: name.is_some(),
                sub: [Some(number.clone()), s(c, "kind")].into_iter().flatten().collect::<Vec<_>>().join(" · "),
                number,
            });
        }
    }
    out.truncate(40);
    out
}

/// Only the keys a phone dials or sends as tones.
/// Whether two numbers are the same line: their last ten digits (or all, when fewer, at least five) match.
pub fn same_number(a: &str, b: &str) -> bool {
    let d = |s: &str| s.chars().filter(char::is_ascii_digit).collect::<String>();
    let (a, b) = (d(a), d(b));
    let n = a.len().min(b.len()).min(10);
    n >= 5 && a[a.len() - n..] == b[b.len() - n..] && (n == 10 || a.len() == b.len())
}

pub fn dialable(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit() || matches!(c, '*' | '#' | '+')).collect()
}

/// The number of a `tel:` or `callto:` link (RFC 3966: visual separators and parameters left out).
pub fn number_of_link(link: &str) -> Option<String> {
    let rest = link
        .strip_prefix("tel:")
        .or_else(|| link.strip_prefix("callto:"))
        .unwrap_or(link);
    let rest = rest.trim_start_matches('/');
    let rest = rest.split(';').next().unwrap_or("");
    let n = dialable(&percent_decode(rest));
    (!n.is_empty()).then_some(n)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(id: &str, state: &str) -> Value {
        json!({"phone": "p1", "phone_name": "Pixel 8", "id": id, "state": state, "muted": false, "voice": "hfp"})
    }

    #[test]
    fn a_call_ringing_in_is_shown_before_the_one_talking() {
        let mut talking = row("1", "active");
        talking["since"] = json!(1000);
        let mut ringing = row("2", "ringing");
        ringing["number"] = json!("+15550177");
        let s = pick(&[talking.clone(), ringing, row("3", "ended")]).unwrap();
        assert_eq!((s.call.as_str(), s.title.as_str(), s.named, s.others), ("2", "+15550177", false, 1));
        let s = pick(&[row("3", "ended"), talking]).unwrap();
        assert_eq!((s.call.as_str(), s.since, s.others), ("1", Some(1000), 0));
        assert_eq!(pick(&[row("3", "ended")]), None);
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn a_name_has_its_number_under_it_and_nobody_is_unknown() {
        let mut r = row("1", "active");
        r["name"] = json!("Alice Example");
        r["number"] = json!("+15550100");
        r["since"] = json!(1_000);
        let s = pick(&[r]).unwrap();
        assert_eq!((s.title.as_str(), s.named), ("Alice Example", true));
        assert_eq!(s.number.as_deref(), Some("+15550100"));
        assert_eq!(subtitle(&s, 28_500), "+15550100 · 0:27");
        let s = pick(&[row("1", "dialing")]).unwrap();
        assert_eq!(s.title, words().unknown);
        assert_eq!(subtitle(&s, 0), words().calling);
    }

    #[test]
    fn the_clock_reads_as_a_phones() {
        assert_eq!(clock(7), "0:07");
        assert_eq!(clock(750), "12:30");
        assert_eq!(clock(3723), "1:02:03");
    }

    #[test]
    fn the_note_says_the_voice_is_on_the_phone_and_how_many_wait() {
        let mut r = row("1", "active");
        r["voice"] = json!("phone");
        r["can_take"] = json!(true);
        let s = pick(&[r, row("2", "held")]).unwrap();
        assert!(s.can_take);
        assert_eq!(note(&s), Some(format!("{} · +1 {}", words().on_phone, words().more)));
        assert_eq!(note(&pick(&[row("1", "active")]).unwrap()), None);
    }

    #[test]
    fn a_link_gives_its_number_and_nothing_else() {
        assert_eq!(number_of_link("tel:+1-555-0100").as_deref(), Some("+15550100"));
        assert_eq!(number_of_link("tel:+1%20555%200100;ext=12").as_deref(), Some("+15550100"));
        assert_eq!(number_of_link("callto://+15550100").as_deref(), Some("+15550100"));
        assert_eq!(number_of_link("tel:*100#").as_deref(), Some("*100#"));
        assert_eq!(number_of_link("tel:"), None);
        assert_eq!(number_of_link("tel:abc"), None);
    }

    #[test]
    fn the_dialer_lists_recent_numbers_once_and_contacts_found() {
        let when = |t: i64| format!("t{t}");
        let recent = vec![
            json!({"number": "+15550100", "name": "Alice", "dir": "in", "end": "answered", "at": 3}),
            json!({"number": "+1 555 0100", "name": "Alice", "dir": "out", "end": "answered", "at": 2}),
            json!({"number": "+15550177", "dir": "in", "end": "missed", "at": 1}),
        ];
        let r = rows("", &[], &recent, &when);
        assert_eq!(r.len(), 2);
        assert_eq!((r[0].title.as_str(), r[0].named, r[0].number.as_str()), ("Alice", true, "+15550100"));
        assert_eq!(r[0].sub, format!("+15550100 · {} · t3", words().incoming_short));
        assert_eq!((r[1].title.as_str(), r[1].named), ("+15550177", false));
        assert_eq!(r[1].sub, format!("{} · t1", words().missed_short));
        let found = vec![json!({"name": "Bob", "number": "+15550111", "kind": "mobile"}), json!({"name": "No number"})];
        let r = rows("bo", &found, &recent, &when);
        assert_eq!(r, vec![Row { title: "Bob".into(), named: true, number: "+15550111".into(), sub: "+15550111 · mobile".into() }]);
        // A number typed is offered first, and not again from the contacts.
        let found = vec![json!({"name": "Bob", "number": "+15550111"}), json!({"name": "Eve", "number": "+15550112"})];
        let r = rows("+15550111", &found, &[], &when);
        assert_eq!(r.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["+15550111", "Eve"]);
        assert_eq!(r[0].sub, words().call_to);
    }

    #[test]
    fn numbers_are_the_same_by_their_last_ten_digits() {
        assert!(same_number("+7 916 123-45-67", "89161234567"));
        assert!(same_number("+15550100", "15550100"));
        assert!(!same_number("+15550100", "5550100"));
        assert!(!same_number("123", "123"));
        assert!(!same_number("+79161234567", "+79161234568"));
    }

    #[test]
    fn the_language_is_the_desktops() {
        assert_eq!(lang_of(&[None, None, None, Some("ru_RU.UTF-8".into())]).incoming, RU.incoming);
        assert_eq!(lang_of(&[Some("uk:en".into()), None, None, Some("ru_RU.UTF-8".into())]).incoming, UK.incoming);
        assert_eq!(lang_of(&[None, None, None, Some("de_DE.UTF-8".into())]).incoming, EN.incoming);
        assert_eq!(lang_of(&[None, None, None, None]).incoming, EN.incoming);
    }
}
