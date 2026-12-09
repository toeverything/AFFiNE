mod cloud;
mod shell;

pub(crate) use cloud::cloud_dialog;
pub(crate) use shell::{property_weekdays, shell_surfaces};

use super::Locale;

pub(crate) struct CommentFilterStrings {
    pub(crate) title: &'static str,
    pub(crate) resolved: &'static str,
    pub(crate) mine: &'static str,
    pub(crate) mode: &'static str,
}

pub(crate) fn comment_filters(language: &str) -> CommentFilterStrings {
    match Locale::parse(language) {
        Locale::En => CommentFilterStrings {
            title: "Comments",
            resolved: "Show resolved comments",
            mine: "Only my replies",
            mode: "Only current mode",
        },
        Locale::ZhHans => CommentFilterStrings {
            title: "评论",
            resolved: "显示已解决的评论",
            mine: "仅显示我的回复",
            mode: "仅限当前模式",
        },
        Locale::ZhHant => CommentFilterStrings {
            title: "評論",
            resolved: "顯示已解決的評論",
            mine: "只顯示我的回覆",
            mode: "僅限當前模式",
        },
        Locale::Ja => CommentFilterStrings {
            title: "コメント",
            resolved: "解決済みのコメントを表示",
            mine: "自分の返信のみ",
            mode: "現在のモードのみ",
        },
        Locale::Ko => CommentFilterStrings {
            title: "댓글",
            resolved: "해결된 댓글 표시",
            mine: "내 답글만",
            mode: "현재 모드만",
        },
        Locale::De => CommentFilterStrings {
            title: "Kommentare",
            resolved: "Gelöste Kommentare anzeigen",
            mine: "Nur meine Antworten",
            mode: "Nur aktueller Modus",
        },
        Locale::Fr => CommentFilterStrings {
            title: "Commentaires",
            resolved: "Afficher les commentaires résolus",
            mine: "Uniquement mes réponses",
            mode: "Seul le mode actuel",
        },
        Locale::Es => CommentFilterStrings {
            title: "Comentarios",
            resolved: "Mostrar comentarios resueltos",
            mine: "Solo mis respuestas",
            mode: "Solo el modo actual",
        },
        Locale::PtBr => CommentFilterStrings {
            title: "Comentários",
            resolved: "Mostrar comentários resolvidos",
            mine: "Apenas minhas respostas",
            mode: "Somente modo atual",
        },
        Locale::Ru => CommentFilterStrings {
            title: "Комментарии",
            resolved: "Показать решенные комментарии",
            mine: "Только мои ответы",
            mode: "Только текущий режим",
        },
        Locale::Pl => CommentFilterStrings {
            title: "Komentarze",
            resolved: "Pokaż rozwiązane komentarze",
            mine: "Tylko moje odpowiedzi",
            mode: "Tylko bieżący tryb",
        },
        Locale::Uk => CommentFilterStrings {
            title: "Коментарі",
            resolved: "Показати вирішені коментарі",
            mine: "Лише мої відповіді",
            mode: "Тільки поточний режим",
        },
        Locale::It => CommentFilterStrings {
            title: "Commenti",
            resolved: "Mostra commenti risolti",
            mine: "Solo le mie risposte",
            mode: "Solo modalità corrente",
        },
        Locale::Ca => CommentFilterStrings {
            title: "Comentaris",
            resolved: "Mostrar comentaris resolts",
            mine: "Només les meves respostes",
            mode: "Només el mode actual",
        },
        Locale::Da => CommentFilterStrings {
            title: "Comments",
            resolved: "Show resolved comments",
            mine: "Kun mine svar",
            mode: "Only current mode",
        },
        Locale::NbNo => CommentFilterStrings {
            title: "Kommentarer",
            resolved: "Show resolved comments",
            mine: "Bare mine svar",
            mode: "Only current mode",
        },
        Locale::SvSe => CommentFilterStrings {
            title: "Kommentarer",
            resolved: "Visa lösta kommentarer",
            mine: "Endast mina svar",
            mode: "Endast aktuellt läge",
        },
        Locale::Ar => CommentFilterStrings {
            title: "تعليقات",
            resolved: "إظهار التعليقات المحلولة",
            mine: "ردودي فقط",
            mode: "الوضع الحالي فقط",
        },
        Locale::Fa => CommentFilterStrings {
            title: "نظرات",
            resolved: "نمایش نظرات حل شده",
            mine: "فقط پاسخ‌های من",
            mode: "فقط حالت فعلی",
        },
        Locale::Tr => CommentFilterStrings {
            title: "Yorumlar",
            resolved: "Çözümlenen yorumları göster",
            mine: "Yalnızca yanıtlarım",
            mode: "Yalnızca geçerli mod",
        },
        Locale::Hi => CommentFilterStrings {
            title: "Comments",
            resolved: "Show resolved comments",
            mine: "केवल मेरे जवाब",
            mode: "Only current mode",
        },
        Locale::Kk => CommentFilterStrings {
            title: "Пікірлер",
            resolved: "Шешілген пікірлерді көрсет",
            mine: "Тек менің жауаптарым",
            mode: "Тек ағымдағы режим",
        },
        Locale::Ur => CommentFilterStrings {
            title: "تبصرے",
            resolved: "حل شدہ تبصرے دکھائیں۔",
            mine: "صرف میرے جوابات",
            mode: "صرف موجودہ موڈ",
        },
    }
}

