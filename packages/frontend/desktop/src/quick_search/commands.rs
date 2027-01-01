//! Quick Search commands: the `0.27.5` command registry that the shell can run, its groups, and
//! the conditions of each command.

use std::borrow::Cow;

use affine_i18n::Key;
use playground::EditorFontStyle;
use ui_i18n::Locale;

use crate::{
    ThemePreference, WorkspaceKind,
    doc_store::{DesktopDocStore, PageWidth},
    split_view::{DocViewMode, SplitLayout},
};

/// The command groups of `0.27.5` (`commands/affine-*.tsx` categories), in list order, and the
/// `Journal` group of the native today's journal command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandGroup {
    Navigation,
    Settings,
    Layout,
    Create,
    Help,
    DocCommands,
    EdgelessCommands,
    Journal,
}

impl CommandGroup {
    pub fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Navigation => Key::DesktopQsGroupNavigation,
            Self::Settings => Key::DesktopQsGroupSettings,
            Self::Layout => Key::DesktopQsGroupLayout,
            Self::Create => Key::DesktopQsGroupCreate,
            Self::Help => Key::DesktopQsGroupHelp,
            Self::DocCommands => Key::DesktopQsGroupDocCommands,
            Self::EdgelessCommands => Key::DesktopQsGroupEdgelessCommands,
            Self::Journal => Key::DesktopQsGroupJournal,
        }
        .t(locale)
    }
}

/// An export of the document in the active pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocExport {
    Html,
    Png,
    Markdown,
    Snapshot,
}

/// A command on the document in the active pane (`use-register-blocksuite-editor-commands.tsx`
/// and the mode switch of `block-suite-mode-switch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocCommand {
    /// Show the other mode (`Alt+S`).
    SwitchMode,
    ViewInfo,
    /// Add the document to the favorites (`true`) or remove it.
    Favorite(bool),
    /// Show the other mode and say so in a toast.
    Convert,
    Duplicate,
    Export(DocExport),
    MoveToTrash,
    RestoreFromTrash,
    History,
}

/// Built-in command actions available from `Cmd/Ctrl+K`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickCommandId {
    NewPage,
    NewEdgeless,
    NewWorkspace,
    /// Set the width of the page in the active pane.
    SetPageWidth(PageWidth),
    ColorMode(ThemePreference),
    FontStyle(EditorFontStyle),
    /// Set the default width of new pages.
    DefaultPageWidth(PageWidth),
    DisplayLanguage(Locale),
    FilterDocsByTag,
    OpenTodayJournal,
    ToggleSidebar,
    WhatsNew,
    ContactUs,
    /// A command on the document in the active pane, shown in that pane's mode.
    Doc(DocCommand, DocViewMode),
}

/// The state that the labels of the commands read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LabelContext {
    pub sidebar_open: bool,
    pub today_journal_exists: bool,
}

impl QuickCommandId {
    pub fn group(self) -> CommandGroup {
        match self {
            Self::NewPage | Self::NewEdgeless | Self::NewWorkspace => CommandGroup::Create,
            Self::SetPageWidth(_) | Self::Doc(DocCommand::SwitchMode, _) => {
                CommandGroup::DocCommands
            }
            Self::Doc(_, DocViewMode::Page) => CommandGroup::DocCommands,
            Self::Doc(_, DocViewMode::Edgeless) => CommandGroup::EdgelessCommands,
            Self::ColorMode(_)
            | Self::FontStyle(_)
            | Self::DefaultPageWidth(_)
            | Self::DisplayLanguage(_) => CommandGroup::Settings,
            Self::FilterDocsByTag => CommandGroup::Navigation,
            Self::OpenTodayJournal => CommandGroup::Journal,
            Self::ToggleSidebar => CommandGroup::Layout,
            Self::WhatsNew | Self::ContactUs => CommandGroup::Help,
        }
    }

    pub fn label(self, locale: Locale, context: LabelContext) -> Cow<'static, str> {
        match self {
            Self::ToggleSidebar if !context.sidebar_open => {
                Key::DesktopMenuExpandSidebar.t(locale).into()
            }
            Self::OpenTodayJournal if !context.today_journal_exists => {
                Key::DesktopQsCmdNewTodayJournal.t(locale).into()
            }
            _ => crate::locale_format::quick_command_label(locale, self),
        }
    }

    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::ToggleSidebar => "$mod+/",
            Self::Doc(DocCommand::SwitchMode, _) => "Alt+KeyS",
            _ => "",
        }
    }
}

/// Commands that change the workbench or open a window-level surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCommand {
    AllDocs,
    Collections,
    Tags,
    Workspaces,
    Settings,
    AccountSettings,
    Trash,
}

impl ShellCommand {
    pub(super) const ALL: [Self; 7] = [
        Self::AllDocs,
        Self::Collections,
        Self::Tags,
        Self::Workspaces,
        Self::Settings,
        Self::AccountSettings,
        Self::Trash,
    ];

    pub(super) fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::AllDocs => Key::ShellWorkbenchCmdGotoAll,
            Self::Collections => Key::ShellWorkbenchCmdGotoCollectionList,
            Self::Tags => Key::ShellWorkbenchCmdGotoTagList,
            Self::Workspaces => Key::ShellWorkbenchCmdGotoWorkspace,
            Self::Settings => Key::ShellWorkbenchCmdOpenSettings,
            Self::AccountSettings => Key::DesktopQsCmdAccountSettings,
            Self::Trash => Key::ShellWorkbenchCmdGotoTrash,
        }
        .t(locale)
    }
}

