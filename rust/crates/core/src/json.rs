//! JSON from outside, in which nothing may be there twice. Otherwise it wouldn't be clear which one
//! counts.

use serde::{
    Deserialize, Deserializer,
    de::{Error as _, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::fmt;

struct Strict(Value);

struct Read;

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Read).map(Strict)
    }
}

impl<'de> Visitor<'de> for Read {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Value, A::Error> {
        let mut all = Vec::new();
        while let Some(Strict(item)) = items.next_element()? {
            all.push(item);
        }
        Ok(Value::Array(all))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Value, A::Error> {
        let mut all = Map::new();
        while let Some((name, Strict(value))) = fields.next_entry::<String, Strict>()? {
            if all.insert(name, value).is_some() {
                return Err(A::Error::custom("something is there twice"));
            }
        }
        Ok(Value::Object(all))
    }
}

/// `None` if it isn't JSON, is nested too deep, or names something twice.
pub fn read_strictly(bytes: &[u8]) -> Option<Value> {
    let Strict(value) = serde_json::from_slice(bytes).ok()?;
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_has_one_meaning_is_read() {
        let good = br#" {"a": [1, -2, 0.5, "x", null, true], "b": {"a": {}}} "#;
        let expected = json!({"a": [1, -2, 0.5, "x", null, true], "b": {"a": {}}});
        assert_eq!(read_strictly(good), Some(expected));
        let deep = "[".repeat(100_000);
        for bad in [
            &b""[..],
            b"nothing",
            b"{} {}",
            b"NaN",
            b"\xff",
            br#"{"a": 1, "a": 1}"#,
            br#"[{"b": {"a": 1, "a": 2}}]"#,
            deep.as_bytes(),
        ] {
            assert_eq!(read_strictly(bad), None);
        }
    }
}
