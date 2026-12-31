use serde::{Deserialize, Serialize};
use serde_json::Value;
pub const PREFIX: &str = "ANIMCHAT/1 ";
pub const LIMIT: usize = 262144;
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum Frame {
    Hello { token: String, version: String },
    Call { seq: u64, name: String, args: Value },
    CancelCall { seq: u64 },
    Cancel,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub seq: u64,
    pub ok: bool,
    pub value: Value,
}
pub fn valid_token(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
pub fn line(r: &mut impl std::io::BufRead, max: usize) -> std::io::Result<String> {
    use std::io::{BufRead, Read};
    let mut s = String::new();
    r.take(max as u64 + 1).read_line(&mut s)?;
    if s.len() > max || !s.ends_with('\n') {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(s)
}

/// JSON objects from models are untrusted. Reject ambiguous arguments before
/// converting them into a Value (where duplicate keys normally overwrite).
pub fn unique_json(bytes: &[u8]) -> serde_json::Result<Value> {
    use serde::de::{Error, MapAccess, SeqAccess, Visitor};
    struct Unique(Value);
    struct Read;
    impl<'de> Deserialize<'de> for Unique {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            d.deserialize_any(Read)
        }
    }
    impl<'de> Visitor<'de> for Read {
        type Value = Unique;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("unique JSON fields")
        }
        fn visit_map<M: MapAccess<'de>>(self, mut m: M) -> Result<Unique, M::Error> {
            let mut o = serde_json::Map::new();
            while let Some((k, v)) = m.next_entry::<String, Unique>()? {
                if o.insert(k, v.0).is_some() {
                    return Err(M::Error::custom("duplicate field"));
                }
            }
            Ok(Unique(Value::Object(o)))
        }
        fn visit_seq<S: SeqAccess<'de>>(self, mut s: S) -> Result<Unique, S::Error> {
            let mut a = Vec::new();
            while let Some(x) = s.next_element::<Unique>()? {
                a.push(x.0)
            }
            Ok(Unique(Value::Array(a)))
        }
        fn visit_i64<E: Error>(self, v: i64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_u64<E: Error>(self, v: u64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_f64<E: Error>(self, v: f64) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_bool<E: Error>(self, v: bool) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
        fn visit_unit<E: Error>(self) -> Result<Unique, E> {
            Ok(Unique(Value::Null))
        }
        fn visit_str<E: Error>(self, v: &str) -> Result<Unique, E> {
            Ok(Unique(v.into()))
        }
    }
    serde_json::from_slice::<Unique>(bytes).map(|v| v.0)
}
#[test]
fn nested_duplicate_is_invalid() {
    assert!(unique_json(br#"{"args":[{"path":"a","path":"b"}]}"#).is_err());
    assert!(unique_json(br#"{"ok":[null,true,1.2,-2,"x"]}"#).is_ok());
}