/// The document in the active pane, as the document commands read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DocContext {
    mode: DocViewMode,
    favorite: bool,
    trashed: bool,
    full_width: bool,
    cloud: bool,
}

impl DocContext {
    pub(super) fn of(store: &DesktopDocStore, split: &SplitLayout) -> Option<Self> {
        let active = split.active();
        let id = active.active_route().doc_id()?;
        let entry = store.get_doc(id)?;
        Some(Self {
            mode: active.active_mode(),
            favorite: entry.meta.is_favorite,
            trashed: entry.meta.trashed,
            full_width: store.effective_page_full_width(id),
            cloud: store.active_workspace().kind == WorkspaceKind::Cloud,
        })
    }
}

/// The state that decides which commands the list offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CommandContext {
    pub(super) color_mode: ThemePreference,
    pub(super) font_style: EditorFontStyle,
    pub(super) default_full_width: bool,
    pub(super) locale: Locale,
    pub(super) account_settings: bool,
    pub(super) readonly: bool,
    pub(super) can_favorite: bool,
    pub(super) can_manage_trash: bool,
    pub(super) doc: Option<DocContext>,
}

/// One entry of the command list, in list order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CommandEntry {
    Shell(ShellCommand),
    Quick(QuickCommandId),
}

/// The commands in their list order, grouped as `0.27.5` registers them, before the query
/// filters them. `0.27.5` adds the language commands in the order of its language list, and the
/// shell uses the order of `Locale::ALL`.
pub(super) fn available(ctx: CommandContext) -> Vec<CommandEntry> {
    use CommandEntry::{Quick, Shell};
    use QuickCommandId as Q;

    let mut out: Vec<CommandEntry> = ShellCommand::ALL
        .into_iter()
        .filter(|cmd| *cmd != ShellCommand::AccountSettings || ctx.account_settings)
        .map(Shell)
        .collect();
    out.push(Quick(Q::FilterDocsByTag));
    out.extend(
        [
            ThemePreference::System,
            ThemePreference::Dark,
            ThemePreference::Light,
        ]
        .into_iter()
        .filter(|mode| *mode != ctx.color_mode)
        .map(|mode| Quick(Q::ColorMode(mode))),
    );
    out.extend(
        [
            EditorFontStyle::Sans,
            EditorFontStyle::Serif,
            EditorFontStyle::Mono,
        ]
        .into_iter()
        .filter(|style| *style != ctx.font_style)
        .map(|style| Quick(Q::FontStyle(style))),
    );
    out.push(Quick(Q::DefaultPageWidth(if ctx.default_full_width {
        PageWidth::Standard
    } else {
        PageWidth::Full
    })));
    out.extend(
        Locale::ALL
            .into_iter()
            .filter(|locale| *locale != ctx.locale)
            .map(|locale| Quick(Q::DisplayLanguage(locale))),
    );
    out.push(Quick(Q::ToggleSidebar));
    // A read-only workspace takes no new document. A new workspace writes no current one.
    if !ctx.readonly {
        out.extend([Quick(Q::NewPage), Quick(Q::NewEdgeless)]);
    }
    out.extend([Q::NewWorkspace, Q::WhatsNew, Q::ContactUs].map(Quick));
    if let Some(doc) = ctx.doc {
        out.extend(
            doc_commands(doc, ctx.readonly, ctx.can_favorite, ctx.can_manage_trash).map(Quick),
        );
    }
    out.push(Quick(Q::OpenTodayJournal));
    out
}

fn doc_commands(
    doc: DocContext,
    readonly: bool,
    can_favorite: bool,
    can_manage_trash: bool,
) -> impl Iterator<Item = QuickCommandId> {
    let live = !doc.trashed;
    let writable = live && !readonly;
    let page = doc.mode == DocViewMode::Page;
    let page_width = if doc.full_width {
        PageWidth::Standard
    } else {
        PageWidth::Full
    };
    [
        (live, DocCommand::SwitchMode),
        (live, DocCommand::ViewInfo),
        (live && can_favorite, DocCommand::Favorite(!doc.favorite)),
        (writable, DocCommand::Convert),
    ]
    .into_iter()
    .filter_map(move |(shown, command)| shown.then_some(QuickCommandId::Doc(command, doc.mode)))
    .chain((page && writable).then_some(QuickCommandId::SetPageWidth(page_width)))
    .chain(
        [
            (writable, DocCommand::Duplicate),
            (live, DocCommand::Export(DocExport::Html)),
            (live && page, DocCommand::Export(DocExport::Png)),
            (live, DocCommand::Export(DocExport::Markdown)),
            (live, DocCommand::Export(DocExport::Snapshot)),
            (writable, DocCommand::MoveToTrash),
            (
                doc.trashed && can_manage_trash,
                DocCommand::RestoreFromTrash,
            ),
            (doc.cloud, DocCommand::History),
        ]
        .into_iter()
        .filter_map(move |(shown, command)| {
            shown.then_some(QuickCommandId::Doc(command, doc.mode))
        }),
    )
}
