use std::rc::Rc;

use ui::{
    AnyElement, AppContext, Context, InteractiveElement, ParentElement, Styled, Window, div, px,
    svg,
};
use ui_tokens::icons;

use crate::{
    DesktopFlexExt,
    i18n::Locale,
    import_export::{ImportFormat, SourceFile, choose_files, show_error},
    sidebar::close_drawer,
};

use super::{
    ControlId, DesktopPalette, DesktopShellView, DocTarget, HeaderOverlay, OverlayKind, button,
    center_dialog, icon_button,
};

pub(super) struct ImportDialog {
    ticket: Rc<()>,
    busy: bool,
}

impl DesktopShellView {
    pub(crate) fn show_doc_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.store.is_readonly_sqlite() {
            return;
        }
        let pane = self.state.split.active();
        let target = DocTarget {
            workspace: self.state.store.active_workspace().id.clone(),
            pane: pane.id,
            tab: pane.active_tab().id,
            doc: pane.active_route().doc_id().unwrap_or_default().to_owned(),
        };
        self.state.sidebar.dismiss_popups();
        close_drawer(&mut self.state.sidebar, window);
        self.show_header_overlay(
            HeaderOverlay {
                target,
                kind: OverlayKind::Import(ImportDialog {
                    ticket: Rc::new(()),
                    busy: false,
                }),
            },
            window,
            cx,
        );
    }
}

pub(super) fn render(
    state: &ImportDialog,
    shell: &DesktopShellView,
    (width, height): (f32, f32),
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> AnyElement {
    let language = &shell.state.display_language;
    let copy = crate::i18n::import_dialog(language);
    let options = import_options(language);
    let theme = shell.state.theme;
    let tokens = crate::theme_tokens_for(theme);
    let icon_color = crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
    let notion_color = crate::theme_color(tokens, "--affine-black", tokens.text_primary);
    let card_width = (width - 32.0).clamp(0.0, 480.0);
    let mut card = div()
        .id("desktop.header.import")
        .snapshot(
            ui::snap_id!("desktop.header.import"),
            Some("desktop.shell.root"),
        )
        .track_focus(&shell.header_focus)
        .w(px(card_width))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .px(px(24.0))
        .py(px(20.0))
        .rounded(px(12.0))
        .bg(palette.bg_elevated)
        .shadow(crate::theme_shadow(
            shell.state.theme,
            "--affine-popover-shadow",
        ))
        .text_color(palette.text_primary)
        .occlude()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(18.0))
                .font_weight(ui::FontWeight::SEMIBOLD)
                .child(copy.title)
                .child(icon_button(
                    "desktop.header.import.close",
                    icons::CLOSE.svg.as_bytes(),
                    false,
                    palette,
                    cx.listener(|shell, _, window, cx| shell.close_header_overlay(window, cx)),
                )),
        )
        .child(div().flex().flex_col().gap(px(12.0)).children(
            options.into_iter().enumerate().map(|(index, option)| {
                let ImportOption {
                    format,
                    id,
                    label,
                    icon,
                    help,
                } = option;
                let prefix_color = if icon == icons::NOTION {
                    notion_color
                } else {
                    icon_color
                };
                button(
                    ControlId::new(("import-format", index), ui::snap_id!("{id}")),
                    state.busy,
                    palette,
                    cx.listener(move |shell, _, window, cx| {
                        pick(shell, format, label, window, cx);
                    }),
                )
                .snapshot_text(label)
                .w_full()
                .min_w_0()
                .h(px(48.0))
                .px(px(12.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_surface)
                .text_size(px(14.0))
                .child(
                    div()
                        .flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .data(icon.svg.as_bytes())
                                .size(px(20.0))
                                .flex_shrink(0.0)
                                .text_color(prefix_color),
                        )
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .children(help.map(|label| {
                            let mut trigger = div()
                                .id(("import-help", index))
                                .snapshot(ui::snap_id!("{id}.help"), Some(id))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(24.0))
                                .flex_shrink(0.0)
                                .child(
                                    svg()
                                        .data(icons::HELP.svg.as_bytes())
                                        .size(px(20.0))
                                        .text_color(icon_color),
                                );
                            let max_width = (width - 32.0).clamp(0.0, 288.0);
                            trigger.interactivity().tooltip(move |_, app| {
                                app.new(|_| ImportTooltip {
                                    label,
                                    theme,
                                    max_width,
                                })
                                .into()
                            });
                            trigger
                        })),
                )
            }),
        ));
    card.style().max_size.height = Some(px((height - 32.0).max(0.0)).into());
    card.style().overflow.y = Some(ui::Overflow::Scroll);
    center_dialog(card, palette, cx)
}

