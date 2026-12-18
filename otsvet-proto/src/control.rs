//! The control channel of PROTOCOL.md section 2: one JSON object per line. Only the framing and the hello live here;
//! sockets stay with each end.

use serde_json::{json, Value};

use crate::{APP, MAX_LINE, VERSION};


#[derive(Debug, PartialEq, Eq)]
pub enum LineError {
    /// More than MAX_LINE bytes, or the connection ended in the middle of a line.
    TooLongOrTruncated,
    Json(String),
}

impl std::fmt::Display for LineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LineError::TooLongOrTruncated => f.write_str("line too long or truncated"),
            LineError::Json(e) => write!(f, "bad json: {e}"),
        }
    }
}

impl std::error::Error for LineError {}

/// A message as it goes on the wire: compact JSON and `\n`.
pub fn line(v: &Value) -> String {
    let mut s = v.to_string();
    s.push('\n');
    s
}

/// A message from the bytes of one line as read (with its `\n`). Read at most MAX_LINE + 1 bytes before calling this,
/// so an endless line is refused instead of filling memory.
pub fn parse_line(buf: &[u8]) -> Result<Value, LineError> {
    if buf.len() > MAX_LINE || buf.last() != Some(&b'\n') {
        return Err(LineError::TooLongOrTruncated);
    }
    serde_json::from_slice(buf).map_err(|e| LineError::Json(e.to_string()))
}

/// The computer's first line.
pub fn hello(id: &str, name: &str, want: &[&str]) -> Value {
    json!({"t": "hello", "v": VERSION, "id": id, "name": name, "app": APP, "want": want})
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_one_object_and_a_newline_and_no_more_than_64_kib() {
        let v = json!({"t": "ping", "n": 1});
        assert_eq!(parse_line(line(&v).as_bytes()), Ok(v));
        assert_eq!(parse_line(b"{}"), Err(LineError::TooLongOrTruncated));
        let long = format!("{{\"t\":\"{}\"}}\n", "x".repeat(MAX_LINE));
        assert_eq!(parse_line(long.as_bytes()), Err(LineError::TooLongOrTruncated));
    }

    #[test]
    fn the_hello_is_the_schemas() {
        crate::schema::assert_valid("hello", &hello("4f6c1a2e", "Linux Laptop", &["calls"]));
    }
}
