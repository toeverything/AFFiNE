//! Fact classes, delivery modes, schemas, and the `define_fact!` macro.

/// What a fact describes. The class selects the interest bit and the default delivery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FactClass {
    /// An operation, an attention edge, a session dimension, or a fault.
    Product = 0,
    /// A span, a frame, or another timing fact.
    Perf = 1,
    /// An audit fact. It never goes through the memory ring that can drop data.
    Audit = 2,
}

impl FactClass {
    pub const fn interest_bit(self) -> u8 {
        1 << self as u8
    }

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Product),
            1 => Some(Self::Perf),
            2 => Some(Self::Audit),
            _ => None,
        }
    }
}

/// How a fact reaches its sink.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Delivery {
    /// Through the bounded memory ring. When the ring is full, the fact drops and a gap notice
    /// records its sequence number.
    BestEffort = 0,
    /// Synchronously into the [`crate::DurableSink`].
    Durable = 1,
}

impl Delivery {
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::BestEffort),
            1 => Some(Self::Durable),
            _ => None,
        }
    }
}

/// The type of one fact field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FieldType {
    U64 = 0,
    I64 = 1,
    F64 = 2,
    Bool = 3,
    Str = 4,
    Bytes = 5,
}

impl FieldType {
    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::U64),
            1 => Some(Self::I64),
            2 => Some(Self::F64),
            3 => Some(Self::Bool),
            4 => Some(Self::Str),
            5 => Some(Self::Bytes),
            _ => None,
        }
    }
}

/// A borrowed field value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldValue<'a> {
    U64(u64),
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(&'a str),
    Bytes(&'a [u8]),
}

impl FieldValue<'_> {
    pub const fn field_type(&self) -> FieldType {
        match self {
            Self::U64(_) => FieldType::U64,
            Self::I64(_) => FieldType::I64,
            Self::F64(_) => FieldType::F64,
            Self::Bool(_) => FieldType::Bool,
            Self::Str(_) => FieldType::Str,
            Self::Bytes(_) => FieldType::Bytes,
        }
    }

    pub fn to_owned_value(&self) -> OwnedValue {
        match *self {
            Self::U64(v) => OwnedValue::U64(v),
            Self::I64(v) => OwnedValue::I64(v),
            Self::F64(v) => OwnedValue::F64(v),
            Self::Bool(v) => OwnedValue::Bool(v),
            Self::Str(v) => OwnedValue::Str(v.into()),
            Self::Bytes(v) => OwnedValue::Bytes(v.into()),
        }
    }
}

/// An owned field value, for decoded facts and for values that a redactor computes.
#[derive(Clone, Debug, PartialEq)]
pub enum OwnedValue {
    U64(u64),
    I64(i64),
    F64(f64),
    Bool(bool),
    Str(Box<str>),
    Bytes(Box<[u8]>),
}

impl OwnedValue {
    pub fn as_value(&self) -> FieldValue<'_> {
        match self {
            Self::U64(v) => FieldValue::U64(*v),
            Self::I64(v) => FieldValue::I64(*v),
            Self::F64(v) => FieldValue::F64(*v),
            Self::Bool(v) => FieldValue::Bool(*v),
            Self::Str(v) => FieldValue::Str(v),
            Self::Bytes(v) => FieldValue::Bytes(v),
        }
    }
}

/// One declared field of a schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldSpec {
    pub tag: u16,
    pub name: &'static str,
    pub ty: FieldType,
}

/// The static description of one fact type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaDescriptor {
    /// FNV-1a 32-bit hash of `name`.
    pub id: u32,
    pub name: &'static str,
    pub class: FactClass,
    pub delivery: Delivery,
    pub fields: &'static [FieldSpec],
}

/// The largest number of fields in one schema.
pub const MAX_FIELDS: usize = 64;

impl SchemaDescriptor {
    pub fn field(&self, tag: u16) -> Option<&FieldSpec> {
        self.fields.iter().find(|field| field.tag == tag)
    }

    /// `true` when the tags are non-zero and unique, the field count is at most [`MAX_FIELDS`],
    /// and an audit fact has durable delivery.
    pub const fn is_valid(&self) -> bool {
        if self.fields.len() > MAX_FIELDS {
            return false;
        }
        if matches!(self.class, FactClass::Audit) && !matches!(self.delivery, Delivery::Durable) {
            return false;
        }
        let mut i = 0;
        while i < self.fields.len() {
            if self.fields[i].tag == 0 {
                return false;
            }
            let mut j = i + 1;
            while j < self.fields.len() {
                if self.fields[i].tag == self.fields[j].tag {
                    return false;
                }
                j += 1;
            }
            i += 1;
        }
        true
    }
}

