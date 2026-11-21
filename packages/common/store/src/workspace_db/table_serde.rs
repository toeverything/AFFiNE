use std::borrow::Cow;
use std::vec::IntoIter as VecIntoIter;

use serde::de::{
    self, Deserialize, DeserializeSeed, Deserializer, EnumAccess, MapAccess, SeqAccess, Unexpected,
    VariantAccess, Visitor,
};
use serde::forward_to_deserialize_any;
use serde_json::Value as JsonValue;
use y_octo::{AHashMap, Any, HashMapExt, MapRead, Value};

use super::tables::DELETED_FLAG_KEY;
use crate::error::StoreResult;

/// JavaScript safe integer bounds (`Number.MAX_SAFE_INTEGER` and `Number.MIN_SAFE_INTEGER`).
const JS_MAX_SAFE_INTEGER: i64 = (1i64 << 53) - 1;
const JS_MIN_SAFE_INTEGER: i64 = -JS_MAX_SAFE_INTEGER;

pub(super) fn is_row_deleted(row: &MapRead<'_>) -> bool {
    row.is_empty() || matches!(row.get(DELETED_FLAG_KEY), Some(Value::Any(Any::True)))
}

/// Deserialize a live row directly from a transaction-scoped `MapRead` without an intermediate
/// `serde_json::Value` tree. Returns `Ok(None)` when the row is empty or soft-deleted.
pub(super) fn deserialize_map_read<T: for<'de> Deserialize<'de>>(
    row: &MapRead<'_>,
) -> StoreResult<Option<T>> {
    if is_row_deleted(row) {
        return Ok(None);
    }
    Ok(Some(T::deserialize(MapReadDeserializer { row })?))
}

/// Convert a live transaction-scoped `MapRead` to a JSON object, skipping `$$DELETED` and
/// non-`Any` entries. Returns `None` when the row is empty or soft-deleted.
pub(super) fn map_read_to_json_object(row: &MapRead<'_>) -> Option<JsonValue> {
    if is_row_deleted(row) {
        return None;
    }
    let mut obj = serde_json::Map::new();
    for (k, v) in row.iter() {
        if k == DELETED_FLAG_KEY {
            continue;
        }
        if let Value::Any(any) = v {
            obj.insert(k.to_owned(), any_to_json(&any));
        }
    }
    Some(JsonValue::Object(obj))
}

pub(super) fn any_to_json(any: &Any) -> JsonValue {
    match any {
        Any::Null | Any::Undefined => JsonValue::Null,
        Any::False => JsonValue::Bool(false),
        Any::True => JsonValue::Bool(true),
        Any::Integer(n) => JsonValue::Number((*n).into()),
        Any::BigInt64(n) => JsonValue::Number((*n).into()),
        Any::Float32(f) => serde_json::Number::from_f64(f64::from(f.0))
            .map(JsonValue::Number)
            .unwrap_or(JsonValue::Null),
        Any::Float64(f) => {
            let v = f.0;
            if v.is_finite()
                && v.fract() == 0.0
                && v >= (JS_MIN_SAFE_INTEGER as f64)
                && v <= (JS_MAX_SAFE_INTEGER as f64)
            {
                JsonValue::Number((v as i64).into())
            } else {
                serde_json::Number::from_f64(v)
                    .map(JsonValue::Number)
                    .unwrap_or(JsonValue::Null)
            }
        }
        Any::String(s) => JsonValue::String(s.clone()),
        Any::Array(arr) => JsonValue::Array(arr.iter().map(any_to_json).collect()),
        Any::Object(map) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map.iter() {
                obj.insert(k.clone(), any_to_json(v));
            }
            JsonValue::Object(obj)
        }
        Any::Binary(bytes) => JsonValue::Array(bytes.iter().map(|b| (*b).into()).collect()),
    }
}

/// Convert JSON values to `y-octo::Any` without producing lib0 `BigInt64` (tag `0x7a`),
/// matching JS `YjsTableAdapter` where integers above `i32` serialize as IEEE 754 `Float64`.
pub(super) fn json_to_any(value: &JsonValue) -> Any {
    match value {
        JsonValue::Null => Any::Null,
        JsonValue::Bool(true) => Any::True,
        JsonValue::Bool(false) => Any::False,
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                if let Ok(i32_val) = i32::try_from(i) {
                    Any::Integer(i32_val)
                } else {
                    Any::Float64((i as f64).into())
                }
            } else if let Some(u) = n.as_u64() {
                if let Ok(i32_val) = i32::try_from(u) {
                    Any::Integer(i32_val)
                } else {
                    Any::Float64((u as f64).into())
                }
            } else if let Some(f) = n.as_f64() {
                Any::Float64(f.into())
            } else {
                Any::Null
            }
        }
        JsonValue::String(s) => Any::String(s.clone()),
        JsonValue::Array(arr) => Any::Array(arr.iter().map(json_to_any).collect()),
        JsonValue::Object(obj) => {
            let mut map = AHashMap::with_capacity(obj.len());
            for (k, v) in obj {
                map.insert(k.clone(), json_to_any(v));
            }
            Any::Object(Box::new(map))
        }
    }
}

