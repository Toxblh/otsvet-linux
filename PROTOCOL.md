# The Otsvet protocol

Otsvet puts a phone on its person's computer: its calls first (ring, answer, dial, contacts, the voice over
Bluetooth), more later. Two ends: the **phone** (the Android app, a server) and the **computer** (`otsvetd`, a
client). This file is the reference; `otsvet-linux` keeps a copy (`PROTOCOL.md`, with the commit it came from) and
both check their messages against the schemas in `protocol/schema/`, with the same examples (`protocol/examples/`)
and the same invalid ones (`protocol/invalid/`).

Its messages and its pairing are Otsvet's (luch-android's PROTOCOL.md, sections 3, 3a and 4r), so that the code moved
from Otsvet stays the same; Otsvet is its own service with its own ports, certificates and pairings: neither app needs
the other.

## 1. Discovery

| Who | mDNS service type | Port | TXT |
|---|---|---|---|
| Phone | `_otsvet._tcp` | its TLS control port (default 47820) | `v=1`, `id=<uuid>`, `name=<display name>`, `model=<model>` |
| Computer | `_otsvet-pc._tcp` | its back channel's TLS port (default 47822, section 4) | `v=1`, `id=<uuid>`, `name=<host name>` |

- `id` is a random UUID made once and kept; names change, `id` does not.
- Nothing in a TXT record is trusted: a paired end trusts only the certificate it pinned under that `id`.
- A computer also takes a phone by its address typed by hand (`otsvetctl add 192.168.1.20`), and finds a paired
  phone again at its last address when mDNS is quiet. It never looks for a phone through a VPN interface.

## 2. Control channel

TCP from the computer to the phone's port, **TLS 1.2 or 1.3 only** (no plain port). UTF-8, one JSON object per line
(`\n`), at most 64 KiB a line. Every message has `t`. Unknown fields are ignored; an unknown `t` is answered
`{"t":"error","code":"unknown","for":"<t>"}`.

```
computer → {"t":"hello","v":1,"id":"<uuid>","name":"<host>","app":"otsvetd/0.1","want":["calls"]}
phone    → {"t":"welcome","v":1,"id":"<uuid>","name":"Pixel 8","model":"Pixel 8","app":"otsvet-android/0.1",
            "calls":{...}}                                 section 5
either   → {"t":"ping","n":<int>}          answer {"t":"pong","n":<same>}
either   → {"t":"bye"}                     then close
```

- The phone answers `hello` within 2 s or closes: with `welcome` when the computer is paired, else with the pairing
  of section 3 and the `welcome` after it.
- Either side pings every 10 s while idle; 30 s without a line is a dead connection.
- `"probe":true` in a hello: who is there; the phone answers `welcome` without `calls` and keeps nothing.
- Any number of computers may be connected at once.

## 3. Pairing

As Otsvet's section 3a, word for word, but for these:

- The commitment's label is `"otsvet-pair-1"` (not `"luch-pair-1"`): an Otsvet pairing is never a Otsvet one.
- The code is shown on the phone: a notification with the code and Deny (with the app open, a dialog); there is no
  "allow" step (`{"t":"pair","step":"code","digits":6}` at once).
- At most 10 computers are paired; the least recently used one goes. No guest mode.

```
computer → {"t":"hello","v":1,...,"pair":true}             no pin for this phone yet
phone    → {"t":"pair","step":"code","digits":6}           the code is on the phone
         or {"t":"pair_refused","reason":R,"retry_s":N,"detail":"..."} then the connection is closed
computer → {"t":"pair_commit","round":i,"c":"<hex>"}       one round per digit, i = 0..5
phone    → {"t":"pair_commit","round":i,"c":"<hex>"}
computer → {"t":"pair_open","round":i,"n":"<hex nonce>"}
phone    → {"t":"pair_open","round":i,"n":"<hex nonce>"}   or pair_refused "wrong_code"
phone    → {"t":"paired"}, then {"t":"welcome",...}
```

