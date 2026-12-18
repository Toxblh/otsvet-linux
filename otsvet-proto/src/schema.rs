//! protocol/schema (otsvet-android's, copied into `otsvet-proto/protocol`): checks a message against its JSON Schema,
//! for the tests. Only with the `schema` feature; nothing of it goes into a program.

use jsonschema::{Retrieve, Uri, Validator};
use serde_json::Value;

const BASE: &str = "https://github.com/Toxblh/otsvet-android/blob/main/protocol/schema/";

/// The schemas, by message.
pub const SCHEMAS: [(&str, &str); 10] = [
    ("common", include_str!("../protocol/schema/common.json")),
    ("welcome", include_str!("../protocol/schema/welcome.json")),
    ("hello", include_str!("../protocol/schema/hello.json")),
    ("error", include_str!("../protocol/schema/error.json")),
    ("calls", include_str!("../protocol/schema/calls.json")),
    ("call_cmd", include_str!("../protocol/schema/call_cmd.json")),
    ("contacts", include_str!("../protocol/schema/contacts.json")),
    ("calls_setup", include_str!("../protocol/schema/calls_setup.json")),
    ("calls_bt", include_str!("../protocol/schema/calls_bt.json")),
    ("call_voice", include_str!("../protocol/schema/call_voice.json")),
];

/// The schema of `message` ("welcome"), as JSON.
pub fn schema(message: &str) -> Value {
    let (_, text) = SCHEMAS
        .iter()
        .find(|(m, _)| *m == message)
        .unwrap_or_else(|| panic!("no schema for {message}"));
    serde_json::from_str(text).expect("a schema is JSON")
}

/// The other schemas a schema's `$ref`s name, from the copy here, never from the network.
struct Here;

impl Retrieve for Here {
    fn retrieve(
        &self,
        uri: &Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        let name = uri
            .as_str()
            .strip_prefix(BASE)
            .and_then(|n| n.strip_suffix(".json"))
            .ok_or_else(|| format!("not one of the protocol's schemas: {uri}"))?;
        Ok(schema(name))
    }
}

fn validator(message: &str) -> Validator {
    jsonschema::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .with_retriever(Here)
        .build(&schema(message))
        .expect("the schema compiles")
}

/// What is wrong with `value` as a `message` ("welcome"): one line per fault, with where it is; empty when it
/// validates.
pub fn errors(message: &str, value: &Value) -> Vec<String> {
    validator(message)
        .iter_errors(value)
        .map(|e| format!("{}: {e}", e.instance_path()))
        .collect()
}

/// Panics, saying what is wrong, unless `value` validates as `message`.
#[track_caller]
pub fn assert_valid(message: &str, value: &Value) {
    let e = errors(message, value);
    assert!(
        e.is_empty(),
        "not a valid {message} (protocol/schema/{message}.json):\n  {}\n{}",
        e.join("\n  "),
        serde_json::to_string_pretty(value).unwrap_or_default()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(dir: &str) -> Vec<(String, std::path::PathBuf)> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("protocol").join(dir);
        let mut all = Vec::new();
        for m in std::fs::read_dir(&root).unwrap() {
            let m = m.unwrap().path();
            for f in std::fs::read_dir(&m).unwrap() {
                let f = f.unwrap().path();
                if f.extension().is_some_and(|e| e == "json") {
                    all.push((m.file_name().unwrap().to_string_lossy().into_owned(), f));
                }
            }
        }
        all
    }

    /// As protocol/check.py: every example validates, every invalid message is refused, every message has a schema.
    #[test]
    fn every_example_validates_and_every_invalid_one_is_refused() {
        for (m, f) in files("examples") {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            assert!(errors(&m, &v).is_empty(), "{}: {:?}", f.display(), errors(&m, &v));
        }
        for (m, f) in files("invalid") {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            assert!(!errors(&m, &v).is_empty(), "{} validates", f.display());
        }
    }
}
