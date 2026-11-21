//! A small Parquet writer for flat tables: format version 1, one row group, one uncompressed
//! `PLAIN` data page for each column, and 1-bit RLE/bit-packed definition levels for optional
//! columns. The footer uses the Thrift compact protocol.
//!
//! - A `PageHeader` page size counts only the page payload. A `ColumnMetaData` total size counts
//!   the page header and the payload.
//! - A required column has no definition levels. An optional column starts with a 4-byte
//!   little-endian length and bit-packed runs of at most 64 groups (512 values).
//! - A table without rows has an empty `row_groups` list.

use std::fmt;
use std::path::Path;

/// The values of one column. `None` is a null.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnValues {
    Bool(Vec<Option<bool>>),
    I32(Vec<Option<i32>>),
    I64(Vec<Option<i64>>),
    Utf8(Vec<Option<String>>),
}

impl ColumnValues {
    fn len(&self) -> usize {
        match self {
            Self::Bool(v) => v.len(),
            Self::I32(v) => v.len(),
            Self::I64(v) => v.len(),
            Self::Utf8(v) => v.len(),
        }
    }

    fn is_null(&self, row: usize) -> bool {
        match self {
            Self::Bool(v) => v.get(row).is_some_and(Option::is_none),
            Self::I32(v) => v.get(row).is_some_and(Option::is_none),
            Self::I64(v) => v.get(row).is_some_and(Option::is_none),
            Self::Utf8(v) => v.get(row).is_some_and(Option::is_none),
        }
    }

    /// The Parquet physical type.
    fn physical_type(&self) -> i32 {
        match self {
            Self::Bool(_) => 0,
            Self::I32(_) => 1,
            Self::I64(_) => 2,
            Self::Utf8(_) => 6,
        }
    }

    /// The `PLAIN` bytes of the values that are not null.
    fn put_plain(&self, out: &mut Vec<u8>) -> Result<(), ParquetError> {
        match self {
            Self::Bool(v) => put_bits(out, v.iter().flatten().copied()),
            Self::I32(v) => v.iter().flatten().for_each(|x| out.extend(x.to_le_bytes())),
            Self::I64(v) => v.iter().flatten().for_each(|x| out.extend(x.to_le_bytes())),
            Self::Utf8(v) => {
                for text in v.iter().flatten() {
                    let len = u32::try_from(text.len()).map_err(|_| ParquetError::TooLarge)?;
                    out.extend(len.to_le_bytes());
                    out.extend(text.as_bytes());
                }
            }
        }
        Ok(())
    }
}

/// One named column.
#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub required: bool,
    pub values: ColumnValues,
}

impl Column {
    pub fn required(name: &str, values: ColumnValues) -> Self {
        Self {
            name: name.to_owned(),
            required: true,
            values,
        }
    }

    pub fn optional(name: &str, values: ColumnValues) -> Self {
        Self {
            name: name.to_owned(),
            required: false,
            values,
        }
    }
}

/// Why a table cannot be written.
#[derive(Debug, PartialEq, Eq)]
pub enum ParquetError {
    /// The columns have different lengths.
    RaggedColumns,
    /// A required column has a null.
    NullInRequired(String),
    /// A size does not fit in the `i32` fields of the format.
    TooLarge,
}

impl fmt::Display for ParquetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RaggedColumns => f.write_str("the columns have different lengths"),
            Self::NullInRequired(name) => write!(f, "the required column {name} has a null"),
            Self::TooLarge => f.write_str("a size is larger than the format allows"),
        }
    }
}

impl std::error::Error for ParquetError {}

fn i32_of(value: usize) -> Result<i32, ParquetError> {
    i32::try_from(value).map_err(|_| ParquetError::TooLarge)
}

fn i64_of(value: usize) -> Result<i64, ParquetError> {
    i64::try_from(value).map_err(|_| ParquetError::TooLarge)
}

fn put_uvarint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

/// Packs booleans eight to a byte, least significant bit first.
fn put_bits(out: &mut Vec<u8>, bits: impl Iterator<Item = bool>) {
    let mut byte = 0u8;
    let mut used = 0;
    for bit in bits {
        byte |= u8::from(bit) << used;
        used += 1;
        if used == 8 {
            out.push(byte);
            (byte, used) = (0, 0);
        }
    }
    if used > 0 {
        out.push(byte);
    }
}