fn is_json_null(any: &Any) -> bool {
    match any {
        Any::Null | Any::Undefined => true,
        Any::Float32(f) => !f.0.is_finite(),
        Any::Float64(f) => !f.0.is_finite(),
        _ => false,
    }
}

fn visit_i64_like_json<'de, V>(value: i64, visitor: V) -> Result<V::Value, serde_json::Error>
where
    V: Visitor<'de>,
{
    if value >= 0 {
        visitor.visit_u64(value as u64)
    } else {
        visitor.visit_i64(value)
    }
}

fn any_unexpected(any: &Any) -> Unexpected<'_> {
    match any {
        Any::Null | Any::Undefined => Unexpected::Unit,
        Any::False => Unexpected::Bool(false),
        Any::True => Unexpected::Bool(true),
        Any::Integer(n) => {
            if *n >= 0 {
                Unexpected::Unsigned(*n as u64)
            } else {
                Unexpected::Signed(i64::from(*n))
            }
        }
        Any::BigInt64(n) => {
            if *n >= 0 {
                Unexpected::Unsigned(*n as u64)
            } else {
                Unexpected::Signed(*n)
            }
        }
        Any::Float32(f) => {
            if f.0.is_finite() {
                Unexpected::Float(f64::from(f.0))
            } else {
                Unexpected::Unit
            }
        }
        Any::Float64(f) => {
            if f.0.is_finite() {
                Unexpected::Float(f.0)
            } else {
                Unexpected::Unit
            }
        }
        Any::String(s) => Unexpected::Str(s),
        Any::Array(_) | Any::Binary(_) => Unexpected::Seq,
        Any::Object(_) => Unexpected::Map,
    }
}

struct MapReadDeserializer<'a, 't> {
    row: &'a MapRead<'t>,
}

impl<'de, 'a, 't> Deserializer<'de> for MapReadDeserializer<'a, 't> {
    type Error = serde_json::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_map(MapReadMapAccess {
            iter: self.row.iter(),
            pending_value: None,
        })
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        let mut filtered = self.row.iter().filter_map(|(key, value)| {
            if key == DELETED_FLAG_KEY {
                return None;
            }
            match value {
                Value::Any(any) => Some((key, any)),
                _ => None,
            }
        });
        let Some((variant, value)) = filtered.next() else {
            return Err(de::Error::invalid_value(
                Unexpected::Map,
                &"map with a single key",
            ));
        };
        if filtered.next().is_some() {
            return Err(de::Error::invalid_value(
                Unexpected::Map,
                &"map with a single key",
            ));
        }
        visitor.visit_enum(MapEnumAccess {
            variant: Cow::Borrowed(variant),
            value,
        })
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
    }
}

struct MapReadMapAccess<I> {
    iter: I,
    pending_value: Option<Any>,
}

