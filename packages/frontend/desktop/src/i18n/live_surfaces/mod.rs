mod cloud;
mod shell;

pub(crate) use cloud::cloud_dialog;
pub(crate) use shell::{property_weekdays, shell_surfaces};

use super::{Locale, LocaleCache, compact_pool, compact_strings};

compact_strings! {
    pub(crate) struct CommentFilterStrings {
        pub(crate) title: str,
        pub(crate) resolved: str,
        pub(crate) mine: str,
        pub(crate) mode: str,
    }
}

pub(crate) fn comment_filters(language: &str) -> &'static CommentFilterStrings {
    static TABLES: LocaleCache<CommentFilterStrings> = LocaleCache::new();
    TABLES.get(
        Locale::parse(language),
        &COMMENT_FILTERS_EN,
        comment_filters_pool,
        CommentFilterStrings::decode,
    )
}

static COMMENT_FILTERS_EN: CommentFilterStrings = CommentFilterStrings {
    title: "Comments",
    resolved: "Show resolved comments",
    mine: "Only my replies",
    mode: "Only current mode",
};

fn comment_filters_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => compact_pool!(CommentFilterStrings {
            title: "评论",
            resolved: "显示已解决的评论",
            mine: "仅显示我的回复",
            mode: "仅限当前模式",
        }),
        Locale::ZhHant => compact_pool!(CommentFilterStrings {
            title: "評論",
            resolved: "顯示已解決的評論",
            mine: "只顯示我的回覆",
            mode: "僅限當前模式",
        }),
        Locale::Ja => compact_pool!(CommentFilterStrings {
            title: "コメント",
            resolved: "解決済みのコメントを表示",
            mine: "自分の返信のみ",
            mode: "現在のモードのみ",
        }),
        Locale::Ko => compact_pool!(CommentFilterStrings {
            title: "댓글",
            resolved: "해결된 댓글 표시",
            mine: "내 답글만",
            mode: "현재 모드만",
        }),
        Locale::De => compact_pool!(CommentFilterStrings {
            title: "Kommentare",
            resolved: "Gelöste Kommentare anzeigen",
            mine: "Nur meine Antworten",
            mode: "Nur aktueller Modus",
        }),
        Locale::Fr => compact_pool!(CommentFilterStrings {
            title: "Commentaires",
            resolved: "Afficher les commentaires résolus",
            mine: "Uniquement mes réponses",
            mode: "Seul le mode actuel",
        }),
        Locale::Es => compact_pool!(CommentFilterStrings {
            title: "Comentarios",
            resolved: "Mostrar comentarios resueltos",
            mine: "Solo mis respuestas",
            mode: "Solo el modo actual",
        }),
        Locale::PtBr => compact_pool!(CommentFilterStrings {
            title: "Comentários",
            resolved: "Mostrar comentários resolvidos",
            mine: "Apenas minhas respostas",
            mode: "Somente modo atual",
        }),
        Locale::Ru => compact_pool!(CommentFilterStrings {
            title: "Комментарии",
            resolved: "Показать решенные комментарии",
            mine: "Только мои ответы",
            mode: "Только текущий режим",
        }),
        Locale::Pl => compact_pool!(CommentFilterStrings {
            title: "Komentarze",
            resolved: "Pokaż rozwiązane komentarze",
            mine: "Tylko moje odpowiedzi",
            mode: "Tylko bieżący tryb",
        }),
        Locale::Uk => compact_pool!(CommentFilterStrings {
            title: "Коментарі",
            resolved: "Показати вирішені коментарі",
            mine: "Лише мої відповіді",
            mode: "Тільки поточний режим",
        }),
        Locale::It => compact_pool!(CommentFilterStrings {
            title: "Commenti",
            resolved: "Mostra commenti risolti",
            mine: "Solo le mie risposte",
            mode: "Solo modalità corrente",
        }),
        Locale::Ca => compact_pool!(CommentFilterStrings {
            title: "Comentaris",
            resolved: "Mostrar comentaris resolts",
            mine: "Només les meves respostes",
            mode: "Només el mode actual",
        }),
        Locale::Da => compact_pool!(CommentFilterStrings {
            title: "Comments",
            resolved: "Show resolved comments",
            mine: "Kun mine svar",
            mode: "Only current mode",
        }),
        Locale::NbNo => compact_pool!(CommentFilterStrings {
            title: "Kommentarer",
            resolved: "Show resolved comments",
            mine: "Bare mine svar",
            mode: "Only current mode",
        }),
        Locale::SvSe => compact_pool!(CommentFilterStrings {
            title: "Kommentarer",
            resolved: "Visa lösta kommentarer",
            mine: "Endast mina svar",
            mode: "Endast aktuellt läge",
        }),
        Locale::Ar => compact_pool!(CommentFilterStrings {
            title: "تعليقات",
            resolved: "إظهار التعليقات المحلولة",
            mine: "ردودي فقط",
            mode: "الوضع الحالي فقط",
        }),
        Locale::Fa => compact_pool!(CommentFilterStrings {
            title: "نظرات",
            resolved: "نمایش نظرات حل شده",
            mine: "فقط پاسخ‌های من",
            mode: "فقط حالت فعلی",
        }),
        Locale::Tr => compact_pool!(CommentFilterStrings {
            title: "Yorumlar",
            resolved: "Çözümlenen yorumları göster",
            mine: "Yalnızca yanıtlarım",
            mode: "Yalnızca geçerli mod",
        }),
        Locale::Hi => compact_pool!(CommentFilterStrings {
            title: "Comments",
            resolved: "Show resolved comments",
            mine: "केवल मेरे जवाब",
            mode: "Only current mode",
        }),
        Locale::Kk => compact_pool!(CommentFilterStrings {
            title: "Пікірлер",
            resolved: "Шешілген пікірлерді көрсет",
            mine: "Тек менің жауаптарым",
            mode: "Тек ағымдағы режим",
        }),
        Locale::Ur => compact_pool!(CommentFilterStrings {
            title: "تبصرے",
            resolved: "حل شدہ تبصرے دکھائیں۔",
            mine: "صرف میرے جوابات",
            mode: "صرف موجودہ موڈ",
        }),
    })
}

