use ui::{App, Global};
use ui_tokens::icons;

use super::{CalloutAction, PickerItem};

#[derive(Clone, Copy)]
pub enum RecentIconKind {
    Icon,
    Emoji,
}

const LIMIT: usize = 10;

#[derive(Default)]
pub struct RecentIcons {
    icons: Vec<String>,
    emoji: Vec<String>,
    loaded: bool,
    #[cfg(not(target_arch = "wasm32"))]
    file: Option<std::path::PathBuf>,
}

impl Global for RecentIcons {}

impl RecentIcons {
    /// An application shares one history across editor views and desktop pickers.
    /// The host supplies its profile path before the first picker uses it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn bind_file(app: &mut App, file: std::path::PathBuf) {
        let history = app.default_global::<Self>();
        if history.file.is_none() {
            history.file = Some(file);
        }
    }

    pub fn entries(app: &mut App, kind: RecentIconKind) -> &[String] {
        Self::ensure_loaded(app);
        let history = app.global::<Self>();
        match kind {
            RecentIconKind::Icon => &history.icons,
            RecentIconKind::Emoji => &history.emoji,
        }
    }

    pub fn remember(app: &mut App, kind: RecentIconKind, value: &str) {
        if value.is_empty() || value.contains([',', '\n', '\r']) {
            return;
        }
        Self::ensure_loaded(app);
        let history = app.global_mut::<Self>();
        let entries = match kind {
            RecentIconKind::Icon => &mut history.icons,
            RecentIconKind::Emoji => &mut history.emoji,
        };
        entries.retain(|entry| entry != value);
        entries.insert(0, value.to_owned());
        entries.truncate(LIMIT);
        #[cfg(target_arch = "wasm32")]
        let _ = browser::set_item(storage_key(kind), &entries.join(","));
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(file) = &history.file {
            let _ = save_file(file, &history.icons, &history.emoji);
        }
    }

    fn ensure_loaded(app: &mut App) {
        if app.has_global::<Self>() && app.global::<Self>().loaded {
            return;
        }
        let history = app.default_global::<Self>();
        #[cfg(target_arch = "wasm32")]
        {
            let restore = |kind| {
                browser::get_item(storage_key(kind))
                    .ok()
                    .flatten()
                    .map_or_else(Vec::new, |value| decode(&value))
            };
            history.icons = restore(RecentIconKind::Icon);
            history.emoji = restore(RecentIconKind::Emoji);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(contents) = history
            .file
            .as_ref()
            .and_then(|file| std::fs::read_to_string(file).ok())
        {
            let mut lines = contents.lines();
            history.icons = decode(lines.next().unwrap_or_default());
            history.emoji = decode(lines.next().unwrap_or_default());
        }
        history.loaded = true;
    }
}

fn decode(value: &str) -> Vec<String> {
    let mut entries = Vec::new();
    for item in value.split(',').filter(|item| !item.is_empty()) {
        if !entries.iter().any(|entry| entry == item) {
            entries.push(item.to_owned());
        }
        if entries.len() == LIMIT {
            break;
        }
    }
    entries
}

#[cfg(not(target_arch = "wasm32"))]
fn save_file(file: &std::path::Path, icons: &[String], emoji: &[String]) -> std::io::Result<()> {
    use std::{
        fs::{self, OpenOptions},
        io::Write,
        sync::atomic::{AtomicU64, Ordering},
    };

    static NEXT_WRITE: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = file.parent().filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let id = NEXT_WRITE.fetch_add(1, Ordering::Relaxed);
    let temporary = file.with_extension(format!("tmp.{}.{id}", std::process::id()));
    let mut stream = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = writeln!(stream, "{}", icons.join(","))
        .and_then(|()| writeln!(stream, "{}", emoji.join(",")));
    drop(stream);
    let result = written.and_then(|()| fs::rename(&temporary, file));
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(target_arch = "wasm32")]
fn storage_key(kind: RecentIconKind) -> &'static str {
    match kind {
        RecentIconKind::Icon => "recentIcons",
        RecentIconKind::Emoji => "recentEmojis",
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(js_namespace = ["globalThis", "localStorage"], js_name = getItem, catch)]
        pub(super) fn get_item(key: &str) -> Result<Option<String>, JsValue>;

        #[wasm_bindgen(js_namespace = ["globalThis", "localStorage"], js_name = setItem, catch)]
        pub(super) fn set_item(key: &str, value: &str) -> Result<(), JsValue>;
    }
}

pub(super) fn remember(action: &CalloutAction, app: &mut App) {
    let (kind, value) = match action {
        CalloutAction::SetIcon(emoji) => (RecentIconKind::Emoji, emoji.as_str()),
        CalloutAction::SetGlyph { name, .. } => (
            RecentIconKind::Icon,
            name.strip_suffix("Icon").unwrap_or(name),
        ),
        _ => return,
    };
    RecentIcons::remember(app, kind, value);
}

pub(super) fn entries(show_icons: bool, app: &mut App) -> Vec<PickerItem> {
    let kind = if show_icons {
        RecentIconKind::Icon
    } else {
        RecentIconKind::Emoji
    };
    let history = RecentIcons::entries(app, kind);
    if show_icons {
        history
            .iter()
            .filter_map(|value| icons::icon_by_name(&format!("{value}Icon")).map(PickerItem::Glyph))
            .collect()
    } else {
        history
            .iter()
            .map(|value| PickerItem::Emoji(value.clone().into()))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::decode;

    #[test]
    fn stored_recents_restore_unique_items_in_use_order() {
        for (csv, expected) in [
            (
                "BackwardPanel,,FolderPanel,BackwardPanel",
                "BackwardPanel,FolderPanel",
            ),
            ("👋🏻,🚀,👍,🚀", "👋🏻,🚀,👍"),
            ("0,1,2,3,4,5,6,7,8,9,10", "0,1,2,3,4,5,6,7,8,9"),
        ] {
            assert_eq!(decode(csv).join(","), expected);
        }
    }
}