/// FNV-1a 32-bit hash. Schema IDs use it.
pub const fn fnv1a32(text: &str) -> u32 {
    let bytes = text.as_bytes();
    let mut hash = 0x811C_9DC5u32;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u32;
        hash = hash.wrapping_mul(0x0100_0193);
        i += 1;
    }
    hash
}

/// A strongly typed fact. `define_fact!` implements it.
pub trait FactSchema {
    const CLASS: FactClass;
    const DELIVERY: Delivery;

    fn schema() -> &'static SchemaDescriptor;

    /// The value of field `index` in the order of `schema().fields`. It does not allocate.
    fn field(&self, index: usize) -> FieldValue<'_>;

    /// `true` once the schema is in the process registry. `define_fact!` keeps one flag per type.
    #[doc(hidden)]
    fn registered() -> &'static std::sync::atomic::AtomicBool;
}

/// A field after the output stage: the borrowed source value or a value that a redactor made.
#[derive(Clone, Debug, PartialEq)]
pub enum FieldData<'a> {
    Borrowed(FieldValue<'a>),
    Owned(OwnedValue),
}

impl FieldData<'_> {
    pub fn as_value(&self) -> FieldValue<'_> {
        match self {
            Self::Borrowed(value) => *value,
            Self::Owned(value) => value.as_value(),
        }
    }
}