compact_strings! {
    pub(crate) struct NotificationPopoverStrings {
        pub(crate) delete_all: str,
        pub(crate) sign_in_title: str,
        pub(crate) sign_in: str,
        pub(crate) description: str,
    }
}

pub(crate) fn notification_popover(language: &str) -> &'static NotificationPopoverStrings {
    static TABLES: LocaleCache<NotificationPopoverStrings> = LocaleCache::new();
    TABLES.get(
        Locale::parse(language),
        &NOTIFICATION_POPOVER_EN,
        notification_popover_pool,
        NotificationPopoverStrings::decode,
    )
}

static NOTIFICATION_POPOVER_EN: NotificationPopoverStrings = NotificationPopoverStrings {
    delete_all: "Delete all notifications",
    sign_in_title: "Sign in to continue",
    sign_in: "Sign in",
    description: "You'll be notified here for @mentions and workspace invites.",
};

fn notification_popover_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => compact_pool!(NotificationPopoverStrings {
            delete_all: "删除所有通知",
            sign_in_title: "登录以继续",
            sign_in: "登录",
            description: "您将在这里收到 @提及 和工作区邀请的通知。",
        }),
        Locale::ZhHant => compact_pool!(NotificationPopoverStrings {
            delete_all: "刪除所有通知",
            sign_in_title: "登入以繼續",
            sign_in: "登入",
            description: "此處將通知您有關@提及和工作區邀請。",
        }),
        Locale::Ja => compact_pool!(NotificationPopoverStrings {
            delete_all: "すべての通知を削除",
            sign_in_title: "続行するにはログインしてください",
            sign_in: "ログイン",
            description: "ここで@メンションとワークスペースの招待を通知します。",
        }),
        Locale::Ko => compact_pool!(NotificationPopoverStrings {
            delete_all: "모든 알림 삭제",
            sign_in_title: "계속하려면 로그인하세요",
            sign_in: "로그인",
            description: "@멘션과 워크스페이스 초대에 대한 알림을 여기서 받게 됩니다.",
        }),
        Locale::De => compact_pool!(NotificationPopoverStrings {
            delete_all: "Alle Benachrichtigungen löschen",
            sign_in_title: "Einloggen, um fortzufahren",
            sign_in: "Einloggen",
            description: "Du wirst hier über @Erwähnungen und Einladungen zum Workspace benachrichtigt.",
        }),
        Locale::Fr => compact_pool!(NotificationPopoverStrings {
            delete_all: "Supprimer toutes les notifications",
            sign_in_title: "Connectez-vous pour continuer",
            sign_in: "Se connecter",
            description: "Vous serez notifié ici pour les @mentions et les invitations à l'espace de travail.",
        }),
        Locale::Es => compact_pool!(NotificationPopoverStrings {
            delete_all: "Eliminar todas las notificaciones",
            sign_in_title: "Inicia sesión para continuar",
            sign_in: "Iniciar sesión",
            description: "Recibirá notificaciones aquí para @menciones e invitaciones al espacio de trabajo.",
        }),
        Locale::PtBr => compact_pool!(NotificationPopoverStrings {
            delete_all: "Excluir todas as notificações",
            sign_in_title: "Faça login para continuar",
            sign_in: "Entrar",
            description: "Você será notificado aqui para @menções e convites para espaço de trabalho.",
        }),
        Locale::Ru => compact_pool!(NotificationPopoverStrings {
            delete_all: "Удалить все уведомления",
            sign_in_title: "Войдите в систему, чтобы продолжить",
            sign_in: "Войти",
            description: "Здесь вы получите уведомления о @упоминаниях и приглашениях в рабочую область.",
        }),
        Locale::Pl => compact_pool!(NotificationPopoverStrings {
            delete_all: "Usuń wszystkie powiadomienia",
            sign_in_title: "Zaloguj się, aby kontynuować",
            sign_in: "Zaloguj się",
            description: "Tutaj będziesz powiadamiany o @wzmiankach i zaproszeniach do przestrzeni roboczej.",
        }),
        Locale::Uk => compact_pool!(NotificationPopoverStrings {
            delete_all: "Видалити всі повідомлення",
            sign_in_title: "Увійдіть, щоб продовжити",
            sign_in: "Увійти",
            description: "Тут ви отримаєте сповіщення про згадки @ і запрошення до робочих просторів.",
        }),
        Locale::It => compact_pool!(NotificationPopoverStrings {
            delete_all: "Elimina tutte le notifiche",
            sign_in_title: "Accedi per continuare",
            sign_in: "Accedi",
            description: "Sarai avvisato qui per @menzioni e inviti allo spazio di lavoro.",
        }),
        Locale::Ca => compact_pool!(NotificationPopoverStrings {
            delete_all: "Suprimir totes les notificacions",
            sign_in_title: "Inicia sessió per continuar",
            sign_in: "Inicia sessió",
            description: "Rebràs notificacions aquí per a @esmentades i invitacions a l'espai de treball.",
        }),
        Locale::Da => compact_pool!(NotificationPopoverStrings {
            delete_all: "Delete all notifications",
            sign_in_title: "Sign in to continue",
            sign_in: "Sign in",
            description: "You'll be notified here for @mentions and workspace invites.",
        }),
        Locale::NbNo => compact_pool!(NotificationPopoverStrings {
            delete_all: "Slett alle varsler",
            sign_in_title: "Logg inn for å fortsette",
            sign_in: "Logg inn",
            description: "Du vil bli varslet her om @omtaler og invitasjoner til arbeidsområder.",
        }),
        Locale::SvSe => compact_pool!(NotificationPopoverStrings {
            delete_all: "Radera alla notifikationer",
            sign_in_title: "Logga in för att fortsätta",
            sign_in: "Logga in",
            description: "Du kommer att få aviseringar här för @omnämnanden och arbetsutrymmesinbjudningar.",
        }),
        Locale::Ar => compact_pool!(NotificationPopoverStrings {
            delete_all: "حذف جميع الإشعارات",
            sign_in_title: "تسجيل الدخول للمتابعة",
            sign_in: "تسجيل الدخول",
            description: "سيتم إشعارك هنا بشأن الإشارات @ ودعوات مساحة العمل.",
        }),
        Locale::Fa => compact_pool!(NotificationPopoverStrings {
            delete_all: "حذف تمام اعلان‌ها",
            sign_in_title: "برای ادامه وارد شوید",
            sign_in: "ورود",
            description: "شما اینجا برای @ذکرها و دعوت‌های ورک‌اسپیس مطلع خواهید شد.",
        }),
        Locale::Tr => compact_pool!(NotificationPopoverStrings {
            delete_all: "Tüm bildirimleri sil",
            sign_in_title: "Devam etmek için oturum açın",
            sign_in: "Oturum aç",
            description: "@Bahsetmeler ve çalışma alanı davetleri için burada bilgilendirileceksiniz.",
        }),
        Locale::Hi => compact_pool!(NotificationPopoverStrings {
            delete_all: "Delete all notifications",
            sign_in_title: "Sign in to continue",
            sign_in: "Sign in",
            description: "You'll be notified here for @mentions and workspace invites.",
        }),
        Locale::Kk => compact_pool!(NotificationPopoverStrings {
            delete_all: "Барлық хабарландыруларды жой",
            sign_in_title: "Жалғастыру үшін жүйеге кір",
            sign_in: "Кір",
            description: "Мұнда @аталулар мен жұмыс кеңістігіне шақырулар туралы хабарландырулар аласың.",
        }),
        Locale::Ur => compact_pool!(NotificationPopoverStrings {
            delete_all: "تمام اطلاعات کو حذف کریں۔",
            sign_in_title: "جاری رکھنے کے لیے سائن ان کریں۔",
            sign_in: "سائن ان کریں۔",
            description: "آپ کو @ ذکر اور ورک اسپیس کی دعوتوں کے لیے یہاں مطلع کیا جائے گا۔",
        }),
    })
}