/// The largest number of 8-value groups in one bit-packed run.
const MAX_RUN_GROUPS: usize = 64;

/// The 1-bit definition levels of an optional column: a 4-byte length, then bit-packed runs.
fn put_definition_levels(out: &mut Vec<u8>, values: &ColumnValues) -> Result<(), ParquetError> {
    let mut levels = Vec::new();
    let rows = values.len();
    let mut start = 0;
    while start < rows {
        let end = rows.min(start + MAX_RUN_GROUPS * 8);
        let groups = (end - start).div_ceil(8);
        put_uvarint(&mut levels, ((groups as u64) << 1) | 1);
        put_bits(&mut levels, (start..end).map(|row| !values.is_null(row)));
        start = end;
    }
    let len = u32::try_from(levels.len()).map_err(|_| ParquetError::TooLarge)?;
    out.extend(len.to_le_bytes());
    out.extend(levels);
    Ok(())
}

// Thrift compact protocol type codes.
const T_I32: u8 = 5;
const T_I64: u8 = 6;
const T_BINARY: u8 = 8;
const T_LIST: u8 = 9;
const T_STRUCT: u8 = 12;

/// A Thrift compact protocol writer. Fields of a struct go in ascending ID order.
#[derive(Default)]
struct Compact {
    out: Vec<u8>,
    last_id: i16,
    outer_ids: Vec<i16>,
}

impl Compact {
    fn field(&mut self, id: i16, kind: u8) {
        match id - self.last_id {
            delta @ 1..=15 => self.out.push(((delta as u8) << 4) | kind),
            _ => {
                self.out.push(kind);
                put_uvarint(&mut self.out, zigzag(i64::from(id)));
            }
        }
        self.last_id = id;
    }

    fn i32(&mut self, id: i16, value: i32) {
        self.field(id, T_I32);
        put_uvarint(&mut self.out, zigzag(i64::from(value)));
    }

    fn i64(&mut self, id: i16, value: i64) {
        self.field(id, T_I64);
        put_uvarint(&mut self.out, zigzag(value));
    }

    fn binary(&mut self, id: i16, bytes: &[u8]) {
        self.field(id, T_BINARY);
        self.raw_binary(bytes);
    }

    fn raw_binary(&mut self, bytes: &[u8]) {
        put_uvarint(&mut self.out, bytes.len() as u64);
        self.out.extend_from_slice(bytes);
    }

    fn list(&mut self, id: i16, element: u8, len: usize) {
        self.field(id, T_LIST);
        if len < 15 {
            self.out.push(((len as u8) << 4) | element);
        } else {
            self.out.push(0xF0 | element);
            put_uvarint(&mut self.out, len as u64);
        }
    }

    /// Starts a struct field (`Some(id)`) or a struct element of a list (`None`).
    fn begin(&mut self, id: Option<i16>) {
        if let Some(id) = id {
            self.field(id, T_STRUCT);
        }
        self.outer_ids.push(self.last_id);
        self.last_id = 0;
    }

    fn end(&mut self) {
        self.out.push(0);
        self.last_id = self.outer_ids.pop().unwrap_or(0);
    }
}

/// What the footer needs to know about one written column chunk.
struct Chunk {
    num_values: i64,
    total_size: i64,
    page_offset: i64,
}

/// Writes `columns` as one Parquet file and returns its bytes.
pub fn encode_table(columns: &[Column]) -> Result<Vec<u8>, ParquetError> {
    let rows = columns.first().map_or(0, |c| c.values.len());
    if columns.iter().any(|c| c.values.len() != rows) {
        return Err(ParquetError::RaggedColumns);
    }
    if let Some(column) = columns
        .iter()
        .find(|c| c.required && (0..rows).any(|row| c.values.is_null(row)))
    {
        return Err(ParquetError::NullInRequired(column.name.clone()));
    }
    let mut out = b"PAR1".to_vec();
    let mut chunks = Vec::new();
    for column in columns.iter().filter(|_| rows > 0) {
        let mut payload = Vec::new();
        if !column.required {
            put_definition_levels(&mut payload, &column.values)?;
        }
        column.values.put_plain(&mut payload)?;
        let mut header = Compact::default();
        header.i32(1, 0); // DATA_PAGE
        header.i32(2, i32_of(payload.len())?);
        header.i32(3, i32_of(payload.len())?);
        header.begin(Some(5));
        header.i32(1, i32_of(rows)?);
        header.i32(2, 0); // PLAIN
        header.i32(3, 3); // RLE definition levels
        header.i32(4, 3); // RLE repetition levels
        header.end();
        header.out.push(0);
        chunks.push(Chunk {
            num_values: i64_of(rows)?,
            total_size: i64_of(header.out.len() + payload.len())?,
            page_offset: i64_of(out.len())?,
        });
        out.extend(header.out);
        out.extend(payload);
    }
    let footer = encode_footer(columns, &chunks, i64_of(rows)?)?;
    let footer_len = u32::try_from(footer.len()).map_err(|_| ParquetError::TooLarge)?;
    out.extend(footer);
    out.extend(footer_len.to_le_bytes());
    out.extend(b"PAR1");
    Ok(out)
}