A commitment is `SHA-256("otsvet-pair-1" | role | round | digit | nonce | computer fp | phone fp)`: `role` the byte
`S` (computer) or `R` (phone), `round` one byte, `digit` its ASCII byte, `nonce` 16 random bytes, the fingerprints
(SHA-256 of the certificate's DER) 32 bytes each, as this side saw them in the handshake. Each round both commit
before either opens, the computer opens first. `R`: `denied`, `dismissed`, `timeout` (60 s), `wrong_code`,
`banned` (3 refusals from a key or an address within an hour: an hour), `busy` (one prompt at a time, at most 5 in
10 minutes). Both sides keep their key and their pins in storage only their user reads.

## 4. Back channel

The phone speaks first only here: TCP from the phone to the computer's `_otsvet-pc._tcp` port, TLS, each side
checking the other's certificate against its pin (the phone: the one it paired under the computer's `id`; the
computer: one it pinned for a phone). The computer listens on all its interfaces (otsvetd: 47822, else any free port).
One JSON object per line; a first line the computer does not take is answered `{"t":"error","code":"unknown"}` and
closed. The phone uses it to tell a computer with no connection that something changed for it (section 5,
`calls_setup`); the computer then connects as usual.

## 5. Calls

A phone that runs Otsvet tells the computers its person chose about its phone calls, and they answer, decline, hang up
and dial on it, as a Mac does for an iPhone. The phone is the *phone* here (it holds the TLS port and the list of
paired computers, section 3) and the computer the *computer*, on a connection of its own that shows nothing. The
call's card and its buttons always go over Otsvet; its voice goes over Bluetooth hands-free (HFP) where the phone and
the computer are also paired there, and, as an experiment, over Otsvet itself (below). Off until the phone's person
turns it on, per computer.

```
phone    → welcome.calls = {"v":1,"can":["answer","decline","hangup","dial","mute"],"voice":[],"bt_name":"Pixel 8"}
computer → hello "want":["calls"]                         subscribes
phone    → {"t":"calls","calls":[{"id":"7","state":"ringing","dir":"in","number":"+15550100","name":"Alice",
            "line":"SIM 1"}],"muted":false}               at once after the welcome, then on every change
computer → {"t":"call_cmd","do":"answer"|"decline"|"hangup","id":"7"}
         | {"t":"call_cmd","do":"dial","number":"+15550100"}
         | {"t":"call_cmd","do":"tones","id":"7","tones":"12#"}
         | {"t":"call_cmd","do":"mute","on":true}
phone    → (nothing: the next calls says it)  or {"t":"error","code":C,"for":"call_cmd","detail":"..."}
```

- **Who is told.** Only a paired computer that the phone's person switched calls on
  for, by its pinned certificate; the switch is off for every computer until then, and forgetting the pairing
  forgets it. Only such a computer's welcome has `calls`, a probe's too; to anyone else the phone says nothing of
  calls, not even that it could. Nothing is pushed without `calls` in the hello's `want`; such a connection is let in
  quietly and gets the welcome, `calls` and pings. `call_cmd` from anyone else is
  answered `not_allowed`.
- **`welcome.calls`** (schema `welcome`). `v`: 1. `can`: the `do`s this phone carries out now, with the permissions
  it has (an Android phone never lists `tones`: only the dialer may send them; they go over HFP). `voice`: the ways
  the voice can travel besides the phone's own speaker: `otsvet` when the experiment below is on and can work; HFP is
  not listed, the computer finds it itself. `bt_name`: the phone's Bluetooth name when it may read it, by which a
  computer finds the phone among its Bluetooth devices.
- **`calls`** (schema `calls`): all of the phone's calls, every time: one that is no longer listed is over.
  `id` names a call for as long as it lasts, never used again on that connection. `state`: `ringing` (incoming, not
  answered), `dialing` (outgoing, not answered yet), `active`, `held`, `ended`. `dir`: `in` or `out`, left out for a call that was already up when the phone began to watch. An `ended` call is listed
  once, with `end`: `missed` (rang and nobody answered), `declined` (declined here or from a computer), `remote` or
  `local` (who hung up, when the phone knows), else `ended`. `number`: as the network gave it; left out when the
  number is withheld or the phone may not read it. `name`: the contact's name when the phone may look it up. `line`:
  the SIM or account in words, on a phone with several. `muted`: the phone's microphone is muted in the call. A phone
  says what it knows: Android's public API does not tell `dialing` from `active` nor `held` from `active`, so an
  Android phone says `active` for both and never `held`.
- **`call_cmd`** (schema `call_cmd`). `answer` and `decline` a `ringing` call; `hangup` any call, all of them
  without `id`; `dial` a `number` (digits, `+`, `*`, `#`, and `,` or `;` for pauses; at most 64); `tones` in a call
  (DTMF: digits, `*`, `#`, `A`–`D`); `mute` with `on`. Refused with `error`, `for` `call_cmd`: `not_allowed` (calls
  are not on for this computer), `no_call` (no such call, or not in that state), `cannot` (a `do` not in `can`),
  `no_permission` (the phone's person took the permission away), `failed` (the phone's telephony refused; `detail`
  says how). Two computers at once: the first answer wins, the other hears `no_call`; both hear the next `calls`.