impl<'de, 't, I> MapAccess<'de> for MapReadMapAccess<I>
where
    I: Iterator<Item = (&'t str, Value)>,
{
    type Error = serde_json::Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: DeserializeSeed<'de>,
    {
        for (key, value) in self.iter.by_ref() {
            if key == DELETED_FLAG_KEY {
                continue;
            }
            let Value::Any(any) = value else {
                continue;
            };
            self.pending_value = Some(any);
            return seed
                .deserialize(StrKeyDeserializer(Cow::Borrowed(key)))
                .map(Some);
        }
        Ok(None)
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: DeserializeSeed<'de>,
    {
        let any = self
            .pending_value
            .take()
            .ok_or_else(|| de::Error::custom("map value deserialized before key"))?;
        seed.deserialize(AnyDeserializer(any))
    }
}

struct AnyDeserializer(Any);

impl<'de> Deserializer<'de> for AnyDeserializer {
    type Error = serde_json::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Any::Null | Any::Undefined => visitor.visit_unit(),
            Any::False => visitor.visit_bool(false),
            Any::True => visitor.visit_bool(true),
            Any::Integer(n) => visit_i64_like_json(i64::from(n), visitor),
            Any::BigInt64(n) => visit_i64_like_json(n, visitor),
            Any::Float32(f) => {
                let v = f64::from(f.0);
                if v.is_finite() {
                    visitor.visit_f64(v)
                } else {
                    visitor.visit_unit()
                }
            }
            Any::Float64(f) => {
                let v = f.0;
                if !v.is_finite() {
                    visitor.visit_unit()
                } else if v.fract() == 0.0
                    && v >= (JS_MIN_SAFE_INTEGER as f64)
                    && v <= (JS_MAX_SAFE_INTEGER as f64)
                {
                    // `-0.0 as i64` yields `0`, matching `any_to_json`.
                    visit_i64_like_json(v as i64, visitor)
                } else {
                    visitor.visit_f64(v)
                }
            }
            Any::String(s) => visitor.visit_string(s),
            Any::Array(arr) => visitor.visit_seq(AnySeqAccess {
                iter: arr.into_iter(),
            }),
            Any::Object(map) => visitor.visit_map(AnyObjectMapAccess {
                iter: map.into_iter(),
                pending_value: None,
            }),
            Any::Binary(bytes) => visitor.visit_seq(BinarySeqAccess {
                iter: bytes.into_iter(),
            }),
        }
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        if is_json_null(&self.0) {
            visitor.visit_none()
        } else {
            visitor.visit_some(self)
        }
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Any::String(variant) => visitor.visit_enum(UnitEnumAccess(Cow::Owned(variant))),
            Any::Object(map) => {
                if map.len() != 1 {
                    return Err(de::Error::invalid_value(
                        Unexpected::Map,
                        &"map with a single key",
                    ));
                }
                let Some((variant, value)) = map.into_iter().next() else {
                    return Err(de::Error::invalid_value(
                        Unexpected::Map,
                        &"map with a single key",
                    ));
                };
                visitor.visit_enum(MapEnumAccess {
                    variant: Cow::Owned(variant),
                    value,
                })
            }
            other => Err(de::Error::invalid_type(
                any_unexpected(&other),
                &"string or map",
            )),
        }
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
    }
}

struct AnySeqAccess {
    iter: VecIntoIter<Any>,
}

impl<'de> SeqAccess<'de> for AnySeqAccess {
    type Error = serde_json::Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some(any) => seed.deserialize(AnyDeserializer(any)).map(Some),
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct BinarySeqAccess {
    iter: VecIntoIter<u8>,
}

impl<'de> SeqAccess<'de> for BinarySeqAccess {
    type Error = serde_json::Error;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, Self::Error>
    where
        T: DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some(byte) => seed
                .deserialize(AnyDeserializer(Any::Integer(i32::from(byte))))
                .map(Some),
            None => Ok(None),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct AnyObjectMapAccess<I> {
    iter: I,
    pending_value: Option<Any>,
}

impl<'de, I> MapAccess<'de> for AnyObjectMapAccess<I>
where
    I: ExactSizeIterator<Item = (String, Any)>,
{
    type Error = serde_json::Error;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error>
    where
        K: DeserializeSeed<'de>,
    {
        match self.iter.next() {
            Some((key, value)) => {
                self.pending_value = Some(value);
                seed.deserialize(StrKeyDeserializer(Cow::Owned(key)))
                    .map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, Self::Error>
    where
        V: DeserializeSeed<'de>,
    {
        let any = self
            .pending_value
            .take()
            .ok_or_else(|| de::Error::custom("map value deserialized before key"))?;
        seed.deserialize(AnyDeserializer(any))
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.iter.len())
    }
}

struct StrKeyDeserializer<'a>(Cow<'a, str>);

impl<'de, 'a> Deserializer<'de> for StrKeyDeserializer<'a> {
    type Error = serde_json::Error;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        match self.0 {
            Cow::Borrowed(s) => visitor.visit_str(s),
            Cow::Owned(s) => visitor.visit_string(s),
        }
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_some(self)
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_enum(UnitEnumAccess(self.0))
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        visitor.visit_unit()
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
    }
}

struct UnitEnumAccess<'a>(Cow<'a, str>);

impl<'de, 'a> EnumAccess<'de> for UnitEnumAccess<'a> {
    type Error = serde_json::Error;
    type Variant = UnitOnlyVariantAccess;

