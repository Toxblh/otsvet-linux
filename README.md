# Otsvet for Linux

**Your Android phone's calls, right on your Linux desktop.** See who rings, answer, dial from your contacts and talk
through the computer's speakers and microphone.

[Website](https://toxblh.github.io/otsvet/) · [Русский](README.ru.md) · [Android app](https://github.com/Toxblh/otsvet-android) · [Protocol](PROTOCOL.md)

<p align="center">
  <img src="https://raw.githubusercontent.com/Toxblh/otsvet/main/img/en-call-dark.png" width="440" alt="A call: who, how long, both voices, mute, keypad, hang up">
  <img src="https://raw.githubusercontent.com/Toxblh/otsvet/main/img/en-keypad-light.png" width="300" alt="The dialer with a number typed and its contact found">
</p>

Otsvet is a companion for your phone, in the spirit of KDE Connect. Its first job is calls. This repository is the
computer's side: the `otsvetd` service, the call window, `otsvetctl` and a GNOME Shell extension. The phone's side is
[otsvet-android](https://github.com/Toxblh/otsvet-android).

> Otsvet is young (0.1). Everything below exists and is tested on real phones, but expect rough edges.

## What it does

- **A call window of its own** (GTK 4, libadwaita): who (avatar and name), how long, mute, a keypad for tones,
  hang up; answer or decline when it rings. During a call the window cannot be closed: a call is hung up, not closed.
- **Dialer, contacts and recent calls**: type a number, or search the copy of your phone's contacts; the name of a
  typed number shows as you type.
- **The voice over Bluetooth**: the computer becomes the phone's hands-free (HFP) through PipeWire's own telephony
  or oFono, as a car would, but only for a call you take here: the link is made when you answer or dial on the
  computer, or bring a call over with the button in the call window (`otsvetctl take`), and let go when the call
  ends or you send it back to the phone (`otsvetctl return`). At any other time the phone's sound, its calls, music
  and videos, is the phone's. `otsvetctl bt-pair` (or a button on the phone) pairs Bluetooth for you, and a voice
  check says what is missing when something is.
- **Both voices, live**: a wave in the window, the other side on the left, you on the right; grey when muted.
- **GNOME Shell extension**: a green pill with a handset and the call's time in the top bar, the call pinned first in
  the notification list (with mute and hang up), and the call window always on top and on every workspace.
- **`tel:` and `callto:` links** open Otsvet with the number typed in, from Flatpak browsers too.
- **`otsvetctl`**: everything from the terminal.

| | |
|---|---|
| ![Ringing](https://raw.githubusercontent.com/Toxblh/otsvet/main/img/en-ringing-light.png) | ![Muted](https://raw.githubusercontent.com/Toxblh/otsvet/main/img/en-muted-dark.png) |
| ![Contacts and recent calls](https://raw.githubusercontent.com/Toxblh/otsvet/main/img/en-dialer-dark.png) | ![Dialling with the keypad open](https://raw.githubusercontent.com/Toxblh/otsvet/main/img/en-dialing-light.png) |

## Install

There are no packages yet: build from source. You need Rust, GStreamer, GTK 4.14+ and libadwaita 1.6+ (with their
development packages), BlueZ, and PipeWire 1.4+ with its hands-free (`hfp_hf`) or oFono for the voice. The extension
is for GNOME Shell 46–51.

```sh
git clone https://github.com/Toxblh/otsvet-linux
cd otsvet-linux
./install.sh
```

`install.sh` builds the three programs into `~/.local/bin`, installs the user services `otsvetd` and `otsvet-call`,
makes Otsvet the handler of `tel:` and `callto:` links (the Flatpak portal's choice too) and installs the GNOME
extension (seen by the shell from your next login).

It also puts `51-otsvet.conf` into `~/.config/wireplumber/wireplumber.conf.d` (WirePlumber 0.5+): this computer is then
no Bluetooth speaker, so no phone plays its music here. Headphones connected to the computer are not touched. Want the
speaker back: delete the file and run `systemctl --user restart wireplumber`.

Then open [Otsvet](https://github.com/Toxblh/otsvet-android) on the phone, on the same network, and **Otsvet** here: with
no phone paired it opens on the setup. Press *Pair*, type the code the phone shows, allow the calls on the phone, and
confirm Bluetooth there; the window goes from step to step by itself, says in words what went wrong and has a button to
try again, and checks the voice at the end. The phone button beside the keypad opens it again.

The same in a terminal:

```sh
otsvetctl phones          # the phones found
otsvetctl pair            # type the six digits the phone shows
otsvetctl setup voice     # ask the phone for calls on this computer (or choose it on the phone)
otsvetctl bt-pair         # pair Bluetooth for the voice
otsvetctl test-voice      # check that a call's voice would be heard here
```

Open **Otsvet** from your applications to dial.

## otsvetctl

```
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
```

## How it works

```
 phone (Otsvet for Android)  ──TLS, one JSON line a message──▶  otsvetd  ◀──D-Bus──  call window, GNOME extension, otsvetctl
        │                                                          │
        └──────────── Bluetooth hands-free (the voice) ────────────┘  PipeWire / oFono
```

- The phone announces itself on the local network (mDNS `_otsvet._tcp`, port 47820); `otsvetd` finds it, or takes
  an address typed by hand. No cloud, no account.
- Pairing once: the phone shows a six-digit code, you type it here; both ends pin each other's certificate and
  everything after is TLS 1.2/1.3.
- On the phone you choose, per computer: nothing, a notification about calls, or the calls themselves (`voice`).
- `otsvetd` serves D-Bus on the session bus: `dev.otsvet.Otsvet1` at `/dev/otsvet/Otsvet1` (phones, pairing) and
  `dev.otsvet.Calls1` at `/dev/otsvet/Calls1` (calls, dial, answer, tones, mute, contacts, the voice check, the
  `CallsChanged` and `Levels` signals).
- The whole protocol is in [PROTOCOL.md](PROTOCOL.md); both ends check their messages against the same schemas and
  examples.

### Voice over Wi-Fi (experimental)

`otsvetd` can also carry a call's voice over the network instead of Bluetooth (AES-GCM sealed UDP, PROTOCOL.md 5–6),
with a phone that can hand it over: the *full* Android variant with [Shizuku](https://shizuku.rikka.app/) on a phone
whose modem allows it. It is off by default: the `VoiceOverNet` property of `dev.otsvet.Calls1`, or
`OTSVET_CALL_VOICE=otsvet`. Bluetooth stays the way the voice goes.

## Privacy

- Numbers and names travel only on a paired TLS connection, and never go into a log, a crash report or a counter:
  a call is logged by its id and state, a number by its count of digits.
- The copy of your contacts and recent calls is yours: `~/.local/share/otsvet/contacts/<phone>.json`, mode 0600,
  deleted when the phone is forgotten or its setting leaves calls.
- Anonymous error reports: the release builds send what went wrong (a crash, a voice that did not start, a pairing
  that failed) to the developers' GlitchTip: the program and its version, the OS, desktop, PipeWire and GStreamer
  versions, the call states, the stack and the last 200 log lines. Before anything leaves, numbers, names, ids,
  IP and Bluetooth addresses, e-mail and home paths are taken out. At most one report per kind of failure an hour.
  Turn them off with `otsvetctl reports off`; builds without `OTSVET_DSN` send nothing.

## Building

```sh
cargo test                       # otsvet-proto, otsvetd, otsvetctl
cargo build --release -p otsvet-call   # the call window (needs GTK 4 and libadwaita)
```

| Crate | |
|---|---|
| `otsvet-proto` | the messages, the schemas, the pairing and the datagram sealing |
| `otsvetd` | the service: discovery, pairing, calls, Bluetooth, the voice, D-Bus |
| `otsvetctl` | the terminal client |
| `otsvet-call` | the call window and dialer |
| `gnome-extension/` | the call pill, the notification entry, always on top |

## License

GPL-3.0-or-later.
