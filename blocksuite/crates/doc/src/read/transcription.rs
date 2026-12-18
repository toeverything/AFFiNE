//! Typed `affine:transcription` properties (`TranscriptionBlockSchema` of AFFiNE `0.27.5`,
//! `core/src/blocksuite/ai/blocks/transcription-block/model.ts`).
//!
//! The block stores only the job reference and the audio facts. The transcript, the summary,
//! and the to-do list are its `affine:callout` children, which the reader keeps as ordinary
//! child blocks.

use serde_json::Value as JsonValue;

use super::{BlockContent, BlockNode};

/// `prop:transcription.sourceAudio` (`TranscriptionSourceAudioInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TranscriptionSourceAudio {
    pub channels: Option<i64>,
    pub duration_ms: Option<i64>,
    pub mime_type: Option<String>,
    pub sample_rate: Option<i64>,
}

/// `prop:transcription.quality` (`TranscriptionQualityInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TranscriptionQuality {
    pub degraded: Option<bool>,
    pub overflow_count: Option<i64>,
}

/// The properties of an `affine:transcription` block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TranscriptionData {
    /// `prop:jobId`: the server transcription job.
    pub job_id: Option<String>,
    /// `prop:createdBy`: the user ID of the account that started the job.
    pub created_by: Option<String>,
    pub source_audio: Option<TranscriptionSourceAudio>,
    pub quality: Option<TranscriptionQuality>,
}

impl TranscriptionData {
    /// Read the typed fields from the normalized `prop:*` JSON of the block.
    pub(super) fn from_props(
        job_id: Option<String>,
        created_by: Option<String>,
        transcription: Option<&JsonValue>,
    ) -> Self {
        let field = |name: &str| {
            transcription
                .and_then(|t| t.get(name))
                .filter(|v| v.is_object())
        };
        Self {
            job_id,
            created_by,
            source_audio: field("sourceAudio").map(|v| TranscriptionSourceAudio {
                channels: integer(v.get("channels")),
                duration_ms: integer(v.get("durationMs")),
                mime_type: v
                    .get("mimeType")
                    .and_then(JsonValue::as_str)
                    .map(str::to_owned),
                sample_rate: integer(v.get("sampleRate")),
            }),
            quality: field("quality").map(|v| TranscriptionQuality {
                degraded: v.get("degraded").and_then(JsonValue::as_bool),
                overflow_count: integer(v.get("overflowCount")),
            }),
        }
    }
}

/// Whether Page mode shows the child blocks of an `affine:attachment`. Only the embed view of
/// an `audio/` file shows them, as its transcription (`audio-view.tsx`). Page layout and page
/// search share this rule, so search finds no block that the page hides.
pub fn shows_attachment_children(embed: bool, mime_type: &str) -> bool {
    embed && mime_type.starts_with("audio/")
}

/// Return the active `affine:transcription` child of an `affine:attachment` in Page mode.
///
/// Matches AFFiNE `0.27.5` `AudioAttachmentBlock.transcriptionBlock$`
/// (`audio-attachment-block.ts:74-85`) and `TranscriptionBlock` (`transcription-block.tsx:27-29`).
/// Only an embedded `audio/` attachment exposes a transcription.
/// When several `affine:transcription` children exist, Page mode selects the last child.
/// An empty trailing transcription never falls back to an earlier one.
pub fn active_transcription_child(attachment: &BlockNode) -> Option<&BlockNode> {
    let idx = active_transcription_index(&attachment.content, &attachment.children)?;
    attachment.children.get(idx)
}

fn active_transcription_index(content: &BlockContent, children: &[BlockNode]) -> Option<usize> {
    let BlockContent::Attachment {
        embed, mime_type, ..
    } = content
    else {
        return None;
    };
    if !shows_attachment_children(*embed, mime_type) {
        return None;
    }
    children
        .iter()
        .rposition(|child| matches!(child.content, BlockContent::Transcription(_)))
}

/// Keep only the active `affine:transcription` child of an `affine:attachment`.
pub(super) fn retain_active_transcription(content: &BlockContent, children: &mut Vec<BlockNode>) {
    match active_transcription_index(content, children) {
        Some(idx) => {
            let active = children.swap_remove(idx);
            children.clear();
            children.push(active);
        }
        None => children.clear(),
    }
}

impl BlockContent {
    /// Whether this is an `affine:attachment` that hides its child blocks in Page mode
    /// ([`shows_attachment_children`]).
    pub fn attachment_hides_children(&self) -> bool {
        matches!(
            self,
            Self::Attachment { embed, mime_type, .. } if !shows_attachment_children(*embed, mime_type)
        )
    }
}

