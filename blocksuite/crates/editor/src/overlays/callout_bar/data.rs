//! Common Callout emoji and their English search terms.

/// Original Callout shortcuts, in their established display order.
pub const CALLOUT_ICON_PRESETS: [&str; 12] = [
    "💡", "ℹ️", "⚠️", "🔥", "✅", "❌", "📌", "📝", "🚀", "⭐", "🎯", "🔒",
];

pub(super) const DEFAULT_ICON: &str = CALLOUT_ICON_PRESETS[0];

const EMOJI: &[(&str, &str)] = &[
    // Callout shortcuts.
    (CALLOUT_ICON_PRESETS[0], "light bulb idea tip hint"),
    (CALLOUT_ICON_PRESETS[1], "information info help"),
    (CALLOUT_ICON_PRESETS[2], "warning caution alert danger"),
    (CALLOUT_ICON_PRESETS[3], "fire flame hot urgent"),
    (CALLOUT_ICON_PRESETS[4], "check mark done complete success"),
    (CALLOUT_ICON_PRESETS[5], "cross error no wrong cancel"),
    (CALLOUT_ICON_PRESETS[6], "pushpin pin important"),
    (CALLOUT_ICON_PRESETS[7], "memo note writing pencil document"),
    (CALLOUT_ICON_PRESETS[8], "rocket launch ship deploy"),
    (CALLOUT_ICON_PRESETS[9], "star favorite featured"),
    (CALLOUT_ICON_PRESETS[10], "target goal bullseye dart"),
    (CALLOUT_ICON_PRESETS[11], "lock locked secure private"),
    // Status and alerts.
    ("🚧", "construction work progress barrier"),
    ("🛑", "stop sign blocked"),
    ("🚨", "siren alarm emergency"),
    ("❗", "exclamation mark important"),
    ("❓", "question mark help unknown"),
    ("⛔", "no entry prohibited blocked"),
    ("🔔", "bell reminder notification"),
    ("⏰", "alarm clock deadline reminder"),
    ("⏳", "hourglass waiting time pending"),
    ("⚡", "lightning bolt energy fast"),
    ("🔓", "unlocked open lock public"),
    ("🏁", "checkered flag finish race"),
    // Documents and work.
    ("📚", "books library research reading"),
    ("📖", "open book read documentation"),
    ("📄", "page file document"),
    ("📋", "clipboard task list checklist"),
    ("📁", "folder project directory"),
    ("📎", "paperclip attachment"),
    ("🗂️", "card index dividers organize tabs"),
    ("📅", "calendar date schedule"),
    ("📊", "bar chart stats report"),
    ("📈", "chart trend growth graph"),
    ("💼", "briefcase business work"),
    ("💻", "laptop computer code"),
    ("🐛", "bug insect defect issue"),
    ("🔧", "wrench tool fix repair"),
    ("⚙️", "gear settings configure"),
    ("🔑", "key access password"),
    ("🧪", "test tube experiment lab"),
    ("🔬", "microscope science research"),
    ("🧩", "puzzle piece integration"),
    ("🎨", "artist palette design art"),
    ("🔍", "magnifying glass search find zoom"),
    ("📣", "megaphone announce news"),
    ("💬", "speech balloon comment chat message"),
    ("✉️", "envelope mail message"),
    ("🔗", "link chain reference"),
    ("📷", "camera photo image"),
    // Symbols and expressions.
    ("❤️", "red heart love favorite"),
    ("👍", "thumbs up approve like"),
    ("👎", "thumbs down dislike"),
    ("🎉", "party popper celebration tada"),
    ("✨", "sparkles new magic shiny"),
    ("💯", "hundred points perfect"),
    ("🏆", "trophy award win"),
    ("🎁", "gift present"),
    ("👀", "eyes look review watch"),
    ("👏", "clap applause well done"),
    ("🙌", "raised hands celebrate hurray"),
    ("🤝", "handshake agreement partnership"),
    ("💪", "muscle strong power"),
    ("😀", "grinning face happy smile"),
    ("🙂", "slightly smiling face smile"),
    ("🤔", "thinking face think consider"),
    ("😕", "confused face unsure"),
    ("😎", "sunglasses face cool"),
    ("🌱", "seedling plant growth"),
    ("🌍", "earth globe world"),
    ("☀️", "sun sunny weather"),
    ("🌙", "crescent moon night"),
    ("🎵", "music note audio"),
    ("☕", "coffee hot drink break"),
];

pub(super) fn matching_emoji(query: &str) -> impl Iterator<Item = (usize, &'static str)> {
    EMOJI
        .iter()
        .enumerate()
        .filter_map(move |(index, &(emoji, terms))| {
            query
                .split_whitespace()
                .all(|word| {
                    terms
                        .as_bytes()
                        .windows(word.len())
                        .any(|part| part.eq_ignore_ascii_case(word.as_bytes()))
                })
                .then_some((index, emoji))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_emoji_by_case_insensitive_keyword_substrings() {
        for (query, first) in [
            ("FIRE", "🔥"),
            ("bulb", "💡"),
            ("warn", "⚠️"),
            ("check", "✅"),
            ("staR", "⭐"),
            ("  launch   ROCKET  ", "🚀"),
            ("book", "📚"),
            ("bug", "🐛"),
            ("", DEFAULT_ICON),
        ] {
            assert_eq!(
                matching_emoji(query).next().map(|(_, emoji)| emoji),
                Some(first)
            );
        }
        assert!(matching_emoji("invalid").next().is_none());
        assert_eq!(matching_emoji("").count(), 74);
    }
}