struct ImportOption {
    format: ImportFormat,
    id: &'static str,
    label: &'static str,
    icon: icons::IconDef,
    help: Option<&'static str>,
}

fn import_options(language: &str) -> [ImportOption; 5] {
    let copy = crate::i18n::import_dialog(language);
    let archives = crate::i18n::shell_surfaces(language);
    let [zip_help, html_help, notion_help, snapshot_help] = import_help(Locale::parse(language));
    [
        ImportOption {
            format: ImportFormat::Markdown,
            id: "desktop.header.import.markdown",
            label: copy.markdown,
            icon: icons::EXPORT_TO_MARKDOWN,
            help: None,
        },
        ImportOption {
            format: ImportFormat::Snapshot,
            id: "desktop.header.import.markdown_zip",
            label: archives.markdown_zip,
            icon: icons::ZIP,
            help: Some(zip_help),
        },
        ImportOption {
            format: ImportFormat::Html,
            id: "desktop.header.import.html",
            label: copy.html,
            icon: icons::EXPORT_TO_HTML,
            help: Some(html_help),
        },
        ImportOption {
            format: ImportFormat::Snapshot,
            id: "desktop.header.import.notion",
            label: archives.notion,
            icon: icons::NOTION,
            help: Some(notion_help),
        },
        ImportOption {
            format: ImportFormat::Snapshot,
            id: "desktop.header.import.snapshot",
            label: copy.snapshot,
            icon: icons::PAGE,
            help: Some(snapshot_help),
        },
    ]
}

struct ImportTooltip {
    label: &'static str,
    theme: ui_tokens::ThemeMode,
    max_width: f32,
}

impl ui::Render for ImportTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl ui::IntoElement {
        let mut bubble = crate::peek_view::tooltip_bubble(self.label, self.theme)
            .snapshot(
                ui::snap_id!("desktop.header.import.tooltip"),
                Some("desktop.header.import"),
            )
            .snapshot_text(self.label);
        bubble.style().max_size.width = Some(px(self.max_width).into());
        bubble.text_style().white_space = Some(ui::WhiteSpace::Normal);
        bubble
    }
}

fn pick(
    shell: &mut DesktopShellView,
    format: ImportFormat,
    label: &'static str,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let Some(overlay) = &mut shell.header_overlay else {
        return;
    };
    let OverlayKind::Import(state) = &mut overlay.kind else {
        return;
    };
    if state.busy || shell.state.store.is_readonly_sqlite() {
        return;
    }
    state.busy = true;
    let ticket = state.ticket.clone();
    let workspace = overlay.target.workspace.clone();
    let view = cx.weak_entity();
    cx.notify();
    let complete =
        move |outcome: anyhow::Result<Vec<SourceFile>>, window: &mut Window, cx: &mut ui::App| {
            let _ = view.update(cx, |shell, cx| {
                let Some(overlay) = &mut shell.header_overlay else {
                    return;
                };
                let OverlayKind::Import(state) = &mut overlay.kind else {
                    return;
                };
                if !Rc::ptr_eq(&state.ticket, &ticket)
                    || shell.state.store.active_workspace().id != workspace
                    || shell.state.store.is_readonly_sqlite()
                {
                    return;
                }
                state.busy = false;
                cx.notify();
                let files = match outcome {
                    Ok(files) if files.is_empty() => return,
                    Ok(files) => files,
                    Err(error) => {
                        let copy = crate::i18n::shell_surfaces(&shell.state.display_language);
                        show_error(copy.import_failed, error, window, cx);
                        return;
                    }
                };
                complete_import(shell, format, files, window, cx);
            });
        };
    #[cfg(not(target_arch = "wasm32"))]
    choose_files(format, label, window, cx, complete);
    #[cfg(target_arch = "wasm32")]
    {
        let _ = label;
        choose_files(format, window, cx, complete);
    }
}

