//! The Otsvet protocol as both ends share it (PROTOCOL.md): constants, the control channel's lines (`control`), the
//! welcome as a type (`msg`), a phone's calls (`calls`), addresses (`addr`), the text rule for what others made up
//! (`text`), the voice's datagrams (`wire`) and their redundant copies (`red`), and with the `crypt` feature pairing's
//! commitments and the sealed voice (`crypt`). No platform code.

pub mod addr;
pub mod calls;
pub mod control;
#[cfg(feature = "crash")]
pub mod crash;
#[cfg(feature = "crypt")]
pub mod crypt;
pub mod msg;
pub mod red;
#[cfg(feature = "schema")]
pub mod schema;
pub mod text;
pub mod wire;

/// The control channel's version: TLS only, with pairing (PROTOCOL.md 2, 3).
pub const VERSION: u32 = 1;
/// The phone's service (PROTOCOL.md 1).
pub const PHONE_TYPE: &str = "_otsvet._tcp";
/// The computer's, for the back channel (PROTOCOL.md 4).
pub const COMPUTER_TYPE: &str = "_otsvet-pc._tcp";
pub const PHONE_PORT: u16 = 47820;
pub const BACK_PORT: u16 = 47822;
pub const MAX_LINE: usize = 64 * 1024;
pub const APP: &str = concat!("otsvetd/", env!("CARGO_PKG_VERSION"));

pub const DBUS_NAME: &str = "dev.otsvet.Otsvet1";
pub const DBUS_PATH: &str = "/dev/otsvet/Otsvet1";

/// A title or a name as shown: the text rule, then at most 60 code points, trimmed, with `…` when cut.
pub fn short(s: &str) -> String {
    const MOST: usize = 60;
    let clean = text::line(s);
    if clean.chars().count() <= MOST {
        return clean;
    }
    let mut short: String = clean.chars().take(MOST).collect();
    short.truncate(short.trim_end().len());
    short + "…"
}

/// Writes to stdout as `print!` does, but a closed stdout ends the program quietly, with status 0.
pub fn out(args: std::fmt::Arguments) {
    use std::io::Write;
    if let Err(e) = std::io::stdout().lock().write_fmt(args) {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        panic!("failed printing to stdout: {e}");
    }
}