- **Privacy.** Numbers and names go only inside `calls` and `call_cmd`, on the paired TLS connection, to the
  computers switched on. Neither side writes them to its log, a crash or problem report or any counter: a call is
  logged by its `id`, state and direction, a number as its count of digits. Every implementation has a test that
  its log lines and reports of a call hold no digit of its number and no part of its name.
- **On the computer.** A ringing call is a notification with the name (else the number, else "Unknown caller"), the
  phone's name, Answer and Decline; a missed one a notification that stays. otsvetd: `dev.otsvet.Calls1` (docs/dbus.md), `otsvetctl`.

**Three settings, and setting up.** For each paired computer the phone keeps one of three: `voice` (the card, the
buttons, and the voice on the computer over Bluetooth), `notify` (the card only, with Decline: nothing else is in
`can`, and no Bluetooth is touched) and `off` (the default: nothing of calls goes there). `welcome.calls.mode` says
which; a phone with telephony says `{"v":1,"mode":"off","can":[]}` to a paired computer it tells nothing else, so
that the computer can offer the setup. A welcome with `calls` and no `mode` is `voice`. Either end starts the setup
and both walk the same steps: "Take calls on this computer?" (yes: `voice`, then Bluetooth below and its check), else
"Show a notification about calls here?" (yes: `notify`), else `off`.

```
computer → {"t":"calls_setup","want":"voice"|"notify"|"off"}       on a connection whose hello wants calls
phone    → {"t":"calls_setup","state":"asking"}                    the phone's person is asked (only when they are)
phone    → {"t":"calls_setup","state":"set","mode":M,"calls":{...}}   calls: welcome.calls as it is now
         or {"t":"calls_setup","state":"refused","mode":M,"reason":"denied"|"dismissed"|"timeout"|"busy"|"no_permission"}
phone    → {"t":"calls_setup","id":"<phone id>","name":"Pixel 8","mode":M}   on the computer's back channel (section 4), first line
```

The yes is always the phone's person's: a computer asking for more than it has (`off` → anything, `notify` →
`voice`) is asked about on the phone ("Linux Laptop wants to take this phone's calls", 60 s, the limits of 3a's
prompts), with the permissions the mode needs; asking for less is done at once. The phone also sends `set` by itself
on every calls connection of that computer when its person changes the setting there, and, with no such connection
(the setting was `off`), says so on the computer's back channel (section 4) (both certificates, pinned): one
line, no answer, the computer then connects with `want:["calls"]`. A connection that wants calls is let in while the
setting is `off` too, for the setup only: it gets no `calls` and may send only `calls_setup`.

**Bluetooth, paired over Otsvet.** In `voice` the two ends pair their Bluetooth by themselves as far as the systems
let them, over the connection they already trust:

```
computer → {"t":"calls_bt","do":"pair","addr":"AA:BB:CC:DD:EE:FF","name":"Linux Laptop"}   its adapter, pairable now
phone    → {"t":"calls_bt","do":"pair"}                            the phone asks the computer to begin (it answers with the line above)
phone    → {"t":"calls_bt","state":"asking"|"pairing"}             a permission is asked for; the bond is being made
phone    → {"t":"calls_bt","state":"confirm","passkey":"123456"}   the six digits the phone's pairing shows
either   → {"t":"calls_bt","state":"bonded"}                       this end holds the bond
either   → {"t":"calls_bt","state":"connected","hfp":true}         this end sees the hands-free link up
either   → {"t":"calls_bt","state":"failed","reason":R,"detail":"..."}
computer → {"t":"calls_bt","do":"check","addr"?}                   the phone answers with its state now
```

