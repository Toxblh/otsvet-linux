//! otsvetctl: Otsvet from the terminal. Talks to otsvetd on the session bus.

use std::io::Write;

use serde_json::Value;
use zbus::Connection;

const USAGE: &str = "otsvetctl — Otsvet from the terminal

  phones                    the phones found and whether they are paired
  add ADDRESS[:PORT]        a phone at an address (where mDNS does not reach)
  pair PHONE                pair: type the code the phone shows
  forget PHONE              forget a phone
  calls                     the calls now
  answer | decline | hangup [CALL]
  take [CALL]               bring the sound of a call that goes on the phone to this computer
  return [CALL]             give the sound of a call back to the phone; the call goes on there
  dial NUMBER               dial from the phone
  tones DIGITS              send DTMF in the call
  mute on|off               the computer's microphone in the call
  setup voice|notify|off    ask the phone for its calls setting for this computer
  bt-pair                   pair this computer's Bluetooth with the phone (hands-free)
  test-voice                check that a call's voice would be heard here
  contacts [QUERY]          search the copy of the phone's contacts
  recent                    the phone's recent calls
  reports [on|off|test]     anonymous error reports to the developers (on unless turned off)

PHONE is an id or a name; with one phone it may be left out.";

async fn call<B>(c: &Connection, iface: &str, path: &str, method: &str, body: &B) -> Result<String, String>
where
    B: serde::ser::Serialize + zbus::zvariant::DynamicType,
{
    let m = c
        .call_method(Some("dev.otsvet.Otsvet1"), path, Some(iface), method, body)
        .await
        .map_err(|e| match e {
            zbus::Error::MethodError(_, Some(d), _) => d,
            zbus::Error::MethodError(n, None, _) if n.contains("ServiceUnknown") => {
                "otsvetd is not running (systemctl --user start otsvetd)".into()
            }
            e => e.to_string(),
        })?;
    if m.body().signature().to_string().is_empty() {
        return Ok(String::new());
    }
    m.body().deserialize::<String>().map_err(|e| e.to_string())
}

