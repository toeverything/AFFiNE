use serde::{Deserialize, Serialize};
use y_octo::{Any, SessionValue};

mod encode;

use super::{
    DEFAULT_NOTE_HEIGHT, DEFAULT_NOTE_WIDTH, DatabaseSpec, NATIVE_UNIQ_IDENTIFIER, text_value,
};

/// Supported block flavours authored natively with full default properties.
#[derive(Debug, Clone, PartialEq)]
pub enum BlockSpec {
    Page {
        title: String,
    },
    Surface,
    Note {
        xywh: Option<String>,
    },
    Paragraph {
        paragraph_type: ParagraphType,
        text: String,
    },
    List {
        list_type: ListType,
        text: String,
        checked: bool,
        order: Option<i32>,
    },
    Divider,
    Code {
        text: String,
        language: Option<String>,
        caption: String,
    },
    Image {
        source_id: String,
        caption: String,
        width: f64,
        height: f64,
        xywh: Option<String>,
    },
    /// An image with a known size in bytes.
    SizedImage {
        source_id: String,
        caption: String,
        width: f64,
        height: f64,
        xywh: Option<String>,
        size: i64,
    },
    Bookmark {
        url: String,
        title: Option<String>,
        description: Option<String>,
    },
    Frame {
        title: String,
        xywh: Option<String>,
        presentation_index: Option<String>,
    },
    EdgelessText {
        xywh: Option<String>,
    },
    Latex {
        latex: String,
    },
    Callout {
        icon: String,
        background_color: Option<String>,
    },
    Table {
        rows: Vec<Vec<String>>,
    },
    Attachment {
        name: String,
        size: i64,
        mime_type: String,
        source_id: String,
        caption: String,
        embed: bool,
    },
    EmbedLinkedDoc {
        page_id: String,
        style: String,
        caption: String,
    },
    EmbedSyncedDoc {
        page_id: String,
        caption: String,
    },
    SurfaceRef {
        reference: String,
        ref_flavour: String,
        caption: String,
    },
    ExternalEmbed {
        kind: crate::read::ExternalEmbedKind,
        url: String,
        title: Option<String>,
        description: Option<String>,
        html: Option<String>,
        caption: String,
    },
    Database(DatabaseSpec),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParagraphType {
    Text,
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
    Quote,
}

impl ParagraphType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::H1 => "h1",
            Self::H2 => "h2",
            Self::H3 => "h3",
            Self::H4 => "h4",
            Self::H5 => "h5",
            Self::H6 => "h6",
            Self::Quote => "quote",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListType {
    Bulleted,
    Numbered,
    Todo,
    Toggle,
}

impl ListType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bulleted => "bulleted",
            Self::Numbered => "numbered",
            Self::Todo => "todo",
            Self::Toggle => "toggle",
        }
    }
}

/// Read-only descriptor for unknown/complex blocks preserved losslessly during edits & sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnknownBlock {
    pub id: String,
    pub flavour: String,
    pub version: Option<i64>,
    pub children: Vec<String>,
    pub prop_keys: Vec<String>,
}

fn color_map(dark: &str, light: &str) -> SessionValue {
    SessionValue::Map(vec![
        (
            "dark".to_string(),
            SessionValue::Any(Any::String(dark.to_string())),
        ),
        (
            "light".to_string(),
            SessionValue::Any(Any::String(light.to_string())),
        ),
    ])
}

pub fn is_leaf_flavour(flavour: &str) -> bool {
    matches!(
        flavour,
        "affine:code"
            | "affine:divider"
            | "affine:image"
            | "affine:bookmark"
            | "affine:latex"
            | "affine:table"
            | "affine:attachment"
            | "affine:embed-linked-doc"
            | "affine:embed-synced-doc"
            | "affine:surface-ref"
            | "affine:embed-youtube"
            | "affine:embed-figma"
            | "affine:embed-github"
            | "affine:embed-loom"
            | "affine:embed-iframe"
            | "affine:embed-html"
            | "affine:embed-web"
    )
}

/// Report whether `child_flavour` fits directly under `parent_flavour` in a pasted block tree.
///
/// `TranscriptionBlockSchema` (`transcription-block/model.ts:25-26`) allows `affine:transcription`
/// only under `affine:attachment` and allows only `affine:callout` under `affine:transcription`.
pub fn is_valid_pasted_child_flavour(parent_flavour: Option<&str>, child_flavour: &str) -> bool {
    match parent_flavour {
        Some("affine:attachment") => child_flavour == "affine:transcription",
        Some("affine:transcription") => child_flavour == "affine:callout",
        _ => child_flavour != "affine:transcription",
    }
}

/// Construct the canonical BlockSuite `0.27.5` `prop:icon` CRDT value (`IconData` Map
/// `{"type": "emoji", "unicode": ...}`), or `Any::Null` when the icon is removed.
pub fn callout_icon_value(unicode: &str) -> SessionValue {
    let trimmed = unicode.trim();
    if trimmed.is_empty() {
        SessionValue::Any(Any::Null)
    } else {
        SessionValue::Map(vec![
            (
                "type".to_string(),
                SessionValue::Any(Any::String("emoji".to_string())),
            ),
            (
                "unicode".to_string(),
                SessionValue::Any(Any::String(trimmed.to_string())),
            ),
        ])
    }
}

impl BlockSpec {
    pub fn flavour(&self) -> &'static str {
        match self {
            Self::Page { .. } => "affine:page",
            Self::Surface => "affine:surface",
            Self::Note { .. } => "affine:note",
            Self::Paragraph { .. } => "affine:paragraph",
            Self::List { .. } => "affine:list",
            Self::Divider => "affine:divider",
            Self::Code { .. } => "affine:code",
            Self::Image { .. } | Self::SizedImage { .. } => "affine:image",
            Self::Bookmark { .. } => "affine:bookmark",
            Self::Frame { .. } => "affine:frame",
            Self::EdgelessText { .. } => "affine:edgeless-text",
            Self::Latex { .. } => "affine:latex",
            Self::Callout { .. } => "affine:callout",
            Self::Table { .. } => "affine:table",
            Self::Attachment { .. } => "affine:attachment",
            Self::EmbedLinkedDoc { .. } => "affine:embed-linked-doc",
            Self::EmbedSyncedDoc { .. } => "affine:embed-synced-doc",
            Self::SurfaceRef { .. } => "affine:surface-ref",
            Self::ExternalEmbed { kind, .. } => kind.flavour(),
            Self::Database(_) => "affine:database",
        }
    }

    pub fn version(&self) -> i32 {
        match self {
            Self::Page { .. } => 2,
            Self::Database(_) => 3,
            Self::Surface => 5,
            _ => 1,
        }
    }
}
