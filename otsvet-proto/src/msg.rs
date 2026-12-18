//! The messages protocol/schema writes down, as types: `welcome` here, the calls' in `calls`. Reading is lenient, as
//! PROTOCOL.md 2 asks: a field of the wrong type reads as absent and the rest of the message as usual, an unknown
//! field is ignored. Writing leaves out every field that is `None`.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// A message of the control channel: its `t`, and how it reads from and turns into JSON.
pub trait Message: Serialize + DeserializeOwned + Default {
    const T: &'static str;

    /// The message as it goes on the wire, `t` first among equals.
    fn to_value(&self) -> Value {
        let mut v = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Value::Object(o) = &mut v {
            o.insert("t".into(), Value::String(Self::T.into()));
        }
        v
    }

    /// Reads a message, whatever its `t`: fields that do not fit are left out, never an error.
    fn read(v: &Value) -> Self {
        Self::deserialize(v).unwrap_or_default()
    }
}

/// A field read leniently: of the wrong type, it is as if it were not there.
pub(crate) fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Option<T>, D::Error> {
    Ok(T::deserialize(Value::deserialize(d)?).ok())
}

/// A required field read leniently: of the wrong type or missing, its default.
pub(crate) fn lenient_or_default<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(
    d: D,
) -> Result<T, D::Error> {
    Ok(T::deserialize(Value::deserialize(d)?).unwrap_or_default())
}

/// A list read leniently entry by entry: an entry of the wrong type is left out, the others read (`modes`,
/// `decoders`, `hw.audio`...).
pub(crate) fn lenient_list<'de, D: Deserializer<'de>, T: DeserializeOwned>(
    d: D,
) -> Result<Option<Vec<T>>, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Array(a) => Some(
            a.into_iter()
                .filter_map(|v| T::deserialize(v).ok())
                .collect(),
        ),
        _ => None,
    })
}

/// The phone's answer to `hello` (PROTOCOL.md 2; protocol/schema/welcome.json).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Welcome {
    #[serde(deserialize_with = "lenient_or_default")]
    pub v: u32,
    #[serde(deserialize_with = "lenient_or_default")]
    pub id: String,
    #[serde(deserialize_with = "lenient_or_default")]
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub app: Option<String>,
    /// Calls (PROTOCOL.md 5): only to a paired computer.
    #[serde(skip_serializing_if = "Option::is_none", deserialize_with = "lenient")]
    pub calls: Option<crate::calls::WelcomeCalls>,
}

impl Message for Welcome {
    const T: &'static str = "welcome";
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(path: &str) -> Value {
        let p = format!("{}/protocol/examples/{path}", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    /// Every welcome of the examples reads, and is written back as the schema has it.
    #[test]
    fn every_welcome_reads_and_is_written_as_it_came() {
        for f in ["voice", "off", "probe"] {
            let v = example(&format!("welcome/{f}.json"));
            let w = Welcome::read(&v);
            assert_eq!(w.to_value(), v, "{f}");
            crate::schema::assert_valid("welcome", &w.to_value());
        }
        assert_eq!(Welcome::read(&example("welcome/voice.json")).calls.unwrap().mode(), "voice");
    }

    #[test]
    fn a_field_of_the_wrong_type_reads_as_absent() {
        let w = Welcome::read(&serde_json::json!({"t": "welcome", "v": 1, "id": "p", "name": 7, "model": 3}));
        assert_eq!((w.id.as_str(), w.name.as_str(), w.model), ("p", "", None));
    }
}