A phone cannot read its own Bluetooth address, so the computer tells its adapter's and the phone makes the bond to
it; the computer's adapter is pairable for 2 minutes from its `pair`. The phone sends on the passkey its system
shows; the computer confirms the pairing on its side by itself when, and only when, the passkey its Bluetooth asks
about equals the one that came over Otsvet within those 2 minutes (it waits up to 10 s for the line), then trusts the
device and connects hands-free. What the phone's system still asks its person (its own pairing dialog) cannot be
answered by an app. `R`: `no_bluetooth` (off or absent), `no_permission`, `refused`, `mismatch` (the passkeys
differ: nothing is confirmed), `timeout`, `not_bonded`, `no_hfp` (bonded, but the hands-free link did not come up;
`detail` says what is missing). Both ends say `bonded` and `connected` as they see them, so that each shows the
same result: the voice is counted as working only when both said `connected` with `"hfp":true` and the computer's
own check of its sound path passed. Only in `voice`: else `not_allowed`. A `check` carries the computer's adapter in
`addr` when it knows it: a phone paired with it another way (its settings, another app) keeps that address as the
computer's, as after `pair`. A bond only one end holds is none: the computer asks with a `check` before it uses one of
before, and on `not_bonded` removes its half and pairs anew; a phone that says `bonded` with nothing confirmed on the
computer holds one the computer has not, and its person is told to remove it there (`failed`, `not_bonded`).

**Voice over Bluetooth (the baseline).** Otsvet carries no voice here. A computer that is the phone's hands-free
(HFP, the computer in the HF role: PipeWire's `org.pipewire.Telephony`, or oFono) sees the same call there, and
does `answer`, `dial`, `hangup` and `tones` through it, so that the phone sends the voice to the computer as to a
headset; it finds the phone's call there by its state and number, or by `bt_name`. With no such link the commands
go over Otsvet and the voice stays on the phone: the computer says so ("control only"), it never pretends.
Being paired does not take the voice: the computer makes the hands-free link only for a call answered or dialled on it,
or one its person brings there, and lets it go when that call ends or its person gives it back to the phone. A link
that comes up by itself is let go, its sound turned away meanwhile (PipeWire's `RejectSCO`), so that a call answered or
dialled on the phone stays on the phone.

**Voice over Otsvet (experimental).** Off by default, and only where the phone can take a call's voice at all: an
Android phone needs shell-level access (Shizuku) for `CALL_AUDIO_INTERCEPTION` on Android 13+, and a modem that
supports it. The phone then lists `otsvet` in `calls.voice`.

```
computer → {"t":"call_voice","do":"start","id":"7","port":P,
            "audio":{"codec":"audio/opus","rate":48000,"channels":1,"frame_ms":20}}
phone    → {"t":"call_voice","state":"ready","id":"7","port":Q,"crypt":"aes-128-gcm",
            "key":"<base64, 16 bytes>","key_up":"<base64, 16 bytes>",
            "audio":{"codec":"audio/opus","rate":48000,"channels":1,"frame_ms":20}}
         or {"t":"error","code":"voice_unavailable"|"no_call"|"not_allowed"|"codec","for":"call_voice","detail":"..."}
either   → {"t":"call_voice","do":"stop"}        phone    → {"t":"call_voice","state":"stopped","reason":R}
```

Two sound streams of section 6, one frame a datagram, sealed. *Down*, the far end's voice: from the phone to the computer's UDP port `P`, sealed
with `key`. *Up*, the computer's microphone: from the computer to the phone's port `Q`, sealed with `key_up` (two
keys, as each stream counts its own sequence from 0 and a nonce must not repeat under one key). Each side takes
packets only from the control connection's address. `audio` in `start` is what the computer sends up and would like
down; in `ready`, what the phone sends down: `audio/opus` or `audio/pcm`, mono (`channels` 1), `rate` 48000 for Opus
(the phone resamples the call's 8 or 16 kHz), frames of 10 or 20 ms. A frame goes in one datagram (section 6), so PCM is
16000 Hz in 10 or 20 ms frames or 48000 Hz in 10 ms ones (a 48000 Hz frame of 20 ms is 1920 bytes); the Android
phone carries only `audio/pcm` yet and answers `codec` to an Opus `start`. Both streams are played at once, as soon as they come: the jitter buffer is the phone's own, 40 ms at most. The streams end with the call,
with `stop`, or with the control connection; `R`: `call_ended`, `stopped`, `failed`, or `phone`: the person took the call on the phone (its button, or the phone held to the ear), and its sound stays there: a computer that is its hands-free lets the sound go a moment so that the phone moves it to its handset. One computer at a time
(`busy` to another). The same pair of streams is what an intercom between two Otsvet devices will use; echo
cancelling is each end's own business, on its microphone before it sends (otsvetd: PipeWire's
`libpipewire-module-echo-cancel` between the microphone and the up stream, with the down stream as its reference).

**Contacts and recent calls.** In `voice` the computer keeps a copy of the phone's contacts and recent calls, as a
car does over Bluetooth's PBAP, so that its "Call" window finds a person at once and without the phone near. Over
Otsvet:

```
computer → {"t":"contacts","do":"get","have":"<tag>"}       "have": the tag of the copy it holds, or left out
phone    → {"t":"contacts","state":"list","tag":"T","part":0,"parts":3,
            "contacts":[{"name":"Alice","numbers":[{"n":"+15550100","kind":"mobile"}],"star":true}],
            "recent":[{"number":"+15550100","dir":"in","end":"missed","at":1766070000,"line":"SIM 1"}]}
         | {"t":"contacts","state":"same","tag":"T"}         the copy with that tag is the phone's as it is now
         | {"t":"error","code":"not_allowed"|"no_permission","for":"contacts"}
phone    → {"t":"contacts","state":"changed"}                the book or the recent calls changed: get again
```

- **`tag`** names the book and the recent calls as they are: the same tag, the same content. The list comes in
  `parts` lines (`part` 0 to `parts`−1, each within the 64 KiB of a line); the copy is replaced only when every part of
  one tag came, else the old one stands.
- **`contacts`**: every contact with at least one number, at most 5000. `name` as the phone shows it; `numbers`:
  `n` as stored, `kind` `mobile`, `home`, `work`, `main`, `other`, or the label the person gave; `star`: a
  favourite. **`recent`**: the last 100 calls, newest first: `number` (left out when withheld), `dir` `in` or `out`,
  `end` `missed`, `declined` or `answered`, `at` in Unix seconds, `line` on a phone with several. The name is the
  contact's, which the computer finds itself. Left out (not empty) when the phone may not read its call log:
  `recent` absent keeps the computer's own list of calls it saw.
- **`changed`** is sent at most once a minute, on every calls connection in `voice`.
- **Who.** Only in `voice` and only while the phone's person shares who is calling (else `not_allowed`);
  `no_permission` when the phone may not read its contacts. Android: `READ_CONTACTS` and `READ_CALL_LOG`, asked for
  with "Show who is calling" and explained there; Google Play's build declares neither, and there the copy comes over
  Bluetooth (below). `end` of an `out` call: `answered`, or `missed` when nobody answered.
- **Over Bluetooth instead.** Where the two are paired over Bluetooth, the computer may take the same from the
  phone's PBAP (BlueZ's obexd: `pb` and `cch`), with the phone's own "contacts and call history" question; the copy is
  the same either way. A phone's copy is the newest of the two.
- **On the computer.** The copy is the person's: in a file only they read (otsvetd:
  `$XDG_DATA_HOME/otsvet/contacts/<phone id>.json`, mode 0600), never in a log, crash or problem report (the
  privacy rule above holds for it), and deleted when the phone's pairing is forgotten or its setting leaves `voice`.