pub(super) fn complete_import(
    shell: &mut DesktopShellView,
    format: ImportFormat,
    files: Vec<SourceFile>,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    let copy = crate::i18n::shell_surfaces(&shell.state.display_language);
    if let Err(error) = shell.check_import_workspace() {
        show_error(copy.import_failed, error, window, cx);
        return;
    }
    shell.sync_editors(cx);
    let now_ms = shell.state.logical_clock_ms.saturating_add(10);
    let mut first = None;
    let mut errors = Vec::new();
    let local = shell.local.as_ref().map(|local| local.workspaces.clone());
    for file in files {
        let name = file.name.clone();
        match shell.install_import(format, file, now_ms, local.as_deref()) {
            Ok(id) => {
                first.get_or_insert(id);
            }
            Err(error) => errors.push(format!("{name}: {error:#}")),
        }
    }
    if let Some(first) = first {
        shell.state.logical_clock_ms = now_ms;
        shell.state.open_doc_in_active_pane(&first);
        shell.close_header_overlay(window, cx);
        shell.flush_persistence();
    }
    if !errors.is_empty() {
        show_error(
            copy.import_failed,
            anyhow::anyhow!(errors.join("\n")),
            window,
            cx,
        );
    }
}

fn import_help(locale: Locale) -> [&'static str; 4] {
    match locale {
        Locale::En => [
            "Please upload a markdown zip file with attachments, experimental function, there may be data loss.",
            "This is an experimental feature that is not perfect and may cause your data to be missing after import.",
            "Import your Notion data. Supported import formats: HTML with subpages.",
            "Import your AFFiNE workspace and page snapshot file.",
        ],
        Locale::ZhHans => [
            "请上传带有附件的 Markdown 压缩包，这是一个实验性功能，可能不完全完美，导入后可能会导致数据丢失。",
            "这是一个实验性功能，可能不完全完美，导入后可能会导致数据丢失。",
            "导入您的 Notion 数据。支持导入格式：HTML 带子页面。",
            "导入您的 AFFiNE 工作区和页面快照文件。",
        ],
        Locale::ZhHant => [
            "請上傳帶有附件的 Markdown 壓縮包，這是一個實驗性功能，可能不完全完美，匯入後可能會導致資料丟失。",
            "這是一個實驗性功能，可能不完全完美，匯入後可能會導致資料丟失。",
            "匯入您的 Notion 資料。支援匯入格式：HTML 帶子頁面。",
            "匯入您的 AFFiNE 工作區和頁面快照文件。",
        ],
        Locale::Ja => [
            "添付ファイル付きのMarkdown zipファイルをアップロードしてください。この機能は実験的で、データが失われる可能性があります。",
            "これは実験的な機能であり、完全ではないため、インポート後にデータが失われる可能性があります。",
            "Notion のデータをインポートします。サポートされているインポート形式：サブページ付き HTML。",
            "AFFiNEワークスペースとページスナップショットファイルをインポート。",
        ],
        Locale::Ko => [
            "첨부 파일이 포함된 markdown zip 파일을 업로드하세요. 실험적 기능이므로 데이터 손실이 있을 수 있습니다.",
            "이것은 완벽하지 않은 실험적 기능이며 가져온 후 데이터가 누락될 수 있습니다.",
            "Notion 데이터를 가져옵니다. 지원되는 가져오기 형식: 하위 페이지가 포함된 HTML.",
            "AFFiNE 워크스페이스 및 페이지 스냅샷 파일을 가져옵니다.",
        ],
        Locale::De => [
            "Bitte lade eine Markdown-ZIP-Datei mit Anhängen hoch. Experimentelle Funktion, es kann zu Datenverlust kommen.",
            "Dies ist eine experimentelle Funktion, die nicht perfekt ist und dazu führen kann, dass deine Daten nach dem Import fehlen.",
            "Importiere deine Notion-Daten. Unterstützte Importformate: HTML mit Unterseiten.",
            "Importiere deine AFFiNE-Workspace- und Seiten-Snapshot-Datei.",
        ],
        Locale::Fr => [
            "Veuillez télécharger un fichier zip markdown avec des pièces jointes, fonction expérimentale, il peut y avoir une perte de données.",
            "Il s'agit d'une fonctionnalité expérimentale qui n'est pas parfaite et peut entraîner la perte de vos données après l'importation.",
            "Importez vos données Notion. Formats d'importation pris en charge : HTML avec sous-pages.",
            "Importer votre espace de travail AFFiNE et votre fichier d'instantané de page.",
        ],
        Locale::Es => [
            "Por favor, cargue un archivo zip de markdown con archivos adjuntos, función experimental, puede haber pérdida de datos.",
            "Esta es una función experimental que no es perfecta y puede provocar que sus datos se pierdan después de la importación.",
            "Importa tus datos de Notion. Formatos de importación compatibles: HTML con subpáginas.",
            "Importar su espacio de trabajo AFFiNE y archivo de instantánea de la página.",
        ],
        Locale::PtBr => [
            "Por favor, faça upload de um arquivo zip markdown com anexos, função experimental, pode haver perda de dados.",
            "Este é um recurso experimental que não é perfeito e pode fazer com que seus dados desapareçam após a importação.",
            "Importe seus dados do Notion. Formatos de importação suportados: HTML com subpáginas.",
            "Importe seu espaço de trabalho AFFiNE e o arquivo de snapshot da página.",
        ],
        Locale::Ru => [
            "Пожалуйста, загрузите zip-файл markdown c вложениями, это экспериментальная функция, возможна потеря данных.",
            "Это экспериментальная функция, которая не является совершенной и может привести к потере данных после импорта.",
            "Импортируйте ваши данные из Notion. Поддерживаемые форматы импорта: HTML с подстраницами.",
            "Импортируйте ваш AFFiNE рабочее пространство и файл снимка страницы.",
        ],
        Locale::Pl => [
            "Prześlij plik zip z markdown z załącznikami, funkcja eksperymentalna, mogą wystąpić utraty danych.",
            "To funkcja eksperymentalna, która nie jest doskonała i może spowodować brak danych po imporcie.",
            "Importuj swoje dane z Notion. Obsługiwane formaty importu: HTML z podstronami.",
            "Importuj swój plik roboczy i zrzut strony AFFiNE.",
        ],
        Locale::Uk => [
            "Будь ласка, завантажте zip-файл markdown з вкладеннями, експериментальна функція, можлива втрата даних.",
            "Це експериментальна функція, яка не є досконалою і може призвести до втрати даних після імпорту.",
            "Імпортуйте ваші дані з Notion. Підтримувані формати імпорту: HTML з підсторінками.",
            "Імпортуйте ваш AFFiNE робочий простір і файл зі знімком сторінки.",
        ],
        Locale::It => [
            "Per favore carica un file zip di markdown con allegati, funzionalità sperimentale, potrebbero esserci perdite di dati.",
            "Questa è una funzionalità sperimentale che non è perfetta e potrebbe causare la perdita di dati dopo l'importazione.",
            "Importa i tuoi dati di Notion. Formati di importazione supportati: HTML con sottopagine.",
            "Importa il tuo spazio di lavoro AFFiNE e il file snapshot della pagina.",
        ],
        Locale::Ca => [
            "Si us plau, carregueu un fitxer zip de markdown amb fitxers adjunts, funció experimental, pot haver-hi pèrdua de dades.",
            "Aquesta és una funció experimental que no és perfecta i pot provocar que les vostres dades es perdin després de la importació.",
            "Importa les teves dades de Notion. Formats d'importació compatibles: HTML amb subpàgines.",
            "Importa el teu espai de treball AFFiNE i fitxer d'instantània de la pàgina.",
        ],
        Locale::Da => [
            "Please upload a markdown zip file with attachments, experimental function, there may be data loss.",
            "This is an experimental feature that is not perfect and may cause your data to be missing after import.",
            "Import your Notion data. Supported import formats: HTML with subpages.",
            "Import your AFFiNE workspace and page snapshot file.",
        ],
        Locale::NbNo => [
            "Please upload a markdown zip file with attachments, experimental function, there may be data loss.",
            "This is an experimental feature that is not perfect and may cause your data to be missing after import.",
            "Import your Notion data. Supported import formats: HTML with subpages.",
            "Import your AFFiNE workspace and page snapshot file.",
        ],
        Locale::SvSe => [
            "Vänligen ladda upp en markdown-zip-fil med bilagor, experimentell funktion, det kan uppstå dataförlust.",
            "Detta är en experimentell funktion som inte är perfekt och kan orsaka att dina data saknas efter import.",
            "Importera dina Notion-data. Stödda importformat: HTML med undersidor.",
            "Importera din AFFiNE-arbetsyta och sidanm instantbildfil.",
        ],
        Locale::Ar => [
            "يرجى تحميل ملف مضغوط بصيغة Markdown يحتوي على المرفقات، وظيفة تجريبية قد يحدث فقدان للبيانات.",
            "هذه ميزة تجريبية قد لا تكون مثالية وقد تتسبب في فقدان بياناتك بعد الاستيراد.",
            "استيراد بيانات Notion الخاصة بك. تنسيقات الاستيراد المدعومة: HTML مع الصفحات الفرعية.",
            "استيراد مساحة العمل AFFiNE وملف لقطة الصفحة.",
        ],
        Locale::Fa => [
            "لطفاً یک فایل zip markdown با پیوست‌ها بارگذاری کنید، این یک عملکرد آزمایشی است و ممکن است باعث از دست رفتن داده‌ها شود.",
            "این یک ویژگی آزمایشی است که کامل نیست و ممکن است باعث از دست رفتن داده‌های شما پس از وارد کردن شود.",
            "داده‌های Notion خود را وارد کنید. فرمت‌های واردات پشتیبانی شده: HTML با زیرصفحات.",
            "فضای کاری و فایل اسنپ شات صفحه AFFiNE خود را وارد کنید.",
        ],
        Locale::Tr => [
            "Lütfen ekleri olan, deneysel işlevli bir Markdown zip dosyası yükleyin, veri kaybı olabilir.",
            "Bu mükemmel olmayan deneysel bir özelliktir ve verilerinizin içe aktarma sonrasında kaybolmasına neden olabilir.",
            "Notion verilerinizi içe aktarın. Desteklenen içe aktarma formatları: Alt sayfalı HTML.",
            "AFFiNE çalışma alanınızı ve sayfa anlık görüntü dosyanızı içe aktarın.",
        ],
        Locale::Hi => [
            "Please upload a markdown zip file with attachments, experimental function, there may be data loss.",
            "This is an experimental feature that is not perfect and may cause your data to be missing after import.",
            "Import your Notion data. Supported import formats: HTML with subpages.",
            "Import your AFFiNE workspace and page snapshot file.",
        ],
        Locale::Kk => [
            "Тіркемелері бар markdown zip-файлын жүкте, бұл тәжірибелік функция, деректер жоғалуы мүмкін.",
            "Бұл тәжірибелік функция болғандықтан мінсіз емес және импорттаудан кейін деректеріңнің жоғалуына әкелуі мүмкін.",
            "Notion деректерін импортта. Қолдау көрсетілетін пішім: ішкі беттері бар HTML.",
            "AFFiNE жұмыс кеңістігін және бет снапшотының файлын импортта.",
        ],
        Locale::Ur => [
            "براہ کرم منسلکات، تجرباتی فنکشن کے ساتھ مارک ڈاؤن زپ فائل اپ لوڈ کریں، ڈیٹا کا نقصان ہو سکتا ہے۔",
            "یہ ایک تجرباتی خصوصیت ہے جو کامل نہیں ہے اور اس کی وجہ سے درآمد کے بعد آپ کا ڈیٹا غائب ہو سکتا ہے۔",
            "اپنا تصور ڈیٹا درآمد کریں۔ معاون درآمدی فارمیٹس: ذیلی صفحات کے ساتھ HTML۔",
            "اپنی AFFiNE ورک اسپیس اور صفحہ اسنیپ شاٹ فائل درآمد کریں۔",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hovering_import_help_shows_wrapped_localized_tooltip() {
        use std::time::Duration;

        use ui::{
            Application, Bounds, HeadlessPlatform, MouseMoveEvent, PlatformInput, WindowBounds,
            WindowOptions, point, size,
        };

        for (language, row, expected) in [
            (
                "en",
                "markdown_zip",
                "Please upload a markdown zip file with attachments, experimental function, there may be data loss.",
            ),
            (
                "zh-Hans",
                "markdown_zip",
                "请上传带有附件的 Markdown 压缩包，这是一个实验性功能，可能不完全完美，导入后可能会导致数据丢失。",
            ),
            (
                "zh-Hans",
                "notion",
                "导入您的 Notion 数据。支持导入格式：HTML 带子页面。",
            ),
        ] {
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let window = app.update(|cx| {
                crate::register_desktop_fonts(cx).unwrap();
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(1280.0), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| {
                        cx.new(|cx| {
                            let mut state = crate::DesktopAppState::seed_showcase(
                                ui_tokens::ThemeMode::Light,
                                "2026-12-02",
                            );
                            state.display_language = language.into();
                            DesktopShellView::new(state, cx)
                        })
                    },
                )
                .unwrap()
            });
            let headless = platform.windows().into_iter().next().unwrap();
            headless.request_frame();
            app.update(|cx| {
                window
                    .update(cx, |view, window, cx| view.show_doc_import(window, cx))
                    .unwrap()
            });
            headless.request_frame();

            let position = app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        assert!(!frame.elements.contains_key("desktop.header.import.tooltip"));
                        let target =
                            frame.elements[&format!("desktop.header.import.{row}.help")].bounds;
                        point(
                            px(target.x + target.width / 2.0),
                            px(target.y + target.height / 2.0),
                        )
                    })
                    .unwrap()
            });
            headless.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Default::default(),
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(900));
            platform.run_until_parked();
            headless.request_frame();

            app.update(|cx| {
                window
                    .update(cx, |_, window, _| {
                        let frame = window.frame_snapshot();
                        let tooltip = &frame.elements["desktop.header.import.tooltip"];
                        assert_eq!(tooltip.text.as_deref(), Some(expected));
                        assert!(tooltip.bounds.width <= 288.0);
                        assert!(tooltip.bounds.height >= 44.0);
                    })
                    .unwrap()
            });
        }
    }

    #[test]
    fn import_rows_follow_web_order_with_official_icons_and_help() {
        let options = import_options("en");
        assert_eq!(
            options.map(|row| (row.id, row.icon.name, row.help.is_some())),
            [
                (
                    "desktop.header.import.markdown",
                    "ExportToMarkdownIcon",
                    false
                ),
                ("desktop.header.import.markdown_zip", "ZipIcon", true),
                ("desktop.header.import.html", "ExportToHtmlIcon", true),
                ("desktop.header.import.notion", "NotionIcon", true),
                ("desktop.header.import.snapshot", "PageIcon", true),
            ],
        );
    }
}
