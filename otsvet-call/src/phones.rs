//! What the setup window shows of the phones, from `Phones` of dev.otsvet.Otsvet1 and of dev.otsvet.Calls1: how far
//! each is set up, what is next, and every failure in the person's words. No GTK here.

use serde_json::Value;

use crate::model::lang;

/// The three things a phone needs, in their order, and the check of them all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Otsvet's own pairing, by the code on the phone.
    Pair,
    /// The phone's person lets this computer take the calls.
    Allow,
    /// The two Bluetooths, for the voice.
    Bluetooth,
    Check,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Phone {
    pub id: String,
    pub name: String,
    pub address: String,
    pub paired: bool,
    /// otsvetd holds its calls' connection, or has been told that they are off.
    pub reached: bool,
    pub connected: bool,
    pub mode: String,
    /// A Bluetooth pairing goes on, where it is, and the number both ends show.
    pub pairing: bool,
    pub step: String,
    pub passkey: Option<String>,
    /// `paired`, `forgotten` (the phone has it no more) or `none`.
    pub bond: String,
    /// The last voice check.
    pub check: Value,
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or_default().to_string()
}

/// The phones of both lists, the paired first, else by name.
pub fn phones(found: &[Value], calls: &[Value]) -> Vec<Phone> {
    let mut out: Vec<Phone> = found
        .iter()
        .map(|f| {
            let id = text(f, "id");
            let c = calls.iter().find(|c| c["id"] == id.as_str()).cloned().unwrap_or_default();
            let mode = text(&c, "mode");
            let connected = c["connected"] == true;
            Phone {
                name: text(f, "name"),
                address: text(f, "address"),
                paired: f["paired"] == true,
                reached: !c.is_null() && (connected || mode == "off"),
                connected,
                mode,
                pairing: c["pairing"] == true,
                step: text(&c["pair_step"], "step"),
                passkey: c["pair_step"]["passkey"].as_str().map(String::from),
                bond: text(&c, "bond"),
                check: c["hfp_check"].clone(),
                id,
            }
        })
        .collect();
    out.sort_by_key(|p| (!p.paired, p.name.to_lowercase()));
    out
}

impl Phone {
    /// What is to be done next; None: all is set up.
    pub fn next(&self) -> Option<Stage> {
        if !self.paired {
            Some(Stage::Pair)
        } else if self.mode != "voice" {
            Some(Stage::Allow)
        } else if self.bond != "paired" {
            Some(Stage::Bluetooth)
        } else {
            None
        }
    }

    /// Whether the stage is done.
    pub fn done(&self, s: Stage) -> bool {
        match s {
            Stage::Pair => self.paired,
            Stage::Allow => self.paired && self.mode == "voice",
            Stage::Bluetooth => self.paired && self.mode == "voice" && self.bond == "paired",
            Stage::Check => self.check["ok"] == true,
        }
    }
}

/// The phone to show when none was chosen: the paired one, or the only one there is.
pub fn first(phones: &[Phone]) -> Option<String> {
    match phones {
        [one] => Some(one.id.clone()),
        [one, ..] if one.paired => Some(one.id.clone()),
        _ => None,
    }
}

/// What the dialer says over its keypad when calls would not work here, or not with their voice.
pub fn trouble(phones: &[Phone]) -> Option<&'static str> {
    if !phones.iter().any(|p| p.paired) {
        return Some(t("no_phone"));
    }
    let p = phones.iter().find(|p| p.paired)?;
    if p.reached && p.mode == "off" {
        Some(t("calls_off"))
    } else if p.connected && p.mode == "voice" && p.bond != "paired" && !p.pairing {
        Some(t("no_voice"))
    } else {
        None
    }
}

/// `123456` as `123 456`, as phones write it.
pub fn spaced(key: &str) -> String {
    if key.len() == 6 && key.is_ascii() {
        format!("{} {}", &key[..3], &key[3..])
    } else {
        key.to_string()
    }
}