fn encode_footer(columns: &[Column], chunks: &[Chunk], rows: i64) -> Result<Vec<u8>, ParquetError> {
    let mut meta = Compact::default();
    meta.i32(1, 1);
    meta.list(2, T_STRUCT, columns.len() + 1);
    meta.begin(None);
    meta.binary(4, b"schema");
    meta.i32(5, i32_of(columns.len())?);
    meta.end();
    for column in columns {
        meta.begin(None);
        meta.i32(1, column.values.physical_type());
        meta.i32(3, i32::from(!column.required));
        meta.binary(4, column.name.as_bytes());
        if matches!(column.values, ColumnValues::Utf8(_)) {
            meta.i32(6, 0); // UTF8
        }
        meta.end();
    }
    meta.i64(3, rows);
    meta.list(4, T_STRUCT, usize::from(!chunks.is_empty()));
    if !chunks.is_empty() {
        meta.begin(None);
        meta.list(1, T_STRUCT, chunks.len());
        for (column, chunk) in columns.iter().zip(chunks) {
            meta.begin(None);
            meta.i64(2, 0);
            meta.begin(Some(3));
            meta.i32(1, column.values.physical_type());
            let encodings: &[i64] = if column.required { &[0] } else { &[0, 3] };
            meta.list(2, T_I32, encodings.len());
            for &encoding in encodings {
                put_uvarint(&mut meta.out, zigzag(encoding));
            }
            meta.list(3, T_BINARY, 1);
            meta.raw_binary(column.name.as_bytes());
            meta.i32(4, 0); // UNCOMPRESSED
            meta.i64(5, chunk.num_values);
            meta.i64(6, chunk.total_size);
            meta.i64(7, chunk.total_size);
            meta.i64(9, chunk.page_offset);
            meta.end();
            meta.end();
        }
        meta.i64(2, chunks.iter().map(|c| c.total_size).sum());
        meta.i64(3, rows);
        meta.end();
    }
    meta.binary(6, b"ui-harness parquet_v1");
    meta.out.push(0);
    Ok(meta.out)
}