pub(crate) struct NotificationPopoverStrings {
    pub(crate) delete_all: &'static str,
    pub(crate) sign_in_title: &'static str,
    pub(crate) sign_in: &'static str,
    pub(crate) description: &'static str,
}

pub(crate) fn notification_popover(language: &str) -> NotificationPopoverStrings {
    match Locale::parse(language) {
        Locale::En => NotificationPopoverStrings {
            delete_all: "Delete all notifications",
            sign_in_title: "Sign in to continue",
            sign_in: "Sign in",
            description: "You'll be notified here for @mentions and workspace invites.",
        },
        Locale::ZhHans => NotificationPopoverStrings {
            delete_all: "删除所有通知",
            sign_in_title: "登录以继续",
            sign_in: "登录",
            description: "您将在这里收到 @提及 和工作区邀请的通知。",
        },
        Locale::ZhHant => NotificationPopoverStrings {
            delete_all: "刪除所有通知",
            sign_in_title: "登入以繼續",
            sign_in: "登入",
            description: "此處將通知您有關@提及和工作區邀請。",
        },
        Locale::Ja => NotificationPopoverStrings {
            delete_all: "すべての通知を削除",
            sign_in_title: "続行するにはログインしてください",
            sign_in: "ログイン",
            description: "ここで@メンションとワークスペースの招待を通知します。",
        },
        Locale::Ko => NotificationPopoverStrings {
            delete_all: "모든 알림 삭제",
            sign_in_title: "계속하려면 로그인하세요",
            sign_in: "로그인",
            description: "@멘션과 워크스페이스 초대에 대한 알림을 여기서 받게 됩니다.",
        },
        Locale::De => NotificationPopoverStrings {
            delete_all: "Alle Benachrichtigungen löschen",
            sign_in_title: "Einloggen, um fortzufahren",
            sign_in: "Einloggen",
            description: "Du wirst hier über @Erwähnungen und Einladungen zum Workspace benachrichtigt.",
        },
        Locale::Fr => NotificationPopoverStrings {
            delete_all: "Supprimer toutes les notifications",
            sign_in_title: "Connectez-vous pour continuer",
            sign_in: "Se connecter",
            description: "Vous serez notifié ici pour les @mentions et les invitations à l'espace de travail.",
        },
        Locale::Es => NotificationPopoverStrings {
            delete_all: "Eliminar todas las notificaciones",
            sign_in_title: "Inicia sesión para continuar",
            sign_in: "Iniciar sesión",
            description: "Recibirá notificaciones aquí para @menciones e invitaciones al espacio de trabajo.",
        },
        Locale::PtBr => NotificationPopoverStrings {
            delete_all: "Excluir todas as notificações",
            sign_in_title: "Faça login para continuar",
            sign_in: "Entrar",
            description: "Você será notificado aqui para @menções e convites para espaço de trabalho.",
        },
        Locale::Ru => NotificationPopoverStrings {
            delete_all: "Удалить все уведомления",
            sign_in_title: "Войдите в систему, чтобы продолжить",
            sign_in: "Войти",
            description: "Здесь вы получите уведомления о @упоминаниях и приглашениях в рабочую область.",
        },
        Locale::Pl => NotificationPopoverStrings {
            delete_all: "Usuń wszystkie powiadomienia",
            sign_in_title: "Zaloguj się, aby kontynuować",
            sign_in: "Zaloguj się",
            description: "Tutaj będziesz powiadamiany o @wzmiankach i zaproszeniach do przestrzeni roboczej.",
        },
        Locale::Uk => NotificationPopoverStrings {
            delete_all: "Видалити всі повідомлення",
            sign_in_title: "Увійдіть, щоб продовжити",
            sign_in: "Увійти",
            description: "Тут ви отримаєте сповіщення про згадки @ і запрошення до робочих просторів.",
        },
        Locale::It => NotificationPopoverStrings {
            delete_all: "Elimina tutte le notifiche",
            sign_in_title: "Accedi per continuare",
            sign_in: "Accedi",
            description: "Sarai avvisato qui per @menzioni e inviti allo spazio di lavoro.",
        },
        Locale::Ca => NotificationPopoverStrings {
            delete_all: "Suprimir totes les notificacions",
            sign_in_title: "Inicia sessió per continuar",
            sign_in: "Inicia sessió",
            description: "Rebràs notificacions aquí per a @esmentades i invitacions a l'espai de treball.",
        },
        Locale::Da => NotificationPopoverStrings {
            delete_all: "Delete all notifications",
            sign_in_title: "Sign in to continue",
            sign_in: "Sign in",
            description: "You'll be notified here for @mentions and workspace invites.",
        },
        Locale::NbNo => NotificationPopoverStrings {
            delete_all: "Slett alle varsler",
            sign_in_title: "Logg inn for å fortsette",
            sign_in: "Logg inn",
            description: "Du vil bli varslet her om @omtaler og invitasjoner til arbeidsområder.",
        },
        Locale::SvSe => NotificationPopoverStrings {
            delete_all: "Radera alla notifikationer",
            sign_in_title: "Logga in för att fortsätta",
            sign_in: "Logga in",
            description: "Du kommer att få aviseringar här för @omnämnanden och arbetsutrymmesinbjudningar.",
        },
        Locale::Ar => NotificationPopoverStrings {
            delete_all: "حذف جميع الإشعارات",
            sign_in_title: "تسجيل الدخول للمتابعة",
            sign_in: "تسجيل الدخول",
            description: "سيتم إشعارك هنا بشأن الإشارات @ ودعوات مساحة العمل.",
        },
        Locale::Fa => NotificationPopoverStrings {
            delete_all: "حذف تمام اعلان‌ها",
            sign_in_title: "برای ادامه وارد شوید",
            sign_in: "ورود",
            description: "شما اینجا برای @ذکرها و دعوت‌های ورک‌اسپیس مطلع خواهید شد.",
        },
        Locale::Tr => NotificationPopoverStrings {
            delete_all: "Tüm bildirimleri sil",
            sign_in_title: "Devam etmek için oturum açın",
            sign_in: "Oturum aç",
            description: "@Bahsetmeler ve çalışma alanı davetleri için burada bilgilendirileceksiniz.",
        },
        Locale::Hi => NotificationPopoverStrings {
            delete_all: "Delete all notifications",
            sign_in_title: "Sign in to continue",
            sign_in: "Sign in",
            description: "You'll be notified here for @mentions and workspace invites.",
        },
        Locale::Kk => NotificationPopoverStrings {
            delete_all: "Барлық хабарландыруларды жой",
            sign_in_title: "Жалғастыру үшін жүйеге кір",
            sign_in: "Кір",
            description: "Мұнда @аталулар мен жұмыс кеңістігіне шақырулар туралы хабарландырулар аласың.",
        },
        Locale::Ur => NotificationPopoverStrings {
            delete_all: "تمام اطلاعات کو حذف کریں۔",
            sign_in_title: "جاری رکھنے کے لیے سائن ان کریں۔",
            sign_in: "سائن ان کریں۔",
            description: "آپ کو @ ذکر اور ورک اسپیس کی دعوتوں کے لیے یہاں مطلع کیا جائے گا۔",
        },
    }
}