compact_strings! {
    pub(crate) struct ImportDialogStrings {
        pub(crate) title: str,
        pub(crate) markdown: str,
        pub(crate) html: str,
        pub(crate) snapshot: str,
    }
}

pub(crate) fn import_dialog(language: &str) -> &'static ImportDialogStrings {
    static TABLES: LocaleCache<ImportDialogStrings> = LocaleCache::new();
    TABLES.get(
        Locale::parse(language),
        &IMPORT_DIALOG_EN,
        import_dialog_pool,
        ImportDialogStrings::decode,
    )
}

static IMPORT_DIALOG_EN: ImportDialogStrings = ImportDialogStrings {
    title: "Import",
    markdown: "Markdown files (.md)",
    html: "HTML",
    snapshot: "Snapshot",
};

fn import_dialog_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => compact_pool!(ImportDialogStrings {
            title: "导入",
            markdown: "Markdown 文件 (.md)",
            html: "HTML",
            snapshot: "快照",
        }),
        Locale::ZhHant => compact_pool!(ImportDialogStrings {
            title: "匯入",
            markdown: "Markdown 文件 (.md)",
            html: "HTML 檔案",
            snapshot: "快照",
        }),
        Locale::Ja => compact_pool!(ImportDialogStrings {
            title: "インポート",
            markdown: "Markdown ファイル (.md)",
            html: "HTML",
            snapshot: "スナップショット",
        }),
        Locale::Ko => compact_pool!(ImportDialogStrings {
            title: "가져오기",
            markdown: "Markdown 파일 (.md)",
            html: "HTML",
            snapshot: "스냅샷",
        }),
        Locale::De => compact_pool!(ImportDialogStrings {
            title: "Importieren",
            markdown: "Markdown-Dateien (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        }),
        Locale::Fr => compact_pool!(ImportDialogStrings {
            title: "Importer",
            markdown: "Fichiers Markdown (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        }),
        Locale::Es => compact_pool!(ImportDialogStrings {
            title: "Importar",
            markdown: "Archivos Markdown (.md)",
            html: "HTML",
            snapshot: "Instantánea",
        }),
        Locale::PtBr => compact_pool!(ImportDialogStrings {
            title: "Importar",
            markdown: "Arquivos Markdown (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        }),
        Locale::Ru => compact_pool!(ImportDialogStrings {
            title: "Импортировать",
            markdown: "Файлы Markdown (.md)",
            html: "HTML",
            snapshot: "Снимок",
        }),
        Locale::Pl => compact_pool!(ImportDialogStrings {
            title: "Importuj",
            markdown: "Pliki Markdown (.md)",
            html: "HTML",
            snapshot: "Migawka",
        }),
        Locale::Uk => compact_pool!(ImportDialogStrings {
            title: "Імпортувати",
            markdown: "Markdown файли (.md)",
            html: "HTML",
            snapshot: "Знімок",
        }),
        Locale::It => compact_pool!(ImportDialogStrings {
            title: "importa",
            markdown: "File Markdown (.md)",
            html: "HTML",
            snapshot: "Istantanea",
        }),
        Locale::Ca => compact_pool!(ImportDialogStrings {
            title: "Importa",
            markdown: "Fitxers Markdown (.md)",
            html: "HTML",
            snapshot: "Instantània",
        }),
        Locale::Da => compact_pool!(ImportDialogStrings {
            title: "Importer",
            markdown: "Markdown files (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        }),
        Locale::NbNo => compact_pool!(ImportDialogStrings {
            title: "Importéring",
            markdown: "Markdown-filer (.md)",
            html: "HTML",
            snapshot: "Øyeblikksbilde",
        }),
        Locale::SvSe => compact_pool!(ImportDialogStrings {
            title: "Importera",
            markdown: "Markdown-filer (.md)",
            html: "HTML",
            snapshot: "Ögonblicksbild",
        }),
        Locale::Ar => compact_pool!(ImportDialogStrings {
            title: "استيراد",
            markdown: "ملفات Markdown (.md)",
            html: "لغة ترميز النص التشعبي",
            snapshot: "لقطة",
        }),
        Locale::Fa => compact_pool!(ImportDialogStrings {
            title: "وارد کردن",
            markdown: "فایل‌های Markdown (.md)",
            html: "HTML",
            snapshot: "عکس فوری",
        }),
        Locale::Tr => compact_pool!(ImportDialogStrings {
            title: "İçe aktar",
            markdown: "Markdown dosyaları (.md)",
            html: "HTML",
            snapshot: "Anlık Görüntü",
        }),
        Locale::Hi => compact_pool!(ImportDialogStrings {
            title: "Import",
            markdown: "Markdown files (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        }),
        Locale::Kk => compact_pool!(ImportDialogStrings {
            title: "Импортта",
            markdown: "Markdown файлдары (.md)",
            html: "HTML",
            snapshot: "Снапшот",
        }),
        Locale::Ur => compact_pool!(ImportDialogStrings {
            title: "درآمد کریں۔",
            markdown: "مارک ڈاؤن فائلز (.md)",
            html: "ایچ ٹی ایم ایل",
            snapshot: "سنیپ شاٹ",
        }),
    })
}

compact_strings! {
    pub(crate) struct HistoryTimelineStrings {
        pub(crate) title: str,
        pub(crate) back: str,
        pub(crate) restore: str,
    }
}

pub(crate) fn history_timeline(language: &str) -> &'static HistoryTimelineStrings {
    static TABLES: LocaleCache<HistoryTimelineStrings> = LocaleCache::new();
    TABLES.get(
        Locale::parse(language),
        &HISTORY_TIMELINE_EN,
        history_timeline_pool,
        HistoryTimelineStrings::decode,
    )
}

static HISTORY_TIMELINE_EN: HistoryTimelineStrings = HistoryTimelineStrings {
    title: "Version history",
    back: "Back to doc",
    restore: "Restore current version",
};

fn history_timeline_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => compact_pool!(HistoryTimelineStrings {
            title: "历史版本",
            back: "返回文档",
            restore: "恢复当前版本",
        }),
        Locale::ZhHant => compact_pool!(HistoryTimelineStrings {
            title: "歷史版本",
            back: "返回文件",
            restore: "恢復當前版本",
        }),
        Locale::Ja => compact_pool!(HistoryTimelineStrings {
            title: "バージョン履歴",
            back: "ドキュメントへ戻る",
            restore: "現在のバージョンを復元",
        }),
        Locale::Ko => compact_pool!(HistoryTimelineStrings {
            title: "버전 히스토리",
            back: "문서로 돌아가기",
            restore: "현재 버전 복원",
        }),
        Locale::De => compact_pool!(HistoryTimelineStrings {
            title: "Versionsverlauf",
            back: "Zurück zur Seite",
            restore: "Aktuelle Version wiederherstellen",
        }),
        Locale::Fr => compact_pool!(HistoryTimelineStrings {
            title: "Historique des versions",
            back: "Retour au document",
            restore: "Restaurer la version actuelle",
        }),
        Locale::Es => compact_pool!(HistoryTimelineStrings {
            title: "Historial de versiones",
            back: "Volver al documento",
            restore: "Restaurar la versión actual",
        }),
        Locale::PtBr => compact_pool!(HistoryTimelineStrings {
            title: "Histórico de versões",
            back: "Voltar para a página",
            restore: "Restaurar versão atual",
        }),
        Locale::Ru => compact_pool!(HistoryTimelineStrings {
            title: "История версий",
            back: "Вернуться к документу",
            restore: "Восстановить текущую версию",
        }),
        Locale::Pl => compact_pool!(HistoryTimelineStrings {
            title: "Historia wersji",
            back: "Wróć do dokumentu",
            restore: "Przywróć bieżącą wersję",
        }),
        Locale::Uk => compact_pool!(HistoryTimelineStrings {
            title: "Історія версій",
            back: "Повернутися до документа",
            restore: "Відновити поточну версію",
        }),
        Locale::It => compact_pool!(HistoryTimelineStrings {
            title: "Cronologia delle versioni",
            back: "Torna al documento",
            restore: "Ripristina versione corrente",
        }),
        Locale::Ca => compact_pool!(HistoryTimelineStrings {
            title: "Historial de versions",
            back: "Torna al document",
            restore: "Restaura la versió actual",
        }),
        Locale::Da => compact_pool!(HistoryTimelineStrings {
            title: "Version history",
            back: "Back to doc",
            restore: "Restore current version",
        }),
        Locale::NbNo => compact_pool!(HistoryTimelineStrings {
            title: "Versjonslogg",
            back: "Back to doc",
            restore: "Restore current version",
        }),
        Locale::SvSe => compact_pool!(HistoryTimelineStrings {
            title: "Versionshistorik",
            back: "Tillbaka till dokument",
            restore: "Återställ nuvarande version",
        }),
        Locale::Ar => compact_pool!(HistoryTimelineStrings {
            title: "سجل الإصدارات",
            back: "العودة إلى المستند",
            restore: "استعادة النسخة الحالية",
        }),
        Locale::Fa => compact_pool!(HistoryTimelineStrings {
            title: "تاریخچه نسخه",
            back: "بازگشت به سند",
            restore: "بازگردانی نسخه فعلی",
        }),
        Locale::Tr => compact_pool!(HistoryTimelineStrings {
            title: "Sürüm geçmişi",
            back: "Dokümana geri dön",
            restore: "Geçerli sürümü geri yükle",
        }),
        Locale::Hi => compact_pool!(HistoryTimelineStrings {
            title: "Version history",
            back: "Back to doc",
            restore: "Restore current version",
        }),
        Locale::Kk => compact_pool!(HistoryTimelineStrings {
            title: "Нұсқалар тарихы",
            back: "Құжатқа орал",
            restore: "Ағымдағы нұсқаны қалпына келтір",
        }),
        Locale::Ur => compact_pool!(HistoryTimelineStrings {
            title: "ورژن کی تاریخ",
            back: "واپس دستاویز پر",
            restore: "موجودہ ورژن کو بحال کریں۔",
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{assert_pools, locale_code};

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            CommentFilterStrings::named_texts,
            comment_filters_pool,
            CommentFilterStrings::decode,
            |locale| comment_filters(locale_code(locale)),
            &[],
        );
        assert_pools(
            NotificationPopoverStrings::named_texts,
            notification_popover_pool,
            NotificationPopoverStrings::decode,
            |locale| notification_popover(locale_code(locale)),
            &[],
        );
        assert_pools(
            ImportDialogStrings::named_texts,
            import_dialog_pool,
            ImportDialogStrings::decode,
            |locale| import_dialog(locale_code(locale)),
            &[],
        );
        assert_pools(
            HistoryTimelineStrings::named_texts,
            history_timeline_pool,
            HistoryTimelineStrings::decode,
            |locale| history_timeline(locale_code(locale)),
            &[],
        );
    }
}
