use memory_indexer::{FieldId, FieldOptions, FieldType, PositionEncoding, Schema, TextOptions};

use crate::error::{SearchError, SearchResult};

pub(super) struct TableSchema {
  pub schema: Schema,
  resolve_field: fn(&str) -> Option<FieldId>,
  id_fields: &'static [&'static str],
}

macro_rules! table_schema {
  (@name $name:ident $literal:literal) => { $literal };
  (@name $name:ident) => { stringify!($name) };

  ($id_fields:expr; $($name:ident $(as $literal:literal)?: $kind:ident($($option:expr),*)),+ $(,)?) => {{
    #[allow(non_camel_case_types)]
    #[repr(u16)]
    enum Id {
      $($name),+
    }
    let mut builder = Schema::builder().position_encoding(PositionEncoding::Bytes);
    $($kind(&mut builder, table_schema!(@name $name $($literal)?) $(, $option)*);)+
    TableSchema {
      schema: builder.build().expect("static server index schema must be valid"),
      resolve_field: |name| match name {
        $(table_schema!(@name $name $($literal)?) => Some(FieldId(Id::$name as u16)),)+
        _ => None,
      },
      id_fields: $id_fields,
    }
  }};
}

impl TableSchema {
  pub fn doc() -> Self {
    table_schema! {
      &["generation_id", "workspace_id", "doc_id", "source_version", "permission_version"];
      workspace_id: keyword(true, false),
      workspace_token: keyword(true, false),
      generation_id: keyword(true, false),
      source_version: integer(true),
      permission_version: integer(false),
      doc_id: keyword(true, true),
      doc_token: keyword(true, false),
      title: text(FieldOptions::indexed_stored()),
      summary: keyword(false, false),
      journal: keyword(false, false),
      created_by_user_id: keyword(true, false),
      updated_by_user_id: keyword(true, false),
      acl_read_tokens: keyword(true, false),
      acl_public_readable: boolean(),
      acl_member_default_readable: boolean(),
      created_at: integer(true),
      updated_at: integer(true),
    }
  }

  pub fn block() -> Self {
    table_schema! {
      &["generation_id", "workspace_id", "doc_id", "source_version", "permission_version", "block_id"];
      workspace_id: keyword(true, false),
      unit_id: keyword(true, false),
      source_hash: keyword(true, false),
      visibility: keyword(true, false),
      element_id: keyword(true, false),
      frame_id: keyword(true, false),
      source_block_id: keyword(true, false),
      flavour: keyword(true, false),
      blob: keyword(true, false),
      ref_doc_id: keyword(true, false),
      parent_flavour: keyword(true, false),
      parent_block_id: keyword(true, false),
      created_by_user_id: keyword(true, false),
      updated_by_user_id: keyword(true, false),
      doc_id: keyword(true, true),
      workspace_token: keyword(true, false),
      generation_id: keyword(true, false),
      source_version: integer(true),
      permission_version: integer(false),
      doc_token: keyword(true, false),
      block_id: keyword(true, true),
      block_token: keyword(true, false),
      content: text(FieldOptions::indexed_stored().multi_value()),
      reference as "ref": keyword(false, false),
      additional: keyword(false, false),
      markdown_preview: keyword(false, false),
      projection_version: integer(false),
      created_at: integer(true),
      updated_at: integer(true),
      acl_read_tokens: keyword(true, false),
      acl_public_readable: boolean(),
      acl_member_default_readable: boolean(),
    }
  }

  pub fn document_id(&self, document: &serde_json::Map<String, serde_json::Value>) -> SearchResult<String> {
    self
      .id_fields
      .iter()
      .map(|field| {
        let value = document
          .get(*field)
          .ok_or_else(|| SearchError::invalid_input(format!("index document {field} is required")))?;
        value
          .as_str()
          .map(str::to_owned)
          .or_else(|| value.as_i64().map(|value| value.to_string()))
          .ok_or_else(|| SearchError::invalid_input(format!("index document {field} has invalid identity type")))
      })
      .collect::<SearchResult<Vec<_>>>()
      .map(|parts| parts.join("/"))
  }

  pub fn field(&self, name: &str) -> SearchResult<FieldId> {
    (self.resolve_field)(name).ok_or_else(|| SearchError::invalid_input(format!("unknown index field {name}")))
  }

  pub fn field_name(&self, field: FieldId) -> &str {
    &self.schema.field(field).expect("field belongs to table schema").name
  }

  pub fn field_type(&self, field: FieldId) -> &FieldType {
    &self
      .schema
      .field(field)
      .expect("field belongs to table schema")
      .field_type
  }
}

fn keyword(builder: &mut memory_indexer::SchemaBuilder, name: &str, indexed: bool, sortable: bool) {
  let mut options = FieldOptions::new().stored();
  if indexed {
    options = options.indexed();
  }
  options = if sortable {
    options.sortable()
  } else {
    options.multi_value()
  };
  builder.keyword(name, options);
}

fn integer(builder: &mut memory_indexer::SchemaBuilder, name: &str, sortable: bool) {
  let mut options = FieldOptions::indexed_stored();
  if sortable {
    options = options.sortable();
  }
  builder.i64(name, options);
}

fn boolean(builder: &mut memory_indexer::SchemaBuilder, name: &str) {
  builder.bool(name, FieldOptions::indexed_stored());
}

fn text(builder: &mut memory_indexer::SchemaBuilder, name: &str, options: FieldOptions) {
  builder.text(
    name,
    TextOptions::multilingual()
      .with_pinyin()
      .with_prefix()
      .with_fuzzy()
      .with_positions(),
    options,
  );
}