/// The code of a refused `Setup`, whose D-Bus error is the protocol's words for it.
pub fn setup_code(words: &str) -> &'static str {
    ["denied", "dismissed", "timeout", "busy", "no_permission"]
        .into_iter()
        .find(|r| {
            let m = otsvet_proto::calls::CallsSetup { reason: Some(r.to_string()), ..Default::default() };
            words.ends_with(&m.refusal())
        })
        .unwrap_or("unreachable")
}

/// A failure in the person's words; the code's own English when it is one not known here.
pub fn problem(stage: Stage, code: &str, detail: &str) -> String {
    let of = match stage {
        Stage::Pair => "pair",
        Stage::Allow => "allow",
        Stage::Bluetooth | Stage::Check => "bt",
    };
    match find(&format!("{of}:{code}")) {
        Some(w) => w.to_string(),
        None if detail.is_empty() => t("failed").to_string(),
        None => detail.to_string(),
    }
}

/// Whether the failure is put right in this computer's Bluetooth settings.
pub fn wants_settings(code: &str) -> bool {
    matches!(code, "no_bluetooth" | "no_permission")
}

fn find(key: &str) -> Option<&'static str> {
    T.iter().find(|(k, _)| *k == key).map(|(_, w)| w[lang()])
}

/// The window's own words, in the desktop's language.
pub fn t(key: &'static str) -> &'static str {
    find(key).unwrap_or(key)
}

/// Key, then English, Russian, Ukrainian.
const T: &[(&str, [&str; 3])] = &[
    ("title", ["Phone", "Телефон", "Телефон"]),
    ("phones", ["Phones on this network", "Телефоны в этой сети", "Телефони в цій мережі"]),
    ("looking", ["Looking for phones…", "Ищу телефоны…", "Шукаю телефони…"]),
    ("looking_sub", [
        "Open Otsvet on the phone. Both must be on the same network.",
        "Откройте Отсвет на телефоне. Телефон и компьютер должны быть в одной сети.",
        "Відкрийте Отсвет на телефоні. Телефон і комп'ютер мають бути в одній мережі.",
    ]),
    ("address", ["Add by IP address", "Добавить по IP-адресу", "Додати за IP-адресою"]),
    ("add_failed", ["No phone with Otsvet answers at this address.", "По этому адресу Отсвет на телефоне не отвечает.", "За цією адресою Отсвет на телефоні не відповідає."]),
    ("paired", ["paired", "сопряжён", "спарено"]),
    ("not_paired", ["not paired", "не сопряжён", "не спарено"]),
    ("steps", ["Setup", "Настройка", "Налаштування"]),
    ("s_pair", ["Pair with the phone", "Сопряжение с телефоном", "Спарення з телефоном"]),
    ("s_pair_sub", ["The phone shows a code, you type it here.", "Телефон покажет код, его нужно ввести здесь.", "Телефон покаже код, його треба ввести тут."]),
    ("s_pair_busy", ["Asking the phone…", "Спрашиваю телефон…", "Запитую телефон…"]),
    ("s_pair_code", ["Type the code from the phone's screen.", "Введите код с экрана телефона.", "Введіть код з екрана телефону."]),
    ("s_allow", ["Calls on this computer", "Звонки на этом компьютере", "Дзвінки на цьому комп'ютері"]),
    ("s_allow_sub", ["Has to be allowed on the phone.", "Нужно разрешить на телефоне.", "Треба дозволити на телефоні."]),
    ("s_allow_busy", ["Look at the phone and tap Allow.", "Посмотрите на телефон и нажмите «Разрешить».", "Подивіться на телефон і натисніть «Дозволити»."]),
    ("s_allow_notify", ["Calls are only shown here now.", "Сейчас звонки здесь только показываются.", "Зараз дзвінки тут лише показуються."]),
    ("s_allow_wait", ["Connecting to the phone…", "Соединяюсь с телефоном…", "З'єднуюся з телефоном…"]),
    ("s_bt", ["Bluetooth for the voice", "Bluetooth для голоса", "Bluetooth для голосу"]),
    ("s_bt_sub", ["Used only for a call you take on this computer.", "Нужен только для звонка, принятого на компьютере.", "Потрібен лише для дзвінка, прийнятого на комп'ютері."]),
    ("b_ask", ["Asking the phone about Bluetooth…", "Спрашиваю телефон про Bluetooth…", "Запитую телефон про Bluetooth…"]),
    ("b_window", ["Waiting for the phone to start pairing…", "Жду, когда телефон начнёт сопряжение…", "Чекаю, коли телефон почне спарення…"]),
    ("b_confirm", ["Tap Pair on the phone.", "Нажмите «Подключить» на телефоне.", "Натисніть «Підключити» на телефоні."]),
    ("b_bonded", ["Paired, connecting…", "Сопряжено, подключаюсь…", "Спарено, підключаюся…"]),
    ("b_connect", ["Connecting the voice…", "Подключаю голос…", "Підключаю голос…"]),
    ("b_check", ["Checking the voice…", "Проверяю голос…", "Перевіряю голос…"]),
    ("done", ["Done", "Готово", "Готово"]),
    ("pair", ["Pair", "Связать", "Спарити"]),
    ("allow", ["Ask", "Запросить", "Запитати"]),
    ("again", ["Try again", "Повторить", "Повторити"]),
    ("repair", ["Pair again", "Связать заново", "Спарити знову"]),
    ("settings", ["Bluetooth settings", "Настройки Bluetooth", "Налаштування Bluetooth"]),
    ("connect", ["Connect", "Подключить", "Підключити"]),
    ("code_title", ["The code on the phone", "Код на телефоне", "Код на телефоні"]),
    ("key_title", ["The phone shows this number", "На телефоне это же число", "На телефоні це саме число"]),
    ("key_sub", [
        "If it is the same, tap Pair there. This computer confirms by itself.",
        "Если число совпадает, нажмите там «Подключить». Компьютер подтвердит сам.",
        "Якщо число збігається, натисніть там «Підключити». Комп'ютер підтвердить сам.",
    ]),
    ("check", ["Voice check", "Проверка голоса", "Перевірка голосу"]),
    ("check_run", ["Check", "Проверить", "Перевірити"]),
    ("check_busy", ["Checking…", "Проверяю…", "Перевіряю…"]),
    ("check_none", ["Finds out without a call whether you would be heard.", "Без звонка узнаёт, пойдёт ли голос через компьютер.", "Без дзвінка дізнається, чи піде голос через комп'ютер."]),
    ("check_ok", ["Everything works: calls can be taken here.", "Всё работает: звонки можно принимать здесь.", "Усе працює: дзвінки можна приймати тут."]),
    ("check_bad", ["The voice will not come here yet.", "Голос сюда пока не пойдёт.", "Голос сюди поки не піде."]),
    ("c_bluetooth", ["Bluetooth connection", "Соединение Bluetooth", "З'єднання Bluetooth"]),
    ("c_telephony", ["Hands-free on this computer", "Гарнитура на компьютере", "Гарнітура на комп'ютері"]),
    ("c_pipewire", ["Sound system", "Звуковая система", "Звукова система"]),
    ("c_phone", ["The phone's answer", "Ответ телефона", "Відповідь телефону"]),
    ("c_audio", ["Sound in a call", "Звук в разговоре", "Звук у розмові"]),
    ("c_audio_sub", ["Can only be heard in a real call.", "Проверяется только настоящим звонком.", "Перевіряється лише справжнім дзвінком."]),
    ("c_skipped", ["Not checked: nothing to ask with here.", "Не проверено: здесь нечем спросить.", "Не перевірено: тут нічим запитати."]),
    ("forget", ["Forget this phone", "Забыть телефон", "Забути телефон"]),
    ("forget_sub", [
        "Removes the pairing and the copy of its contacts here.",
        "Удалит сопряжение и копию контактов на этом компьютере.",
        "Видалить спарення та копію контактів на цьому комп'ютері.",
    ]),
    ("cancel", ["Cancel", "Отмена", "Скасувати"]),
    ("forget_do", ["Forget", "Забыть", "Забути"]),
    ("no_service", ["The Otsvet service is not running", "Служба Отсвета не запущена", "Служба Отсвета не запущена"]),
    ("start", ["Start", "Запустить", "Запустити"]),
    ("no_phone", ["No phone is paired", "Телефон не сопряжён", "Телефон не спарено"]),
    ("calls_off", ["The phone does not give its calls here", "Телефон не отдаёт сюда звонки", "Телефон не віддає сюди дзвінки"]),
    ("no_voice", ["The voice stays on the phone: no Bluetooth", "Голос останется на телефоне: нет Bluetooth", "Голос лишиться на телефоні: немає Bluetooth"]),
    ("set_up", ["Set up", "Настроить", "Налаштувати"]),
    ("failed", ["It did not work. Try again.", "Не получилось. Попробуйте ещё раз.", "Не вийшло. Спробуйте ще раз."]),
    // Otsvet's pairing.
    ("pair:unreachable", [
        "The phone does not answer. Open Otsvet on it and check that both are on the same network.",
        "Телефон не отвечает. Откройте на нём Отсвет и проверьте, что сеть одна и та же.",
        "Телефон не відповідає. Відкрийте на ньому Отсвет і перевірте, що мережа та сама.",
    ]),
    ("pair:changed", [
        "This is not the phone that was paired: its key is another. Forget it below, then pair again.",
        "Это не тот телефон, что был сопряжён: у него другой ключ. Забудьте его ниже и свяжите заново.",
        "Це не той телефон, що був спарений: у нього інший ключ. Забудьте його нижче та спаріть знову.",
    ]),
    ("pair:denied", ["Refused on the phone.", "На телефоне нажали «Отклонить».", "На телефоні натиснули «Відхилити»."]),
    ("pair:banned", [
        "Too many wrong tries: the phone ignores this computer for a few minutes.",
        "Слишком много неудачных попыток: несколько минут телефон не будет отвечать компьютеру.",
        "Забагато невдалих спроб: кілька хвилин телефон не відповідатиме комп'ютеру.",
    ]),
    ("pair:busy", ["The phone is asking about something else. Try again in a moment.", "Телефон сейчас спрашивает о другом. Повторите чуть позже.", "Телефон зараз запитує про інше. Повторіть трохи згодом."]),
    ("pair:wrong_code", ["Wrong code. Try again: the phone will show a new one.", "Код не подошёл. Повторите: телефон покажет новый.", "Код не підійшов. Повторіть: телефон покаже новий."]),
    ("pair:timeout", ["Nobody answered on the phone in time.", "На телефоне не ответили вовремя.", "На телефоні не відповіли вчасно."]),
    ("pair:code_timeout", ["The code was not typed in time.", "Код не ввели вовремя.", "Код не ввели вчасно."]),
    ("pair:dismissed", ["The code was closed on the phone.", "На телефоне закрыли окно с кодом.", "На телефоні закрили вікно з кодом."]),
    ("pair:refused", ["The phone refused.", "Телефон отказал.", "Телефон відмовив."]),
    ("pair:broken", ["The connection with the phone broke off.", "Связь с телефоном оборвалась.", "Зв'язок з телефоном обірвався."]),
    ("pair:unknown", ["The phone is not on this network any more.", "Телефона больше нет в этой сети.", "Телефону вже немає в цій мережі."]),
    // The calls' setting.
    ("allow:denied", ["Refused on the phone.", "На телефоне нажали «Отклонить».", "На телефоні натиснули «Відхилити»."]),
    ("allow:dismissed", ["The question was closed on the phone.", "На телефоне закрыли вопрос.", "На телефоні закрили запит."]),
    ("allow:timeout", ["Nobody answered on the phone in time.", "На телефоне не ответили вовремя.", "На телефоні не відповіли вчасно."]),
    ("allow:busy", ["The phone is asking about something else. Try again in a moment.", "Телефон сейчас спрашивает о другом. Повторите чуть позже.", "Телефон зараз запитує про інше. Повторіть трохи згодом."]),
    ("allow:no_permission", [
        "Otsvet on the phone lacks permissions. Open it there and allow what it asks for.",
        "Отсвету на телефоне не хватает разрешений. Откройте его и разрешите то, что он просит.",
        "Отсвету на телефоні бракує дозволів. Відкрийте його та дозвольте те, що він просить.",
    ]),
    ("allow:unreachable", ["The phone does not answer. Open Otsvet on it.", "Телефон не отвечает. Откройте на нём Отсвет.", "Телефон не відповідає. Відкрийте на ньому Отсвет."]),
    // Bluetooth, its pairing and the check.
    ("bt:forgotten", [
        "The phone has forgotten this computer's Bluetooth. Pair again.",
        "Телефон забыл Bluetooth этого компьютера. Свяжите заново.",
        "Телефон забув Bluetooth цього комп'ютера. Спаріть знову.",
    ]),
    ("bt:phone_keeps", [
        "The phone still remembers this computer from before. In the phone's Bluetooth settings forget the computer, then try again.",
        "Телефон ещё помнит этот компьютер с прошлого раза. В настройках Bluetooth телефона забудьте компьютер и повторите.",
        "Телефон ще пам'ятає цей комп'ютер з минулого разу. У налаштуваннях Bluetooth телефону забудьте комп'ютер і повторіть.",
    ]),
    ("bt:no_bluetooth", ["Bluetooth is off on this computer.", "На компьютере выключен Bluetooth.", "На комп'ютері вимкнено Bluetooth."]),
    ("bt:no_permission", [
        "The system did not let Otsvet pair. Pair the phone in the Bluetooth settings.",
        "Система не разрешила Отсвету сопряжение. Свяжите телефон в настройках Bluetooth.",
        "Система не дозволила Отсвету спарення. Спаріть телефон у налаштуваннях Bluetooth.",
    ]),
    ("bt:mismatch", [
        "The numbers on the phone and here differ, nothing was paired. Try again.",
        "Числа на телефоне и компьютере не совпали, сопряжения нет. Повторите.",
        "Числа на телефоні та комп'ютері не збіглися, спарення немає. Повторіть.",
    ]),
    ("bt:timeout", ["Pairing was not confirmed on the phone in time.", "На телефоне не подтвердили сопряжение вовремя.", "На телефоні не підтвердили спарення вчасно."]),
    ("bt:phone_timeout", ["Pairing was not confirmed on the phone in time.", "На телефоне не подтвердили сопряжение вовремя.", "На телефоні не підтвердили спарення вчасно."]),
    ("bt:phone_refused", ["Bluetooth pairing was refused on the phone.", "На телефоне отклонили сопряжение Bluetooth.", "На телефоні відхилили спарення Bluetooth."]),
    ("bt:phone_bluetooth", ["Bluetooth is off on the phone. Turn it on and try again.", "На телефоне выключен Bluetooth. Включите и повторите.", "На телефоні вимкнено Bluetooth. Увімкніть і повторіть."]),
    ("bt:phone_permission", [
        "Otsvet on the phone may not use Bluetooth. Allow it Nearby devices there.",
        "Отсвету на телефоне нельзя пользоваться Bluetooth. Разрешите ему «Устройства поблизости».",
        "Отсвету на телефоні не можна користуватися Bluetooth. Дозвольте йому «Пристрої поблизу».",
    ]),
    ("bt:phone_not_allowed", ["The phone does not give this computer its calls any more.", "Телефон больше не отдаёт звонки этому компьютеру.", "Телефон більше не віддає дзвінки цьому комп'ютеру."]),
    ("bt:phone_silent", ["The phone did not answer. Open Otsvet on it.", "Телефон не ответил. Откройте на нём Отсвет.", "Телефон не відповів. Відкрийте на ньому Отсвет."]),
    ("bt:no_hfp", ["Paired, but the voice link did not come up. Try again.", "Сопряжено, но голосовая связь не поднялась. Повторите.", "Спарено, але голосовий зв'язок не піднявся. Повторіть."]),
    ("bt:no_link", ["The phone does not see the voice link with this computer.", "Телефон не видит голосовой связи с компьютером.", "Телефон не бачить голосового зв'язку з комп'ютером."]),
    ("bt:not_paired", ["The phone is not paired over Bluetooth.", "Телефон не сопряжён по Bluetooth.", "Телефон не спарено через Bluetooth."]),
    ("bt:not_trusted", ["Paired, but not trusted. Pair again.", "Сопряжён, но не доверенный. Свяжите заново.", "Спарено, але не довірений. Спаріть знову."]),
    ("bt:not_connected", ["Paired, but not connected. Is the phone near, with Bluetooth on?", "Сопряжён, но не подключается. Телефон рядом и Bluetooth включён?", "Спарено, але не підключається. Телефон поруч і Bluetooth увімкнено?"]),
    ("bt:no_service", ["The sound system here cannot be a hands-free (PipeWire 1.4 or later is needed).", "Звуковая система не умеет быть гарнитурой (нужен PipeWire 1.4 или новее).", "Звукова система не вміє бути гарнітурою (потрібен PipeWire 1.4 або новіший)."]),
    ("bt:no_gateway", ["The phone's voice link did not come up.", "Голосовая связь с телефоном не поднялась.", "Голосовий зв'язок з телефоном не піднявся."]),
    ("bt:bluez_own", [
        "BlueZ took the link for itself, without sound: bluetoothd has to run with -P hfp.",
        "BlueZ забрал связь себе, без звука: bluetoothd нужно запускать с -P hfp.",
        "BlueZ забрав зв'язок собі, без звуку: bluetoothd треба запускати з -P hfp.",
    ]),
    ("bt:no_card", ["The sound system does not see the phone.", "Звуковая система не видит телефон.", "Звукова система не бачить телефон."]),
    ("bt:card_profile", ["The phone's sound card is in another profile.", "Звуковая карта телефона в другом профиле.", "Звукова карта телефону в іншому профілі."]),
    ("bt:no_role", ["The hands-free role is not enabled in WirePlumber.", "В WirePlumber не включена роль гарнитуры.", "У WirePlumber не ввімкнено роль гарнітури."]),
];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn found(id: &str, name: &str, paired: bool) -> Value {
        json!({"id": id, "name": name, "address": "192.0.2.1", "port": 47820, "paired": paired})
    }

    fn calls(id: &str, mode: &str, bond: &str) -> Value {
        json!({"id": id, "mode": mode, "connected": mode != "off", "pairing": false, "pair_step": null, "bond": bond})
    }

    #[test]
    fn each_phone_says_what_is_next() {
        let one = |f: Value, c: &[Value]| phones(&[f], c).remove(0);
        assert_eq!(one(found("a", "Pixel", false), &[]).next(), Some(Stage::Pair));
        let p = one(found("a", "Pixel", true), &[]);
        assert_eq!((p.next(), p.reached), (Some(Stage::Allow), false));
        let p = one(found("a", "Pixel", true), &[calls("a", "off", "none")]);
        assert_eq!((p.next(), p.reached), (Some(Stage::Allow), true));
        assert_eq!(one(found("a", "Pixel", true), &[calls("a", "notify", "none")]).next(), Some(Stage::Allow));
        for bond in ["none", "forgotten"] {
            let p = one(found("a", "Pixel", true), &[calls("a", "voice", bond)]);
            assert_eq!((p.next(), p.done(Stage::Bluetooth)), (Some(Stage::Bluetooth), false));
        }
        let p = one(found("a", "Pixel", true), &[calls("a", "voice", "paired")]);
        assert_eq!((p.next(), p.done(Stage::Check)), (None, false));
        // A phone that forgot this computer is not set up, whatever its calls' last word was.
        assert!(!one(found("a", "Pixel", false), &[calls("a", "voice", "paired")]).done(Stage::Bluetooth));
    }

    #[test]
    fn the_paired_phone_comes_first_and_is_the_one_shown() {
        let l = phones(&[found("a", "Alpha", false), found("b", "Beta", true)], &[]);
        assert_eq!(l.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!(first(&l).as_deref(), Some("b"));
        assert_eq!(first(&phones(&[found("a", "A", false), found("b", "B", false)], &[])), None);
        assert_eq!(first(&phones(&[found("a", "A", false)], &[])).as_deref(), Some("a"));
        assert_eq!(first(&[]), None);
    }

    #[test]
    fn the_dialer_says_what_is_wrong_and_nothing_when_nothing_is() {
        let of = |paired, c: Vec<Value>| trouble(&phones(&[found("a", "A", paired)], &c));
        assert_eq!(trouble(&[]), Some(t("no_phone")));
        assert_eq!(of(false, vec![]), Some(t("no_phone")));
        assert_eq!(of(true, vec![calls("a", "off", "none")]), Some(t("calls_off")));
        assert_eq!(of(true, vec![calls("a", "voice", "forgotten")]), Some(t("no_voice")));
        assert_eq!(of(true, vec![calls("a", "voice", "paired")]), None);
        assert_eq!(of(true, vec![calls("a", "notify", "none")]), None);
        // Away: nothing is known to be wrong.
        assert_eq!(of(true, vec![]), None);
    }

    /// Every code otsvetd gives has words here, in all three languages.
    #[test]
    fn every_failure_has_words() {
        for (stage, codes) in [
            (Stage::Pair, "unknown unreachable changed broken denied banned busy wrong_code timeout dismissed refused code_timeout"),
            (Stage::Allow, "denied dismissed timeout busy no_permission unreachable"),
            (Stage::Bluetooth, "no_bluetooth no_permission mismatch timeout phone_keeps no_hfp"),
            (Stage::Check, "no_bluetooth not_paired not_trusted not_connected forgotten bluez_own no_service no_gateway no_card \
                card_profile no_role no_link phone_silent phone_bluetooth phone_permission phone_not_allowed phone_timeout \
                phone_refused"),
        ] {
            for c in codes.split_whitespace() {
                assert_ne!(problem(stage, c, "?"), "?", "{stage:?} {c}");
            }
        }
        assert_eq!(problem(Stage::Check, "new_one", "as told"), "as told");
        assert_eq!(problem(Stage::Check, "new_one", ""), t("failed"));
        for (i, (k, w)) in T.iter().enumerate() {
            assert!(w.iter().all(|w| !w.is_empty()), "{k}");
            assert!(!T[..i].iter().any(|(o, _)| o == k), "{k} twice");
        }
    }

    #[test]
    fn a_refused_setting_is_told_by_its_reason() {
        assert_eq!(setup_code("GDBus.Error:x: the phone's person said no"), "denied");
        assert_eq!(setup_code("nobody answered the question on the phone"), "timeout");
        assert_eq!(setup_code("the phone could not be reached"), "unreachable");
        assert_eq!(spaced("012345"), "012 345");
        assert_eq!(spaced("1234"), "1234");
    }
}
