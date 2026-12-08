//! Reject duplicate object keys before typed maps can overwrite an entity.
use crate::{Error, Result};
use serde::{de::{self, DeserializeOwned, MapAccess, SeqAccess, Visitor}, Deserialize, Deserializer};
use std::{collections::BTreeSet, fmt};

struct UniqueKeys;

impl<'de> Deserialize<'de> for UniqueKeys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(KeysVisitor)
    }
}

struct KeysVisitor;
impl<'de> Visitor<'de> for KeysVisitor {
    type Value = UniqueKeys;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("JSON without duplicate object keys") }
    fn visit_bool<E: de::Error>(self, _: bool) -> std::result::Result<UniqueKeys, E> { Ok(UniqueKeys) }
    fn visit_i64<E: de::Error>(self, _: i64) -> std::result::Result<UniqueKeys, E> { Ok(UniqueKeys) }
    fn visit_u64<E: de::Error>(self, _: u64) -> std::result::Result<UniqueKeys, E> { Ok(UniqueKeys) }
    fn visit_f64<E: de::Error>(self, _: f64) -> std::result::Result<UniqueKeys, E> { Ok(UniqueKeys) }
    fn visit_str<E: de::Error>(self, _: &str) -> std::result::Result<UniqueKeys, E> { Ok(UniqueKeys) }
    fn visit_unit<E: de::Error>(self) -> std::result::Result<UniqueKeys, E> { Ok(UniqueKeys) }
    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> std::result::Result<UniqueKeys, A::Error> {
        while sequence.next_element::<UniqueKeys>()?.is_some() {}
        Ok(UniqueKeys)
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<UniqueKeys, A::Error> {
        let mut keys = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if !keys.insert(key.clone()) { return Err(de::Error::custom(format!("Duplicate JSON key: {key}"))); }
            map.next_value::<UniqueKeys>()?;
        }
        Ok(UniqueKeys)
    }
}

/// Two streaming passes: check keys recursively, then deserialize the authoritative DTO.
/// No intermediate JSON Value tree or silent last-key-wins map is constructed.
pub fn parse_json<T: DeserializeOwned>(json: &str) -> Result<T> {
    let mut deserializer = serde_json::Deserializer::from_str(json);
    UniqueKeys::deserialize(&mut deserializer).map_err(|e| Error(format!("Invalid JSON: {e}")))?;
    deserializer.end().map_err(|e| Error(format!("Invalid JSON: {e}")))?;
    serde_json::from_str(json).map_err(|e| Error(format!("Invalid JSON: {e}")))
}