## 6. Voice datagrams

The experimental voice over Otsvet (section 5) is UDP, one sound frame a datagram: a 24-byte big-endian header, then
the frame, sealed.

| Offset | Size | Field |
|---|---|---|
| 0 | u8 | kind: 2 (sound) |
| 1 | u8 | flags: bit1 codec config (the OpusHead), bit5 redundant copies follow |
| 2 | u16 | 0 |
| 4 | u16 | 1 |
| 6 | u16 | 0 |
| 8 | u32 | frame sequence, +1 per frame, from 0 in each direction |
| 12 | u32 | pts in µs (the frame's first sample, low 32 bits) |
| 16 | u32 | frame length, the 16-byte tag counted |
| 20 | u16 | 0 |
| 22 | u16 | 0 |

Sealed with AES-128-GCM under the direction's key (`key` down, `key_up` up): nonce `kind | 0 0 0 | sequence (u32) |
0 0 0 0`, associated data the header. A frame that does not open is a lost one. With bit5, after the frame come a u8
count and that many earlier datagrams as they were sent (header, then sealed frame), within 1400 bytes in all. Each
end takes datagrams only from the control connection's address; a gap is played as silence or concealed.

## 7. Errors

`{"t":"error","code":C,"for":"<t>","detail":"..."}`: `unknown` (a `t` this end does not know), `bad` (a message that
breaks its schema), `not_allowed`, and those each section names. `detail` is for a person, never parsed.

## 8. Privacy

Numbers and names travel only inside `calls`, `call_cmd` and `contacts`, on a paired TLS connection. Neither end
writes them to a log, a crash report or a counter: a call is logged by its `id`, state and direction, a number as
its count of digits. Each implementation has a test that its log lines hold no digit of a number and no part of a
name.