/// The largest integer that a JS number holds exactly (`Number.MAX_SAFE_INTEGER`).
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// A JS number with no fractional part, inside the safe integer range, as an integer.
fn integer(value: Option<&JsonValue>) -> Option<i64> {
    let value = value?;
    let n = match value.as_i64() {
        Some(n) => n,
        None => {
            let v = value.as_f64().filter(|v| v.fract() == 0.0)?;
            if v.abs() > MAX_SAFE_INTEGER as f64 {
                return None;
            }
            v as i64
        }
    };
    (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER)
        .contains(&n)
        .then_some(n)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn integer_reads_only_whole_numbers_in_the_safe_range() {
        let max = MAX_SAFE_INTEGER;
        let cases = [
            (json!(3), Some(3)),
            (json!(3.0), Some(3)),
            (json!(-3.0), Some(-3)),
            (json!(max), Some(max)),
            (json!(-max), Some(-max)),
            (json!(max as f64), Some(max)),
            (json!(max + 1), None),
            (json!(-max - 1), None),
            (json!(i64::MIN), None),
            (json!(u64::MAX), None),
            (json!((max + 1) as f64), None),
            (json!(1.5), None),
            (json!("3"), None),
            (json!(true), None),
            (json!(null), None),
        ];
        for (value, expected) in cases {
            assert_eq!(integer(Some(&value)), expected, "{value}");
        }
        assert_eq!(integer(None), None);
    }

    #[test]
    fn transcription_props_read_typed_fields_and_ignore_malformed_values() {
        let cases = [
            (json!({}), None, None),
            (
                json!({
                    "sourceAudio": {
                        "channels": 2, "durationMs": 61000.0,
                        "mimeType": "audio/opus", "sampleRate": 48000
                    },
                    "quality": { "degraded": true, "overflowCount": 3 }
                }),
                Some(TranscriptionSourceAudio {
                    channels: Some(2),
                    duration_ms: Some(61_000),
                    mime_type: Some("audio/opus".into()),
                    sample_rate: Some(48_000),
                }),
                Some(TranscriptionQuality {
                    degraded: Some(true),
                    overflow_count: Some(3),
                }),
            ),
            (
                json!({ "sourceAudio": "x", "quality": { "overflowCount": 1.5 } }),
                None,
                Some(TranscriptionQuality::default()),
            ),
        ];
        for (transcription, source_audio, quality) in cases {
            let data =
                TranscriptionData::from_props(Some("job-1".into()), None, Some(&transcription));
            assert_eq!(data.job_id.as_deref(), Some("job-1"), "{transcription}");
            assert_eq!(data.source_audio, source_audio, "{transcription}");
            assert_eq!(data.quality, quality, "{transcription}");
        }
    }

    #[test]
    fn active_transcription_child_returns_only_last_transcription_of_embedded_audio() {
        let node =
            |id: &str, flavour: &str, content: BlockContent, children: Vec<BlockNode>| BlockNode {
                id: id.into(),
                flavour: flavour.into(),
                version: Some(1),
                content,
                props: Default::default(),
                children,
            };
        let tr = |id: &str, children: Vec<BlockNode>| {
            node(
                id,
                "affine:transcription",
                BlockContent::Transcription(TranscriptionData::default()),
                children,
            )
        };
        let callout = |id: &str| {
            node(
                id,
                "affine:callout",
                BlockContent::Callout {
                    icon: "💬".into(),
                    text: Default::default(),
                    background_color: None,
                },
                Vec::new(),
            )
        };
        let attachment = |embed: bool, mime_type: &str, children: Vec<BlockNode>| {
            node(
                "audio",
                "affine:attachment",
                BlockContent::Attachment {
                    name: "rec.opus".into(),
                    size: 1,
                    mime_type: mime_type.into(),
                    source_id: "blob".into(),
                    caption: String::new(),
                    embed,
                },
                children,
            )
        };

        let cases = [
            (
                "two non-empty transcriptions pick the last",
                attachment(
                    true,
                    "audio/opus",
                    vec![
                        tr("tr-1", vec![callout("c1")]),
                        tr("tr-2", vec![callout("c2")]),
                    ],
                ),
                Some("tr-2"),
            ),
            (
                "empty trailing transcription does not fall back to earlier one",
                attachment(
                    true,
                    "audio/opus",
                    vec![tr("tr-1", vec![callout("c1")]), tr("tr-2", Vec::new())],
                ),
                Some("tr-2"),
            ),
            (
                "non-transcription sibling after transcription is ignored",
                attachment(
                    true,
                    "audio/mpeg",
                    vec![
                        tr("tr-1", vec![callout("c1")]),
                        node("extra", "affine:divider", BlockContent::Divider, Vec::new()),
                    ],
                ),
                Some("tr-1"),
            ),
            (
                "card view attachment hides transcriptions",
                attachment(false, "audio/opus", vec![tr("tr-1", vec![callout("c1")])]),
                None,
            ),
            (
                "non-audio attachment hides transcriptions",
                attachment(
                    true,
                    "application/pdf",
                    vec![tr("tr-1", vec![callout("c1")])],
                ),
                None,
            ),
        ];

        for (label, att, want) in cases {
            assert_eq!(
                active_transcription_child(&att).map(|n| n.id.as_str()),
                want,
                "{label}"
            );
        }
    }
}
