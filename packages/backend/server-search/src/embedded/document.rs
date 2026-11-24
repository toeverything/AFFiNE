use memory_indexer::{Document, FieldType, Value};
use serde_json::Value as JsonValue;

use super::schema::TableSchema;
use crate::error::{SearchError, SearchResult};

pub(super) fn compile_document(table: &TableSchema, value: &JsonValue) -> SearchResult<Document> {
  let object = value
    .as_object()
    .ok_or_else(|| SearchError::invalid_input("index document must be an object"))?;
  let explicit_id = object
    .get("_id")
    .map(|value| {
      value
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| SearchError::invalid_input("index document _id must be a string"))
    })
    .transpose()?;
  let id = match explicit_id {
    Some(id) => id,
    None => table.document_id(object)?,
  };
  let mut document = Document::new(id);
  for (name, value) in object {
    if name == "_id" || value.is_null() {
      continue;
    }
    let field = table.field(name)?;
    let values = value.as_array().map_or(std::slice::from_ref(value), Vec::as_slice);
    let values = values
      .iter()
      .filter(|value| !value.is_null())
      .map(|value| compile_value(table.field_type(field), value))
      .collect::<SearchResult<Vec<_>>>()?;
    if !values.is_empty() {
      document.add_values(field, values);
    }
  }
  Ok(document)
}

fn compile_value(field_type: &FieldType, value: &JsonValue) -> SearchResult<Value> {
  match field_type {
    FieldType::Text(_) | FieldType::Keyword => value
      .as_str()
      .map(|value| Value::String(value.into()))
      .ok_or_else(|| SearchError::invalid_input("string index value required")),
    FieldType::I64 => value
      .as_i64()
      .map(Value::I64)
      .ok_or_else(|| SearchError::invalid_input("integer index value required")),
    FieldType::Bool => value
      .as_bool()
      .map(Value::Bool)
      .ok_or_else(|| SearchError::invalid_input("boolean index value required")),
  }
}