pub(crate) struct ImportDialogStrings {
    pub(crate) title: &'static str,
    pub(crate) markdown: &'static str,
    pub(crate) html: &'static str,
    pub(crate) snapshot: &'static str,
}

pub(crate) fn import_dialog(language: &str) -> ImportDialogStrings {
    match Locale::parse(language) {
        Locale::En => ImportDialogStrings {
            title: "Import",
            markdown: "Markdown files (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        },
        Locale::ZhHans => ImportDialogStrings {
            title: "导入",
            markdown: "Markdown 文件 (.md)",
            html: "HTML",
            snapshot: "快照",
        },
        Locale::ZhHant => ImportDialogStrings {
            title: "匯入",
            markdown: "Markdown 文件 (.md)",
            html: "HTML 檔案",
            snapshot: "快照",
        },
        Locale::Ja => ImportDialogStrings {
            title: "インポート",
            markdown: "Markdown ファイル (.md)",
            html: "HTML",
            snapshot: "スナップショット",
        },
        Locale::Ko => ImportDialogStrings {
            title: "가져오기",
            markdown: "Markdown 파일 (.md)",
            html: "HTML",
            snapshot: "스냅샷",
        },
        Locale::De => ImportDialogStrings {
            title: "Importieren",
            markdown: "Markdown-Dateien (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        },
        Locale::Fr => ImportDialogStrings {
            title: "Importer",
            markdown: "Fichiers Markdown (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        },
        Locale::Es => ImportDialogStrings {
            title: "Importar",
            markdown: "Archivos Markdown (.md)",
            html: "HTML",
            snapshot: "Instantánea",
        },
        Locale::PtBr => ImportDialogStrings {
            title: "Importar",
            markdown: "Arquivos Markdown (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        },
        Locale::Ru => ImportDialogStrings {
            title: "Импортировать",
            markdown: "Файлы Markdown (.md)",
            html: "HTML",
            snapshot: "Снимок",
        },
        Locale::Pl => ImportDialogStrings {
            title: "Importuj",
            markdown: "Pliki Markdown (.md)",
            html: "HTML",
            snapshot: "Migawka",
        },
        Locale::Uk => ImportDialogStrings {
            title: "Імпортувати",
            markdown: "Markdown файли (.md)",
            html: "HTML",
            snapshot: "Знімок",
        },
        Locale::It => ImportDialogStrings {
            title: "importa",
            markdown: "File Markdown (.md)",
            html: "HTML",
            snapshot: "Istantanea",
        },
        Locale::Ca => ImportDialogStrings {
            title: "Importa",
            markdown: "Fitxers Markdown (.md)",
            html: "HTML",
            snapshot: "Instantània",
        },
        Locale::Da => ImportDialogStrings {
            title: "Importer",
            markdown: "Markdown files (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        },
        Locale::NbNo => ImportDialogStrings {
            title: "Importéring",
            markdown: "Markdown-filer (.md)",
            html: "HTML",
            snapshot: "Øyeblikksbilde",
        },
        Locale::SvSe => ImportDialogStrings {
            title: "Importera",
            markdown: "Markdown-filer (.md)",
            html: "HTML",
            snapshot: "Ögonblicksbild",
        },
        Locale::Ar => ImportDialogStrings {
            title: "استيراد",
            markdown: "ملفات Markdown (.md)",
            html: "لغة ترميز النص التشعبي",
            snapshot: "لقطة",
        },
        Locale::Fa => ImportDialogStrings {
            title: "وارد کردن",
            markdown: "فایل‌های Markdown (.md)",
            html: "HTML",
            snapshot: "عکس فوری",
        },
        Locale::Tr => ImportDialogStrings {
            title: "İçe aktar",
            markdown: "Markdown dosyaları (.md)",
            html: "HTML",
            snapshot: "Anlık Görüntü",
        },
        Locale::Hi => ImportDialogStrings {
            title: "Import",
            markdown: "Markdown files (.md)",
            html: "HTML",
            snapshot: "Snapshot",
        },
        Locale::Kk => ImportDialogStrings {
            title: "Импортта",
            markdown: "Markdown файлдары (.md)",
            html: "HTML",
            snapshot: "Снапшот",
        },
        Locale::Ur => ImportDialogStrings {
            title: "درآمد کریں۔",
            markdown: "مارک ڈاؤن فائلز (.md)",
            html: "ایچ ٹی ایم ایل",
            snapshot: "سنیپ شاٹ",
        },
    }
}

pub(crate) struct HistoryTimelineStrings {
    pub(crate) title: &'static str,
    pub(crate) back: &'static str,
    pub(crate) restore: &'static str,
}

pub(crate) fn history_timeline(language: &str) -> HistoryTimelineStrings {
    match Locale::parse(language) {
        Locale::En => HistoryTimelineStrings {
            title: "Version history",
            back: "Back to doc",
            restore: "Restore current version",
        },
        Locale::ZhHans => HistoryTimelineStrings {
            title: "历史版本",
            back: "返回文档",
            restore: "恢复当前版本",
        },
        Locale::ZhHant => HistoryTimelineStrings {
            title: "歷史版本",
            back: "返回文件",
            restore: "恢復當前版本",
        },
        Locale::Ja => HistoryTimelineStrings {
            title: "バージョン履歴",
            back: "ドキュメントへ戻る",
            restore: "現在のバージョンを復元",
        },
        Locale::Ko => HistoryTimelineStrings {
            title: "버전 히스토리",
            back: "문서로 돌아가기",
            restore: "현재 버전 복원",
        },
        Locale::De => HistoryTimelineStrings {
            title: "Versionsverlauf",
            back: "Zurück zur Seite",
            restore: "Aktuelle Version wiederherstellen",
        },
        Locale::Fr => HistoryTimelineStrings {
            title: "Historique des versions",
            back: "Retour au document",
            restore: "Restaurer la version actuelle",
        },
        Locale::Es => HistoryTimelineStrings {
            title: "Historial de versiones",
            back: "Volver al documento",
            restore: "Restaurar la versión actual",
        },
        Locale::PtBr => HistoryTimelineStrings {
            title: "Histórico de versões",
            back: "Voltar para a página",
            restore: "Restaurar versão atual",
        },
        Locale::Ru => HistoryTimelineStrings {
            title: "История версий",
            back: "Вернуться к документу",
            restore: "Восстановить текущую версию",
        },
        Locale::Pl => HistoryTimelineStrings {
            title: "Historia wersji",
            back: "Wróć do dokumentu",
            restore: "Przywróć bieżącą wersję",
        },
        Locale::Uk => HistoryTimelineStrings {
            title: "Історія версій",
            back: "Повернутися до документа",
            restore: "Відновити поточну версію",
        },
        Locale::It => HistoryTimelineStrings {
            title: "Cronologia delle versioni",
            back: "Torna al documento",
            restore: "Ripristina versione corrente",
        },
        Locale::Ca => HistoryTimelineStrings {
            title: "Historial de versions",
            back: "Torna al document",
            restore: "Restaura la versió actual",
        },
        Locale::Da => HistoryTimelineStrings {
            title: "Version history",
            back: "Back to doc",
            restore: "Restore current version",
        },
        Locale::NbNo => HistoryTimelineStrings {
            title: "Versjonslogg",
            back: "Back to doc",
            restore: "Restore current version",
        },
        Locale::SvSe => HistoryTimelineStrings {
            title: "Versionshistorik",
            back: "Tillbaka till dokument",
            restore: "Återställ nuvarande version",
        },
        Locale::Ar => HistoryTimelineStrings {
            title: "سجل الإصدارات",
            back: "العودة إلى المستند",
            restore: "استعادة النسخة الحالية",
        },
        Locale::Fa => HistoryTimelineStrings {
            title: "تاریخچه نسخه",
            back: "بازگشت به سند",
            restore: "بازگردانی نسخه فعلی",
        },
        Locale::Tr => HistoryTimelineStrings {
            title: "Sürüm geçmişi",
            back: "Dokümana geri dön",
            restore: "Geçerli sürümü geri yükle",
        },
        Locale::Hi => HistoryTimelineStrings {
            title: "Version history",
            back: "Back to doc",
            restore: "Restore current version",
        },
        Locale::Kk => HistoryTimelineStrings {
            title: "Нұсқалар тарихы",
            back: "Құжатқа орал",
            restore: "Ағымдағы нұсқаны қалпына келтір",
        },
        Locale::Ur => HistoryTimelineStrings {
            title: "ورژن کی تاریخ",
            back: "واپس دستاویز پر",
            restore: "موجودہ ورژن کو بحال کریں۔",
        },
    }
}