    fn variant_seed<V>(self, seed: V) -> Result<(V::Value, Self::Variant), Self::Error>
    where
        V: DeserializeSeed<'de>,
    {
        let variant = seed.deserialize(StrKeyDeserializer(self.0))?;
        Ok((variant, UnitOnlyVariantAccess))
    }
}

struct UnitOnlyVariantAccess;

impl<'de> VariantAccess<'de> for UnitOnlyVariantAccess {
    type Error = serde_json::Error;

    fn unit_variant(self) -> Result<(), Self::Error> {
        Ok(())
    }

    fn newtype_variant_seed<T>(self, _seed: T) -> Result<T::Value, Self::Error>
    where
        T: DeserializeSeed<'de>,
    {
        Err(de::Error::invalid_type(
            Unexpected::UnitVariant,
            &"newtype variant",
        ))
    }

    fn tuple_variant<V>(self, _len: usize, _visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        Err(de::Error::invalid_type(
            Unexpected::UnitVariant,
            &"tuple variant",
        ))
    }

    fn struct_variant<V>(
        self,
        _fields: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        Err(de::Error::invalid_type(
            Unexpected::UnitVariant,
            &"struct variant",
        ))
    }
}

struct MapEnumAccess<'a> {
    variant: Cow<'a, str>,
    value: Any,
}

impl<'de, 'a> EnumAccess<'de> for MapEnumAccess<'a> {
    type Error = serde_json::Error;
    type Variant = AnyVariantAccess;

    fn variant_seed<V>(self, seed: V) -> Result<(V::Value, Self::Variant), Self::Error>
    where
        V: DeserializeSeed<'de>,
    {
        let variant = seed.deserialize(StrKeyDeserializer(self.variant))?;
        Ok((variant, AnyVariantAccess(self.value)))
    }
}

struct AnyVariantAccess(Any);

impl<'de> VariantAccess<'de> for AnyVariantAccess {
    type Error = serde_json::Error;

    fn unit_variant(self) -> Result<(), Self::Error> {
        Deserialize::deserialize(AnyDeserializer(self.0))
    }

    fn newtype_variant_seed<T>(self, seed: T) -> Result<T::Value, Self::Error>
    where
        T: DeserializeSeed<'de>,
    {
        seed.deserialize(AnyDeserializer(self.0))
    }

    fn tuple_variant<V>(self, len: usize, visitor: V) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        AnyDeserializer(self.0).deserialize_tuple(len, visitor)
    }

    fn struct_variant<V>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Self::Error>
    where
        V: Visitor<'de>,
    {
        AnyDeserializer(self.0).deserialize_struct("", fields, visitor)
    }
}

