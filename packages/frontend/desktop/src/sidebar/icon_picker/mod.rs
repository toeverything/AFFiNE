use std::rc::Rc;

use affine_i18n::Key;
use blocksuite_editor::overlays::{RecentIconKind, RecentIcons};
use ui_i18n::Locale;

use super::ShellRenderCx;
use ui::{
    App, Context, Entity, FocusHandle, InteractiveElement, ParentElement, Pixels, Point, Window,
    div, px,
};
use ui_tokens::ThemeMode;

use crate::{
    DesktopPalette,
    doc_store::ExplorerIconData,
    motion::anchored_overlay::AnchoredOverlay,
    widgets::{
        single_line_ime,
        single_line_input::{LineStyle, SingleLineCore, SingleLineHost, SingleLineInput},
    },
    workbench::DesktopShellView,
};

mod catalog;
mod sidebar;
mod view;

pub(crate) use sidebar::SidebarIconPicker;
pub(super) use sidebar::rename_icon_button;

use super::Popup;
use catalog::{COLORS, Tab, skin_index};

#[cfg(test)]
use super::template_menu;

type Pick = Rc<dyn Fn(Option<ExplorerIconData>, &mut Window, &mut App)>;
type Dismiss = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct IconPicker {
    field: SingleLineInput,
    focus: FocusHandle,
    tab: Tab,
    palette_open: bool,
    color: String,
    skin: usize,
    selected: Option<usize>,
    query: String,
    scroll: f32,
    pick: Pick,
    dismiss: Dismiss,
    language: String,
    theme: ThemeMode,
    palette: DesktopPalette,
    current: Option<ExplorerIconData>,
    prefix: &'static str,
}

#[cfg(not(target_arch = "wasm32"))]
impl DesktopShellView {
    /// Bind a host profile's icon history before opening any picker.
    pub fn bind_recent_icon_file(app: &mut App, path: std::path::PathBuf) {
        RecentIcons::bind_file(app, path);
    }
}

impl IconPicker {
    pub(crate) fn new(
        focus: FocusHandle,
        shell: &DesktopShellView,
        current: Option<ExplorerIconData>,
        palette: DesktopPalette,
        prefix: &'static str,
        (pick, dismiss): (Pick, Dismiss),
    ) -> Self {
        let language = shell.state.display_language.clone();
        let (tab, color, skin) = current_settings(current.as_ref());
        Self {
            field: Self::field(placeholder(tab, &language)),
            focus,
            tab,
            palette_open: false,
            color,
            skin,
            selected: None,
            query: String::new(),
            scroll: 0.0,
            pick,
            dismiss,
            language,
            theme: shell.state.theme,
            palette,
            current,
            prefix,
        }
    }

    fn field(placeholder: &'static str) -> SingleLineInput {
        let mut field = SingleLineInput::new(String::new(), placeholder);
        field.size = px(14.0);
        field.consume_commands = true;
        field
    }

    fn switch(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            self.field = Self::field(placeholder(tab, &self.language));
            self.selected = None;
            self.query.clear();
            self.scroll = 0.0;
            self.palette_open = false;
        }
    }

    pub(crate) fn sync(
        picker: &Entity<Self>,
        theme: ThemeMode,
        language: &str,
        palette: DesktopPalette,
        current: Option<ExplorerIconData>,
        app: &mut App,
    ) {
        let previous = picker.read(app);
        if previous.theme == theme && previous.language == language && previous.current == current {
            return;
        }
        picker.update(app, |picker, cx| {
            picker.theme = theme;
            picker.palette = palette;
            picker.language = language.to_owned();
            picker.field.placeholder = placeholder(picker.tab, language);
            if picker.current != current {
                let (_, color, skin) = current_settings(current.as_ref());
                picker.current = current;
                picker.color = color;
                picker.skin = skin;
            }
            cx.notify();
        });
    }

    pub(crate) fn remember(value: Option<&ExplorerIconData>, app: &mut App) {
        match value {
            Some(ExplorerIconData::Emoji(glyph)) => {
                RecentIcons::remember(app, RecentIconKind::Emoji, glyph)
            }
            Some(ExplorerIconData::AffineIcon { name, .. }) => {
                RecentIcons::remember(app, RecentIconKind::Icon, name)
            }
            _ => {}
        }
    }

    fn close_palette(&mut self) -> bool {
        std::mem::take(&mut self.palette_open)
    }
}

fn placeholder(tab: Tab, language: &str) -> &'static str {
    match tab {
        Tab::Emoji => Key::DocPageHeaderSearchEmoji.t(Locale::parse(language)),
        Tab::Icons => Key::ShellMenuFilter.t(Locale::parse(language)),
    }
}

fn current_settings(current: Option<&ExplorerIconData>) -> (Tab, String, usize) {
    let blue = COLORS[5];
    match current {
        Some(ExplorerIconData::AffineIcon { color, .. }) => (
            Tab::Icons,
            if color.is_empty() {
                blue.to_owned()
            } else {
                color.clone()
            },
            0,
        ),
        Some(ExplorerIconData::Emoji(glyph)) => (Tab::Emoji, blue.to_owned(), skin_index(glyph)),
        _ => (Tab::Emoji, blue.to_owned(), 0),
    }
}

impl SingleLineHost for IconPicker {
    fn input(&self) -> &SingleLineCore {
        &self.field.core
    }

    fn input_mut(&mut self) -> &mut SingleLineCore {
        &mut self.field.core
    }

    fn line_style(&self) -> LineStyle {
        LineStyle {
            text: self.palette.text_primary,
            muted: self.palette.text_muted,
            ..self.field.style()
        }
    }

    fn ime_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut SingleLineCore),
    ) {
        edit(&mut self.field.core);
        self.field.changed(&self.focus, window, cx);
        cx.notify();
    }
}
single_line_ime!(IconPicker);

pub(crate) fn anchored_picker(
    prefix: &'static str,
    position: Point<Pixels>,
    picker: Entity<IconPicker>,
    app: &App,
) -> AnchoredOverlay {
    let dismiss = picker.read(app).dismiss.clone();
    AnchoredOverlay::at_point(position, div().id(prefix).child(picker).occlude())
        .on_dismiss(move |window, app| dismiss(window, app))
}

#[cfg(test)]
mod tests;