/// Writes `columns` to the Parquet file at `path`.
pub fn write_table(path: &Path, columns: &[Column]) -> std::io::Result<()> {
    let bytes = encode_table(columns).map_err(std::io::Error::other)?;
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn footer_len(bytes: &[u8]) -> usize {
        let at = bytes.len() - 8;
        u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize
    }

    #[test]
    fn encode_table_frames_pages_and_footer() {
        let cases = [
            (vec![Column::required("a", ColumnValues::I64(vec![]))], 4),
            (
                vec![
                    Column::required("a", ColumnValues::I32(vec![Some(-1), Some(i32::MAX)])),
                    Column::optional("b", ColumnValues::Utf8(vec![None, Some("é".into())])),
                ],
                // Two 17-byte page headers. Page 1: 8 value bytes. Page 2: 4 + 2 level bytes
                // and 4 + 2 value bytes.
                4 + 17 + 8 + 17 + 12,
            ),
        ];
        for (columns, footer_start) in cases {
            let bytes = encode_table(&columns).unwrap();
            assert_eq!(&bytes[..4], b"PAR1");
            assert_eq!(&bytes[bytes.len() - 4..], b"PAR1");
            assert_eq!(bytes.len() - 8 - footer_len(&bytes), footer_start);
        }
    }

    #[test]
    fn definition_levels_split_runs_at_512_values() {
        let values = ColumnValues::Bool(
            (0..1030usize)
                .map(|i| (!i.is_multiple_of(3)).then_some(true))
                .collect(),
        );
        let mut out = Vec::new();
        put_definition_levels(&mut out, &values).unwrap();
        // Runs of 512, 512, and 6 values: varint headers (64 << 1) | 1 = 129 (2 bytes) and
        // (1 << 1) | 1 = 3 (1 byte).
        let groups = 64 + 64 + 1;
        assert_eq!(out.len(), 4 + 2 + 2 + 1 + groups);
        assert_eq!(&out[4..6], &[0x81, 0x01]);
        assert_eq!(
            out[6], 0b1011_0110,
            "rows 0..8 with every third row null, LSB first"
        );
    }

    #[test]
    fn encode_table_rejects_bad_tables() {
        let cases = [
            (
                vec![
                    Column::required("a", ColumnValues::I64(vec![Some(1)])),
                    Column::required("b", ColumnValues::I64(vec![])),
                ],
                ParquetError::RaggedColumns,
            ),
            (
                vec![Column::required("a", ColumnValues::Bool(vec![None]))],
                ParquetError::NullInRequired("a".into()),
            ),
        ];
        for (columns, error) in cases {
            assert_eq!(encode_table(&columns), Err(error));
        }
    }

    #[test]
    fn compact_writes_long_field_deltas_and_long_lists() {
        let mut c = Compact::default();
        c.i32(1, -1);
        c.i64(20, 1);
        c.list(21, T_I32, 15);
        assert_eq!(c.out, [0x15, 0x01, 0x06, 0x28, 0x02, 0x19, 0xF5, 0x0F]);
    }

    /// Writes edge-case tables to `<temp>/ui-harness-parquet-edges/` so that a real reader
    /// (DuckDB, PyArrow) can check them after the test run.
    #[test]
    fn write_table_writes_edge_case_tables() {
        let dir = std::env::temp_dir().join("ui-harness-parquet-edges");
        std::fs::create_dir_all(&dir).unwrap();
        let rows = 1_030;
        let mixed = |i: usize| (!i.is_multiple_of(3)).then_some(i);
        let tables = [
            (
                "empty",
                vec![
                    Column::required("a", ColumnValues::I64(vec![])),
                    Column::optional("b", ColumnValues::Utf8(vec![])),
                ],
            ),
            (
                "bounds",
                vec![
                    Column::required(
                        "i64",
                        ColumnValues::I64(vec![Some(i64::MIN), Some(-1), Some(0), Some(i64::MAX)]),
                    ),
                    Column::required(
                        "i32",
                        ColumnValues::I32(vec![Some(i32::MIN), Some(-1), Some(0), Some(i32::MAX)]),
                    ),
                    Column::required(
                        "utf8",
                        ColumnValues::Utf8(
                            ["", "a", "é中文", "🦀 emoji"]
                                .map(|s| Some(s.into()))
                                .into(),
                        ),
                    ),
                    Column::optional("all_null", ColumnValues::I64(vec![None; 4])),
                ],
            ),
            (
                "mixed",
                vec![
                    Column::required(
                        "row",
                        ColumnValues::I64((0..rows).map(|i| Some(i as i64)).collect()),
                    ),
                    Column::optional(
                        "opt_i64",
                        ColumnValues::I64((0..rows).map(|i| mixed(i).map(|v| v as i64)).collect()),
                    ),
                    Column::optional(
                        "opt_i32",
                        ColumnValues::I32((0..rows).map(|i| mixed(i).map(|v| v as i32)).collect()),
                    ),
                    Column::optional(
                        "opt_bool",
                        ColumnValues::Bool(
                            (0..rows)
                                .map(|i| mixed(i).map(|v| v.is_multiple_of(2)))
                                .collect(),
                        ),
                    ),
                    Column::required(
                        "bool",
                        ColumnValues::Bool((0..rows).map(|i| Some(i.is_multiple_of(5))).collect()),
                    ),
                    Column::optional(
                        "opt_utf8",
                        ColumnValues::Utf8(
                            (0..rows)
                                .map(|i| mixed(i).map(|v| format!("行{v}")))
                                .collect(),
                        ),
                    ),
                ],
            ),
        ];
        for (name, columns) in tables {
            write_table(&dir.join(format!("{name}.parquet")), &columns).unwrap();
        }
    }
}