impl super::tables::YjsTableDoc {
    /// CRDT-merge an untrusted remote v1 update under an explicit integration step budget.
    ///
    /// On step-budget exhaustion, returns the error along with any already-integrated prefix
    /// (including unlocked pending structs and deletions) encoded relative to the pre-call state
    /// vector so the caller can persist it before requesting a diff from the live state vector.
    pub fn apply_remote_update_v1_with_budget(
        &mut self,
        update: &[u8],
        max_steps: usize,
    ) -> Result<(), (crate::error::StoreError, Option<Vec<u8>>)> {
        if update.is_empty() || update == [0, 0] {
            return Ok(());
        }
        let pre_sv = self.doc.get_state_vector();
        let prev_own_clock = pre_sv.get(&self.client_id);
        let prev_budget = self.doc.max_remote_integration_steps();
        self.doc.set_max_remote_integration_steps(max_steps);
        let apply_res = self.doc.apply_update_from_binary_v1(update);
        self.doc.set_max_remote_integration_steps(prev_budget);
        match apply_res {
            Ok(()) => {
                if let Err(err) = self.rotate_client_if_external_advanced(prev_own_clock) {
                    return Err((err, None));
                }
                self.revision = self.revision.wrapping_add(1);
                Ok(())
            }
            Err(err) => {
                let partial = if err.is_integration_step_budget() {
                    let _ = self.rotate_client_if_external_advanced(prev_own_clock);
                    self.revision = self.revision.wrapping_add(1);
                    self.doc
                        .encode_state_as_update_v1(&pre_sv)
                        .ok()
                        .filter(|b| !b.is_empty() && b.as_slice() != [0, 0])
                } else {
                    None
                };
                Err((
                    crate::error::StoreError::InvalidBinary(err.to_string()),
                    partial,
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::{Deserialize, Serialize};
    use serde_json::Value as JsonValue;
    use y_octo::{AHashMap, Any, DocOptions, HashMapExt, Value};

    use super::*;
    use crate::workspace_db::tables::{
        DocCustomPropertyInfoRow, DocPropertiesRow, FolderRow, SettingsRow, UserdataTableName,
        WorkspaceDbTableName, YjsTableDoc,
    };

    fn canonical_json_string(value: &JsonValue) -> String {
        match value {
            JsonValue::Object(map) => {
                let mut pairs: Vec<(&str, &JsonValue)> =
                    map.iter().map(|(k, v)| (k.as_str(), v)).collect();
                pairs.sort_unstable_by_key(|(k, _)| *k);
                let mut out = String::from("{");
                for (idx, (k, v)) in pairs.into_iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    out.push_str(&serde_json::to_string(k).unwrap());
                    out.push(':');
                    out.push_str(&canonical_json_string(v));
                }
                out.push('}');
                out
            }
            JsonValue::Array(items) => {
                let mut out = String::from("[");
                for (idx, item) in items.iter().enumerate() {
                    if idx > 0 {
                        out.push(',');
                    }
                    out.push_str(&canonical_json_string(item));
                }
                out.push(']');
                out
            }
            other => serde_json::to_string(other).unwrap(),
        }
    }

    fn legacy_map_to_json(map: &y_octo::Map) -> Option<JsonValue> {
        if map.is_empty() || matches!(map.get(DELETED_FLAG_KEY), Some(Value::Any(Any::True))) {
            return None;
        }
        let mut obj = serde_json::Map::new();
        for (k, v) in map.iter() {
            if k == DELETED_FLAG_KEY {
                continue;
            }
            if let Value::Any(any) = v {
                obj.insert(k, any_to_json(&any));
            }
        }
        Some(JsonValue::Object(obj))
    }

    fn legacy_get_row<T: for<'de> Deserialize<'de>>(
        doc: &y_octo::Doc,
        key: &str,
    ) -> StoreResult<Option<T>> {
        let Ok(map) = doc.get_map(key) else {
            return Ok(None);
        };
        let Some(json) = legacy_map_to_json(&map) else {
            return Ok(None);
        };
        Ok(Some(serde_json::from_value(json)?))
    }

    fn legacy_list_rows<T: for<'de> Deserialize<'de>>(doc: &y_octo::Doc) -> Vec<T> {
        let mut keys = doc.keys();
        keys.sort();
        let mut out = Vec::new();
        for key in keys {
            if let Ok(Some(row)) = legacy_get_row::<T>(doc, &key) {
                out.push(row);
            }
        }
        out
    }

    fn all_any_variants_object() -> Any {
        let mut nested = AHashMap::new();
        nested.insert("null".into(), Any::Null);
        nested.insert("undef".into(), Any::Undefined);
        nested.insert("t".into(), Any::True);
        nested.insert("f".into(), Any::False);
        nested.insert("iPos".into(), Any::Integer(42));
        nested.insert("iZero".into(), Any::Integer(0));
        nested.insert("iNeg".into(), Any::Integer(-17));
        nested.insert("iMin".into(), Any::Integer(i32::MIN));
        nested.insert("iMax".into(), Any::Integer(i32::MAX));
        nested.insert("bPos".into(), Any::BigInt64(1_795_550_000_000));
        nested.insert("bZero".into(), Any::BigInt64(0));
        nested.insert("bNeg".into(), Any::BigInt64(-9_007_199_254_740_991));
        nested.insert("bMin".into(), Any::BigInt64(i64::MIN));
        nested.insert("f32Frac".into(), Any::Float32(1.5f32.into()));
        nested.insert("f32Int".into(), Any::Float32(2.0f32.into()));
        nested.insert("f32NegZero".into(), Any::Float32((-0.0f32).into()));
        nested.insert("f32Nan".into(), Any::Float32(f32::NAN.into()));
        nested.insert("f32Inf".into(), Any::Float32(f32::INFINITY.into()));
        nested.insert("f32NegInf".into(), Any::Float32(f32::NEG_INFINITY.into()));
        nested.insert("f64Zero".into(), Any::Float64(0.0f64.into()));
        nested.insert("f64NegZero".into(), Any::Float64((-0.0f64).into()));
        nested.insert("f64SafePos".into(), Any::Float64(42.0f64.into()));
        nested.insert("f64SafeNeg".into(), Any::Float64((-42.0f64).into()));
        nested.insert(
            "f64MaxSafe".into(),
            Any::Float64((JS_MAX_SAFE_INTEGER as f64).into()),
        );
        nested.insert(
            "f64MinSafe".into(),
            Any::Float64((JS_MIN_SAFE_INTEGER as f64).into()),
        );
        nested.insert(
            "f64BeyondSafe".into(),
            Any::Float64(((JS_MAX_SAFE_INTEGER as f64) + 2.0).into()),
        );
        nested.insert("f64Frac".into(), Any::Float64(3.25f64.into()));
        nested.insert("f64Nan".into(), Any::Float64(f64::NAN.into()));
        nested.insert("f64Inf".into(), Any::Float64(f64::INFINITY.into()));
        nested.insert("f64NegInf".into(), Any::Float64(f64::NEG_INFINITY.into()));
        nested.insert("str".into(), Any::String("hello".into()));
        nested.insert(
            "arr".into(),
            Any::Array(vec![
                Any::Null,
                Any::Undefined,
                Any::Float64((-0.0f64).into()),
                Any::Float64(f64::NAN.into()),
                Any::Integer(-1),
                Any::String("item".into()),
            ]),
        );
        nested.insert("bin".into(), Any::Binary(vec![0, 1, 127, 255]));
        Any::Object(Box::new(nested))
    }

    fn insert_noise(doc: &y_octo::Doc, map: &mut y_octo::Map) {
        let mut child_map = doc.create_map().unwrap();
        child_map
            .insert("k".into(), Value::Any(Any::String("v".into())))
            .unwrap();
        let mut child_text = doc.create_text().unwrap();
        child_text.insert(0, "nested-text").unwrap();
        map.insert("noiseMap".into(), Value::Map(child_map))
            .unwrap();
        map.insert("noiseText".into(), Value::Text(child_text))
            .unwrap();
    }

    #[test]
    fn direct_serde_matches_legacy_json_across_all_any_variants_and_row_types() {
        // 1. DocPropertiesRow + JsonValue differential fixture covering all Any variants,
        //    nested CRDT noise, $$DELETED = true/false, empty ghost Y.Map, and corrupt rows.
        let props_raw = DocOptions::from_identity(1, "db$docProperties".into()).build();
        {
            let mut full = props_raw.get_or_create_map("doc-full").unwrap();
            full.insert("id".into(), Value::Any(Any::String("doc-full".into())))
                .unwrap();
            full.insert(
                "primaryMode".into(),
                Value::Any(Any::String("edgeless".into())),
            )
            .unwrap();
            full.insert("edgelessColorTheme".into(), Value::Any(Any::Undefined))
                .unwrap();
            full.insert("journal".into(), Value::Any(Any::Null))
                .unwrap();
            full.insert(
                "pageWidth".into(),
                Value::Any(Any::Float64(f64::NAN.into())),
            )
            .unwrap();
            full.insert("isTemplate".into(), Value::Any(Any::True))
                .unwrap();
            full.insert(
                "integrationType".into(),
                Value::Any(Any::Float32(f32::INFINITY.into())),
            )
            .unwrap();
            full.insert(
                "createdBy".into(),
                Value::Any(Any::Float64(f64::NEG_INFINITY.into())),
            )
            .unwrap();
            full.insert("updatedBy".into(), Value::Any(Any::String("u1".into())))
                .unwrap();
            full.insert("ext:all".into(), Value::Any(all_any_variants_object()))
                .unwrap();
            full.insert(
                "ext:negZero".into(),
                Value::Any(Any::Float64((-0.0).into())),
            )
            .unwrap();
            full.insert(
                "ext:bin".into(),
                Value::Any(Any::Binary(vec![9, 8, 7, 255])),
            )
            .unwrap();
            full.insert(DELETED_FLAG_KEY.into(), Value::Any(Any::False))
                .unwrap();
            insert_noise(&props_raw, &mut full);

            let mut deleted = props_raw.get_or_create_map("doc-deleted").unwrap();
            deleted
                .insert("id".into(), Value::Any(Any::String("doc-deleted".into())))
                .unwrap();
            deleted
                .insert(DELETED_FLAG_KEY.into(), Value::Any(Any::True))
                .unwrap();

            let _empty_ghost = props_raw.get_or_create_map("doc-empty").unwrap();

            let mut corrupt = props_raw.get_or_create_map("doc-corrupt").unwrap();
            corrupt
                .insert("id".into(), Value::Any(Any::Integer(123)))
                .unwrap();
        }
        let props_bytes = props_raw.encode_update_v1().unwrap();
        let props_table = YjsTableDoc::from_update_v1(
            WorkspaceDbTableName::DocProperties.local_doc_id(),
            WorkspaceDbTableName::DocProperties.primary_key_field(),
            WorkspaceDbTableName::DocProperties.known_fields(),
            2,
            &props_bytes,
        )
        .unwrap();

        for key in ["doc-full", "doc-deleted", "doc-empty", "doc-missing"] {
            let actual = props_table.get_row::<DocPropertiesRow>(key).unwrap();
            let expected = legacy_get_row::<DocPropertiesRow>(&props_raw, key).unwrap();
            assert_eq!(actual, expected, "DocPropertiesRow mismatch for {key}");

            let actual_val = props_table.get_row::<JsonValue>(key).unwrap();
            let expected_val = legacy_get_row::<JsonValue>(&props_raw, key).unwrap();
            assert_eq!(actual_val, expected_val, "JsonValue mismatch for {key}");
            assert_eq!(
                actual_val.as_ref().map(canonical_json_string),
                expected_val.as_ref().map(canonical_json_string),
                "JsonValue canonical serialization mismatch for {key}"
            );
        }
        assert!(
            props_table
                .get_row::<DocPropertiesRow>("doc-corrupt")
                .is_err()
        );
        assert_eq!(
            props_table.list_rows::<DocPropertiesRow>().unwrap(),
            legacy_list_rows::<DocPropertiesRow>(&props_raw)
        );
        let listed_json = props_table.list_rows::<JsonValue>().unwrap();
        let expected_json = legacy_list_rows::<JsonValue>(&props_raw);
        assert_eq!(listed_json, expected_json);
        assert_eq!(
            listed_json.len(),
            2,
            "empty ghost and deleted rows excluded"
        );

        // 2. FolderRow (no #[serde(flatten)], Option<String>, unknown extension fields).
        let folder_raw = DocOptions::from_identity(3, "db$folders".into()).build();
        for (id, parent_any) in [
            ("f-null", Any::Null),
            ("f-undef", Any::Undefined),
            ("f-nan", Any::Float64(f64::NAN.into())),
            ("f-inf", Any::Float32(f32::NEG_INFINITY.into())),
            ("f-some", Any::String("root".into())),
        ] {
            let mut row = folder_raw.get_or_create_map(id).unwrap();
            row.insert("id".into(), Value::Any(Any::String(id.into())))
                .unwrap();
            row.insert("parentId".into(), Value::Any(parent_any))
                .unwrap();
            row.insert("data".into(), Value::Any(Any::String("Folder".into())))
                .unwrap();
            row.insert("type".into(), Value::Any(Any::String("folder".into())))
                .unwrap();
            row.insert("index".into(), Value::Any(Any::String("a0".into())))
                .unwrap();
            row.insert("unknownDeep".into(), Value::Any(all_any_variants_object()))
                .unwrap();
            insert_noise(&folder_raw, &mut row);
        }
        let _folder_empty = folder_raw.get_or_create_map("f-empty").unwrap();
        let folder_table = YjsTableDoc::from_update_v1(
            WorkspaceDbTableName::Folders.local_doc_id(),
            WorkspaceDbTableName::Folders.primary_key_field(),
            WorkspaceDbTableName::Folders.known_fields(),
            4,
            &folder_raw.encode_update_v1().unwrap(),
        )
        .unwrap();
        assert_eq!(
            folder_table.list_rows::<FolderRow>().unwrap(),
            legacy_list_rows::<FolderRow>(&folder_raw)
        );

        // 3. DocCustomPropertyInfoRow (Option<String>, Option<JsonValue>, Option<bool>).
        let cp_raw = DocOptions::from_identity(5, "db$docCustomPropertyInfo".into()).build();
        {
            let mut r1 = cp_raw.get_or_create_map("cp-1").unwrap();
            r1.insert("id".into(), Value::Any(Any::String("cp-1".into())))
                .unwrap();
            r1.insert("name".into(), Value::Any(Any::Undefined))
                .unwrap();
            r1.insert("type".into(), Value::Any(Any::String("select".into())))
                .unwrap();
            r1.insert(
                "show".into(),
                Value::Any(Any::Float64(f64::INFINITY.into())),
            )
            .unwrap();
            r1.insert("index".into(), Value::Any(Any::Null)).unwrap();
            r1.insert("icon".into(), Value::Any(Any::Float32(f32::NAN.into())))
                .unwrap();
            r1.insert(
                "additionalData".into(),
                Value::Any(all_any_variants_object()),
            )
            .unwrap();
            r1.insert("isDeleted".into(), Value::Any(Any::False))
                .unwrap();
            r1.insert(
                "extraIgnored".into(),
                Value::Any(Any::Binary(vec![1, 2, 3])),
            )
            .unwrap();

            let mut r2 = cp_raw.get_or_create_map("cp-2").unwrap();
            r2.insert("id".into(), Value::Any(Any::String("cp-2".into())))
                .unwrap();
            r2.insert("type".into(), Value::Any(Any::String("text".into())))
                .unwrap();
            r2.insert(
                "additionalData".into(),
                Value::Any(Any::Float64(f64::NAN.into())),
            )
            .unwrap();
            r2.insert("isDeleted".into(), Value::Any(Any::Undefined))
                .unwrap();
        }
        let cp_table = YjsTableDoc::from_update_v1(
            WorkspaceDbTableName::DocCustomPropertyInfo.local_doc_id(),
            WorkspaceDbTableName::DocCustomPropertyInfo.primary_key_field(),
            WorkspaceDbTableName::DocCustomPropertyInfo.known_fields(),
            6,
            &cp_raw.encode_update_v1().unwrap(),
        )
        .unwrap();
        assert_eq!(
            cp_table.list_rows::<DocCustomPropertyInfoRow>().unwrap(),
            legacy_list_rows::<DocCustomPropertyInfoRow>(&cp_raw)
        );

        // 4. SettingsRow (value: JsonValue holding all Any variants + null/NaN).
        let settings_raw = DocOptions::from_identity(7, "userdata$u1$settings".into()).build();
        for (k, val) in [
            ("all", all_any_variants_object()),
            ("nan", Any::Float64(f64::NAN.into())),
            ("undef", Any::Undefined),
            ("negZero", Any::Float64((-0.0).into())),
            ("bin", Any::Binary(vec![0, 42, 255])),
        ] {
            let mut row = settings_raw.get_or_create_map(k).unwrap();
            row.insert("key".into(), Value::Any(Any::String(k.into())))
                .unwrap();
            row.insert("value".into(), Value::Any(val)).unwrap();
        }
        let settings_table = YjsTableDoc::from_update_v1(
            UserdataTableName::Settings.local_doc_id("u1"),
            UserdataTableName::Settings.primary_key_field(),
            UserdataTableName::Settings.known_fields(),
            8,
            &settings_raw.encode_update_v1().unwrap(),
        )
        .unwrap();
        let actual_settings = settings_table.list_rows::<SettingsRow>().unwrap();
        let expected_settings = legacy_list_rows::<SettingsRow>(&settings_raw);
        assert_eq!(actual_settings, expected_settings);
        let actual_canonical: Vec<(&str, String)> = actual_settings
            .iter()
            .map(|row| (row.key.as_str(), canonical_json_string(&row.value)))
            .collect();
        let expected_canonical: Vec<(&str, String)> = expected_settings
            .iter()
            .map(|row| (row.key.as_str(), canonical_json_string(&row.value)))
            .collect();
        assert_eq!(actual_canonical, expected_canonical);
    }

    #[test]
    fn direct_serde_supports_newtype_structs_and_externally_tagged_enums() {
        #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
        struct Label(String);

        #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
        enum Mode {
            Unit,
            Newtype(i64),
            Tuple(String, bool),
            Struct { count: u64, active: Option<bool> },
        }

        #[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
        struct EnumRow {
            id: Label,
            opt_label: Option<Label>,
            unit: Mode,
            newtype: Mode,
            tuple: Mode,
            structured: Mode,
        }

        let mut table = YjsTableDoc::new("db$custom", "id", &["id"], 1);
        let row = EnumRow {
            id: Label("e1".into()),
            opt_label: Some(Label("wrapped".into())),
            unit: Mode::Unit,
            newtype: Mode::Newtype(-42),
            tuple: Mode::Tuple("ok".into(), true),
            structured: Mode::Struct {
                count: 7,
                active: None,
            },
        };
        table.upsert_row(&row).unwrap();
        assert_eq!(table.get_row::<EnumRow>("e1").unwrap(), Some(row));

        let raw_doc = DocOptions::from_identity(2, "db$enum".into()).build();
        let mut m = raw_doc.get_or_create_map("only-enum").unwrap();
        m.insert("Newtype".into(), Value::Any(Any::Float64(123.0.into())))
            .unwrap();
        let bytes = raw_doc.encode_update_v1().unwrap();
        let enum_table = YjsTableDoc::from_update_v1("db$enum", "id", &[], 3, &bytes).unwrap();
        assert_eq!(
            enum_table.get_row::<Mode>("only-enum").unwrap(),
            Some(Mode::Newtype(123))
        );
        assert_eq!(
            enum_table.get_row::<Mode>("only-enum").unwrap(),
            legacy_get_row::<Mode>(&raw_doc, "only-enum").unwrap()
        );
    }
}