/// Declares a fact type with `macro_rules!` only.
///
/// ```ignore
/// telemetry::define_fact! {
///     /// A document opened.
///     pub struct DocOpened<'a> = "doc.open" (Product, BestEffort) {
///         1 => doc: str,
///         2 => blocks: u64,
///     }
/// }
/// ```
///
/// Field types are `u64`, `i64`, `f64`, `bool`, `str`, and `bytes`. Without a lifetime parameter,
/// `str` and `bytes` fields are `&'static`.
#[macro_export]
macro_rules! define_fact {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident $(<$lt:lifetime>)? = $fact_name:literal ($class:ident, $delivery:ident) {
            $($tag:literal => $field:ident : $ty:ident),* $(,)?
        }
    ) => {
        $crate::define_fact! {
            @impl $(#[$meta])* $vis $name [$(<$lt>)?] [$($lt)?] $fact_name $class $delivery
            { $($tag => $field : $ty),* }
        }
    };
    (
        @impl $(#[$meta:meta])* $vis:vis $name:ident [$($generics:tt)*] $lt:tt $fact_name:literal
        $class:ident $delivery:ident { $($tag:literal => $field:ident : $ty:ident),* }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq)]
        $vis struct $name $($generics)* {
            $(pub $field: $crate::define_fact!(@rust_ty $ty $lt),)*
        }

        impl $($generics)* $crate::FactSchema for $name $($generics)* {
            const CLASS: $crate::FactClass = $crate::FactClass::$class;
            const DELIVERY: $crate::Delivery = $crate::Delivery::$delivery;

            fn schema() -> &'static $crate::SchemaDescriptor {
                const DESCRIPTOR: $crate::SchemaDescriptor = $crate::SchemaDescriptor {
                    id: $crate::fnv1a32($fact_name),
                    name: $fact_name,
                    class: $crate::FactClass::$class,
                    delivery: $crate::Delivery::$delivery,
                    fields: &[$($crate::FieldSpec {
                        tag: $tag,
                        name: stringify!($field),
                        ty: $crate::define_fact!(@field_ty $ty),
                    }),*],
                };
                const _: () = assert!(DESCRIPTOR.is_valid(), "invalid fact schema");
                static SCHEMA: $crate::SchemaDescriptor = DESCRIPTOR;
                &SCHEMA
            }

            #[allow(unused_variables, unused_mut, unused_assignments)]
            fn field(&self, index: usize) -> $crate::FieldValue<'_> {
                let mut position = 0usize;
                $(
                    if index == position {
                        return $crate::define_fact!(@value $ty, self.$field);
                    }
                    position += 1;
                )*
                $crate::FieldValue::U64(0)
            }

            fn registered() -> &'static ::std::sync::atomic::AtomicBool {
                static REGISTERED: ::std::sync::atomic::AtomicBool =
                    ::std::sync::atomic::AtomicBool::new(false);
                &REGISTERED
            }
        }
    };
    (@rust_ty u64 $lt:tt) => { u64 };
    (@rust_ty i64 $lt:tt) => { i64 };
    (@rust_ty f64 $lt:tt) => { f64 };
    (@rust_ty bool $lt:tt) => { bool };
    (@rust_ty str [$lt:lifetime]) => { &$lt str };
    (@rust_ty str []) => { &'static str };
    (@rust_ty bytes [$lt:lifetime]) => { &$lt [u8] };
    (@rust_ty bytes []) => { &'static [u8] };
    (@field_ty u64) => { $crate::FieldType::U64 };
    (@field_ty i64) => { $crate::FieldType::I64 };
    (@field_ty f64) => { $crate::FieldType::F64 };
    (@field_ty bool) => { $crate::FieldType::Bool };
    (@field_ty str) => { $crate::FieldType::Str };
    (@field_ty bytes) => { $crate::FieldType::Bytes };
    (@value u64, $e:expr) => { $crate::FieldValue::U64($e) };
    (@value i64, $e:expr) => { $crate::FieldValue::I64($e) };
    (@value f64, $e:expr) => { $crate::FieldValue::F64($e) };
    (@value bool, $e:expr) => { $crate::FieldValue::Bool($e) };
    (@value str, $e:expr) => { $crate::FieldValue::Str($e) };
    (@value bytes, $e:expr) => { $crate::FieldValue::Bytes($e) };
}

#[cfg(test)]
mod tests {
    use super::*;

    crate::define_fact! {
        /// A test fact with every field type.
        pub struct AllTypes<'a> = "test.all_types" (Product, BestEffort) {
            1 => count: u64,
            2 => delta: i64,
            3 => ratio: f64,
            4 => ok: bool,
            5 => label: str,
            9 => blob: bytes,
        }
    }

    crate::define_fact! {
        pub struct Empty = "test.empty" (Audit, Durable) {}
    }

    #[test]
    fn define_fact_generates_schema_and_zero_allocation_accessors() {
        let fact = AllTypes {
            count: 7,
            delta: -3,
            ratio: 0.5,
            ok: true,
            label: "hi",
            blob: &[1, 2],
        };
        let schema = AllTypes::schema();
        assert_eq!(schema.id, fnv1a32("test.all_types"));
        assert_eq!(
            (schema.class, schema.delivery),
            (FactClass::Product, Delivery::BestEffort)
        );
        let tags: Vec<_> = schema
            .fields
            .iter()
            .map(|f| (f.tag, f.name, f.ty))
            .collect();
        assert_eq!(
            tags,
            [
                (1, "count", FieldType::U64),
                (2, "delta", FieldType::I64),
                (3, "ratio", FieldType::F64),
                (4, "ok", FieldType::Bool),
                (5, "label", FieldType::Str),
                (9, "blob", FieldType::Bytes),
            ]
        );
        let values: Vec<_> = (0..6).map(|i| fact.field(i)).collect();
        assert_eq!(
            values,
            [
                FieldValue::U64(7),
                FieldValue::I64(-3),
                FieldValue::F64(0.5),
                FieldValue::Bool(true),
                FieldValue::Str("hi"),
                FieldValue::Bytes(&[1, 2]),
            ]
        );
        for value in values {
            assert_eq!(value.to_owned_value().as_value(), value);
        }
        assert_eq!(Empty::schema().fields.len(), 0);
        assert_eq!(Empty::CLASS, FactClass::Audit);
    }

    #[test]
    fn schema_validation_rejects_bad_tags_and_non_durable_audit() {
        const DUP: &[FieldSpec] = &[
            FieldSpec {
                tag: 1,
                name: "a",
                ty: FieldType::U64,
            },
            FieldSpec {
                tag: 1,
                name: "b",
                ty: FieldType::U64,
            },
        ];
        const ZERO: &[FieldSpec] = &[FieldSpec {
            tag: 0,
            name: "a",
            ty: FieldType::U64,
        }];
        let base = SchemaDescriptor {
            id: 1,
            name: "x",
            class: FactClass::Product,
            delivery: Delivery::BestEffort,
            fields: &[],
        };
        for (schema, valid) in [
            (base, true),
            (
                SchemaDescriptor {
                    fields: DUP,
                    ..base
                },
                false,
            ),
            (
                SchemaDescriptor {
                    fields: ZERO,
                    ..base
                },
                false,
            ),
            (
                SchemaDescriptor {
                    class: FactClass::Audit,
                    ..base
                },
                false,
            ),
            (
                SchemaDescriptor {
                    class: FactClass::Audit,
                    delivery: Delivery::Durable,
                    ..base
                },
                true,
            ),
        ] {
            assert_eq!(schema.is_valid(), valid, "{schema:?}");
        }
        assert_eq!(fnv1a32(""), 0x811C_9DC5);
        assert_eq!(fnv1a32("a"), 0xE40C_292C);
    }
}