async fn main_(args: Vec<String>) -> Result<(), String> {
    let c = Connection::session().await.map_err(|e| format!("no session bus: {e}"))?;
    let o = |m: &'static str| ("dev.otsvet.Otsvet1", "/dev/otsvet/Otsvet1", m);
    let k = |m: &'static str| ("dev.otsvet.Calls1", "/dev/otsvet/Calls1", m);
    let a = |i: usize| args.get(i).cloned().unwrap_or_default();
    let phones = || async {
        let (i, p, m) = o("Phones");
        let s = call(&c, i, p, m, &()).await?;
        serde_json::from_str::<Vec<Value>>(&s).map_err(|e| e.to_string())
    };
    // An id or a name to an id; nothing for the only paired phone.
    let phone = |given: String| async move {
        let all = phones().await?;
        let found: Vec<&Value> = if given.is_empty() {
            all.iter().filter(|p| p["paired"] == true).collect()
        } else {
            all.iter()
                .filter(|p| p["id"] == given.as_str() || p["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&given)))
                .collect()
        };
        match found.as_slice() {
            [one] => Ok(one["id"].as_str().unwrap_or_default().to_string()),
            [] if given.is_empty() => Err("no paired phone: otsvetctl phones, then otsvetctl pair".to_string()),
            [] => Err(format!("no such phone: {given}")),
            _ => Err("more than one phone: name it".to_string()),
        }
    };
    let print = |s: String| {
        if let Ok(v) = serde_json::from_str::<Value>(&s) {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or(s));
        } else if !s.is_empty() {
            println!("{s}");
        }
    };
    match a(1).as_str() {
        "phones" => {
            for p in phones().await? {
                println!(
                    "{}  {}  {}:{}  {}",
                    p["id"].as_str().unwrap_or(""),
                    p["name"].as_str().unwrap_or(""),
                    p["address"].as_str().unwrap_or(""),
                    p["port"],
                    if p["paired"] == true { "paired" } else { "not paired" }
                );
            }
        }
        "add" => {
            let (i, p, m) = o("Add");
            println!("{}", call(&c, i, p, m, &(a(2),)).await?);
        }
        "pair" => {
            let id = match a(2) {
                g if g.is_empty() => {
                    let all = phones().await?;
                    let free: Vec<&Value> = all.iter().filter(|p| p["paired"] != true).collect();
                    match free.as_slice() {
                        [one] => one["id"].as_str().unwrap_or_default().to_string(),
                        [] => return Err("no phone to pair found: is Otsvet open on it, on this network?".into()),
                        _ => return Err("more than one phone: otsvetctl pair NAME".into()),
                    }
                }
                g => phone(g).await.or_else(|_| Err::<String, String>("no such phone".into()))?,
            };
            let (i, p, m) = o("Pair");
            let s: Value = serde_json::from_str(&call(&c, i, p, m, &(id.clone(),)).await?).unwrap_or_default();
            if s["step"] == "paired" {
                println!("already paired");
                return Ok(());
            }
            print!("The code on the phone: ");
            std::io::stdout().flush().ok();
            let mut code = String::new();
            std::io::stdin().read_line(&mut code).map_err(|e| e.to_string())?;
            let (i, p, m) = o("PairCode");
            call(&c, i, p, m, &(id, code.trim().to_string())).await?;
            println!("paired");
        }
        "forget" => {
            let id = phone(a(2)).await?;
            let (i, p, m) = o("Forget");
            call(&c, i, p, m, &(id,)).await?;
        }
        "calls" => {
            let (i, p, m) = k("Calls");
            print(call(&c, i, p, m, &()).await?);
        }
        w @ ("answer" | "decline" | "hangup" | "take" | "return") => {
            let id = phone(String::new()).await?;
            let (i, p, _) = k("");
            let m = match w {
                "answer" => "Answer",
                "decline" => "Decline",
                "take" => "TakeSound",
                "return" => "ReturnSound",
                _ => "Hangup",
            };
            call(&c, i, p, m, &(id, a(2))).await?;
        }
        "dial" => {
            let id = phone(String::new()).await?;
            let (i, p, m) = k("Dial");
            call(&c, i, p, m, &(id, a(2))).await?;
        }
        "tones" => {
            let id = phone(String::new()).await?;
            let (i, p, m) = k("SendTones");
            call(&c, i, p, m, &(id, String::new(), a(2))).await?;
        }
        "mute" => {
            let id = phone(String::new()).await?;
            let (i, p, m) = k("Mute");
            call(&c, i, p, m, &(id, a(2) != "off")).await?;
        }
        "setup" => {
            let id = phone(String::new()).await?;
            let (i, p, m) = k("Setup");
            print(call(&c, i, p, m, &(id, a(2))).await?);
        }
        "bt-pair" => {
            let id = phone(String::new()).await?;
            let (i, p, m) = k("PairBluetooth");
            print(call(&c, i, p, m, &(id,)).await?);
        }
        "test-voice" => {
            let id = phone(String::new()).await?;
            let (i, p, m) = k("TestVoice");
            print(call(&c, i, p, m, &(id,)).await?);
        }
        "contacts" => {
            let id = phone(String::new()).await?;
            let (i, p, m) = k("FindContacts");
            print(call(&c, i, p, m, &(id, a(2), 30u32)).await?);
        }
        "recent" => {
            let id = phone(String::new()).await?;
            let (i, p, m) = k("RecentCalls");
            print(call(&c, i, p, m, &(id,)).await?);
        }
        _ => {
            println!("{USAGE}");
        }
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    use otsvet_proto::crash;
    crash::install("otsvetctl", env!("CARGO_PKG_VERSION"));
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("reports") {
        let say = |on: bool| {
            println!(
                "error reports: {}{}",
                if on { "on" } else { "off" },
                if crash::available() { "" } else { " (this build has nowhere to send them)" }
            )
        };
        match args.get(2).map(String::as_str) {
            None => say(crash::enabled()),
            Some(w @ ("on" | "off")) => match crash::set_enabled(w == "on") {
                Ok(()) => say(w == "on"),
                Err(e) => {
                    eprintln!("otsvetctl: {e}");
                    std::process::exit(1);
                }
            },
            Some("test") => {
                if !crash::available() || !crash::enabled() {
                    eprintln!("otsvetctl: error reports are off or this build has no DSN");
                    std::process::exit(1);
                }
                crash::set_context("test", "otsvetctl reports test");
                crash::log_line("[otsvetctl] a test report, call to +7 916 123-45-67 named Test Person");
                crash::error("test", "a test report from otsvetctl");
                crash::wait(std::time::Duration::from_secs(15));
                println!("sent");
            }
            Some(_) => {
                eprintln!("{USAGE}");
                std::process::exit(2);
            }
        }
        return;
    }
    if let Err(e) = main_(args).await {
        eprintln!("otsvetctl: {e}");
        std::process::exit(1);
    }
}
