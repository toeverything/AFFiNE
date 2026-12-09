//! Localized copy for the native `General -> Backup` (archived local workspaces) settings page.
//!
//! Templates mark substituted values with `{n}`, `{date}`, `{name}`, `{reason}`, `{start}`,
//! `{end}`, or `{total}`.

use blocksuite_editor::block_flow::civil_from_days;

use crate::i18n::{Locale, LocaleCache, compact_pool, compact_strings};

const DAY_MS: i64 = 86_400_000;

fn is_path_token(token: &str) -> bool {
    let t =
        token.trim_matches(|c: char| matches!(c, '\'' | '"' | '`' | '(' | ')' | ',' | ';' | ':'));
    let b = t.as_bytes();
    let unix_abs = t.starts_with('/') && t.len() > 1;
    let rel_path = t.contains('/') || t.contains('\\');
    let win_drive =
        b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/');
    unix_abs
        || rel_path
        || win_drive
        || t.starts_with("\\\\")
        || t.starts_with("~/")
        || t.to_ascii_lowercase().contains("deleted-workspaces")
}

fn looks_like_host_path(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "deleted-workspaces",
        "/users/",
        "/home/",
        "/var/",
        "/tmp/",
        "/private/",
        "/library/",
        "\\users\\",
        "appdata\\",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
        || text.split_whitespace().any(is_path_token)
}

compact_strings! {
    /// Localized strings for the archived workspaces backup page in one display language.
    #[derive(Clone, Copy)]
    pub(crate) struct BackupStrings {
        pub nav_backup: str,
        pub title: str,
        pub subtitle: str,
        pub section_title: str,
        pub empty: str,
        pub restoring: str,
        pub delete: str,
        pub deleting: str,
        pub deleted_on: str,
        pub loading: str,
        pub retry: str,
        pub previous: str,
        pub next: str,
        pub page_range: str,
        pub delete_title: str,
        pub delete_warning: str,
        pub confirm: str,
        pub list_failed: str,
        pub restore_failed: str,
        pub delete_failed: str,
        pub archive_failed: str,
        pub restored_notice: str,
        pub deleted_notice: str,
        pub untitled: str,
    }
}

pub(crate) const EN: BackupStrings = BackupStrings {
    nav_backup: "Backup",
    title: "Archived workspaces",
    subtitle: "Manage archived local workspace files. Restore a workspace or delete it permanently.",
    section_title: "Archived local workspaces",
    empty: "No archived workspace files found",
    restoring: "Restoring…",
    delete: "Delete",
    deleting: "Deleting…",
    deleted_on: "Deleted on {date}",
    loading: "Loading archived workspaces…",
    retry: "Retry",
    previous: "Previous",
    next: "Next",
    page_range: "{start}–{end} of {total}",
    delete_title: "Delete archived workspace",
    delete_warning: "Are you sure you want to permanently delete “{name}”? This action cannot be undone.",
    confirm: "Confirm",
    list_failed: "Could not load archived workspaces. {reason}",
    restore_failed: "Could not restore workspace. {reason}",
    delete_failed: "Could not delete archived workspace. {reason}",
    archive_failed: "Could not archive workspace before deleting. {reason}",
    restored_notice: "Restored “{name}” to your local workspaces.",
    deleted_notice: "Permanently deleted “{name}”.",
    untitled: "Untitled Workspace",
};

const ZH_HANS: &str = compact_pool!(BackupStrings {
    nav_backup: "备份",
    title: "归档工作区",
    subtitle: "管理已归档的本地工作区文件，可恢复到工作区列表或永久删除。",
    section_title: "已归档的本地工作区",
    empty: "未找到已归档的工作区文件",
    restoring: "正在恢复…",
    delete: "删除",
    deleting: "正在删除…",
    deleted_on: "删除于 {date}",
    loading: "正在加载已归档工作区…",
    retry: "重试",
    previous: "上一页",
    next: "下一页",
    page_range: "第 {start}–{end} 项，共 {total} 项",
    delete_title: "删除已归档工作区",
    delete_warning: "确定要永久删除“{name}”吗？此操作无法撤销。",
    confirm: "确认",
    list_failed: "无法加载已归档工作区。{reason}",
    restore_failed: "无法恢复工作区。{reason}",
    delete_failed: "无法删除已归档工作区。{reason}",
    archive_failed: "删除前归档工作区失败。{reason}",
    restored_notice: "已将“{name}”恢复到本地工作区。",
    deleted_notice: "已永久删除“{name}”。",
    untitled: "无标题工作区",
});

const ZH_HANT: &str = compact_pool!(BackupStrings {
    nav_backup: "備份",
    title: "歸檔工作區",
    subtitle: "管理已歸檔的本機工作區檔案，可還原至工作區列表或永久刪除。",
    section_title: "已歸檔的本機工作區",
    empty: "未找到已歸檔的工作區檔案",
    restoring: "正在還原…",
    delete: "刪除",
    deleting: "正在刪除…",
    deleted_on: "刪除於 {date}",
    loading: "正在載入已歸檔工作區…",
    retry: "重試",
    previous: "上一頁",
    next: "下一頁",
    page_range: "第 {start}–{end} 項，共 {total} 項",
    delete_title: "刪除已歸檔工作區",
    delete_warning: "確定要永久刪除「{name}」嗎？此操作無法撤銷。",
    confirm: "確認",
    list_failed: "無法載入已歸檔工作區。{reason}",
    restore_failed: "無法還原工作區。{reason}",
    delete_failed: "無法刪除已歸檔工作區。{reason}",
    archive_failed: "刪除前歸檔工作區失敗。{reason}",
    restored_notice: "已將「{name}」還原至本機工作區。",
    deleted_notice: "已永久刪除「{name}」。",
    untitled: "無標題工作區",
});

const JA: &str = compact_pool!(BackupStrings {
    nav_backup: "バックアップ",
    title: "アーカイブされたワークスペース",
    subtitle: "アーカイブされたローカルワークスペースファイルを管理します。復元または完全削除できます。",
    section_title: "アーカイブ済みローカルワークスペース",
    empty: "アーカイブされたワークスペースファイルは見つかりませんでした",
    restoring: "復元中…",
    delete: "削除",
    deleting: "削除中…",
    deleted_on: "{date} に削除",
    loading: "アーカイブされたワークスペースを読み込み中…",
    retry: "再試行",
    previous: "前へ",
    next: "次へ",
    page_range: "{start}–{end} / {total}",
    delete_title: "アーカイブされたワークスペースを削除",
    delete_warning: "「{name}」を完全に削除してもよろしいですか？この操作は元に戻せません。",
    confirm: "確認",
    list_failed: "アーカイブされたワークスペースを読み込めませんでした。{reason}",
    restore_failed: "ワークスペースを復元できませんでした。{reason}",
    delete_failed: "アーカイブされたワークスペースを削除できませんでした。{reason}",
    archive_failed: "削除前にワークスペースをアーカイブできませんでした。{reason}",
    restored_notice: "「{name}」をローカルワークスペースに復元しました。",
    deleted_notice: "「{name}」を完全に削除しました。",
    untitled: "無題のワークスペース",
});

const KO: &str = compact_pool!(BackupStrings {
    nav_backup: "백업",
    title: "보관된 워크스페이스",
    subtitle: "보관된 로컬 워크스페이스 파일을 관리합니다. 복원하거나 영구 삭제할 수 있습니다.",
    section_title: "보관된 로컬 워크스페이스",
    empty: "보관된 워크스페이스 파일이 없습니다",
    restoring: "복원 중…",
    delete: "삭제",
    deleting: "삭제 중…",
    deleted_on: "{date}에 삭제됨",
    loading: "보관된 워크스페이스를 불러오는 중…",
    retry: "다시 시도",
    previous: "이전",
    next: "다음",
    page_range: "{start}–{end} / {total}",
    delete_title: "보관된 워크스페이스 삭제",
    delete_warning: "“{name}”을(를) 영구적으로 삭제하시겠습니까? 이 작업은 취소할 수 없습니다.",
    confirm: "확인",
    list_failed: "보관된 워크스페이스를 불러오지 못했습니다. {reason}",
    restore_failed: "워크스페이스를 복원하지 못했습니다. {reason}",
    delete_failed: "보관된 워크스페이스를 삭제하지 못했습니다. {reason}",
    archive_failed: "삭제 전에 워크스페이스를 보관하지 못했습니다. {reason}",
    restored_notice: "“{name}”을(를) 로컬 워크스페이스로 복원했습니다.",
    deleted_notice: "“{name}”을(를) 영구 삭제했습니다.",
    untitled: "제목 없는 워크스페이스",
});

const FR: &str = compact_pool!(BackupStrings {
    nav_backup: "Sauvegarde",
    title: "Espaces de travail archivés",
    subtitle: "Gérez les fichiers d’espaces de travail locaux archivés. Restaurez-les ou supprimez-les définitivement.",
    section_title: "Espaces de travail locaux archivés",
    empty: "Aucun fichier d’espace de travail archivé trouvé",
    restoring: "Restauration…",
    delete: "Supprimer",
    deleting: "Suppression…",
    deleted_on: "Supprimé le {date}",
    loading: "Chargement des espaces archivés…",
    retry: "Réessayer",
    previous: "Précédent",
    next: "Suivant",
    page_range: "{start}–{end} sur {total}",
    delete_title: "Supprimer l’espace de travail archivé",
    delete_warning: "Voulez-vous vraiment supprimer définitivement « {name} » ? Cette action ne peut pas être annulée.",
    confirm: "Confirmer",
    list_failed: "Impossible de charger les espaces archivés. {reason}",
    restore_failed: "Impossible de restaurer l’espace de travail. {reason}",
    delete_failed: "Impossible de supprimer l’espace archivé. {reason}",
    archive_failed: "Impossible d’archiver l’espace de travail avant sa suppression. {reason}",
    restored_notice: "« {name} » restauré dans vos espaces locaux.",
    deleted_notice: "« {name} » supprimé définitivement.",
    untitled: "Espace sans titre",
});

const DE: &str = compact_pool!(BackupStrings {
    nav_backup: "Sicherung",
    title: "Archivierte Workspaces",
    subtitle: "Verwalte archivierte lokale Workspace-Dateien. Stelle einen Workspace wieder her oder lösche ihn dauerhaft.",
    section_title: "Archivierte lokale Workspaces",
    empty: "Keine archivierten Workspace-Dateien gefunden",
    restoring: "Wird wiederhergestellt…",
    delete: "Löschen",
    deleting: "Wird gelöscht…",
    deleted_on: "Gelöscht am {date}",
    loading: "Archivierte Workspaces werden geladen…",
    retry: "Erneut versuchen",
    previous: "Zurück",
    next: "Weiter",
    page_range: "{start}–{end} von {total}",
    delete_title: "Archivierten Workspace löschen",
    delete_warning: "Möchtest du „{name}“ wirklich dauerhaft löschen? Diese Aktion kann nicht rückgängig gemacht werden.",
    confirm: "Bestätigen",
    list_failed: "Archivierte Workspaces konnten nicht geladen werden. {reason}",
    restore_failed: "Workspace konnte nicht wiederhergestellt werden. {reason}",
    delete_failed: "Archivierter Workspace konnte nicht gelöscht werden. {reason}",
    archive_failed: "Workspace konnte vor dem Löschen nicht archiviert werden. {reason}",
    restored_notice: "„{name}“ in lokale Workspaces wiederhergestellt.",
    deleted_notice: "„{name}“ dauerhaft gelöscht.",
    untitled: "Unbenannter Workspace",
});

const ES: &str = compact_pool!(BackupStrings {
    nav_backup: "Copia de seguridad",
    title: "Espacios de trabajo archivados",
    subtitle: "Gestiona archivos locales de espacios de trabajo archivados. Restáuralos o elimínalos permanentemente.",
    section_title: "Espacios de trabajo locales archivados",
    empty: "No se encontraron archivos de espacio de trabajo archivados",
    restoring: "Restaurando…",
    delete: "Eliminar",
    deleting: "Eliminando…",
    deleted_on: "Eliminado el {date}",
    loading: "Cargando espacios archivados…",
    retry: "Reintentar",
    previous: "Anterior",
    next: "Siguiente",
    page_range: "{start}–{end} de {total}",
    delete_title: "Eliminar espacio de trabajo archivado",
    delete_warning: "¿Seguro que quieres eliminar permanentemente «{name}»? Esta acción no se puede deshacer.",
    confirm: "Confirmar",
    list_failed: "No se pudieron cargar los espacios archivados. {reason}",
    restore_failed: "No se pudo restaurar el espacio de trabajo. {reason}",
    delete_failed: "No se pudo eliminar el espacio archivado. {reason}",
    archive_failed: "No se pudo archivar el espacio de trabajo antes de eliminarlo. {reason}",
    restored_notice: "Se restauró «{name}» a tus espacios locales.",
    deleted_notice: "Se eliminó permanentemente «{name}».",
    untitled: "Espacio sin título",
});

const PT_BR: &str = compact_pool!(BackupStrings {
    nav_backup: "Backup",
    title: "Espaços de trabalho arquivados",
    subtitle: "Gerencie arquivos locais de espaços de trabalho arquivados. Restaure ou exclua permanentemente.",
    section_title: "Espaços de trabalho locais arquivados",
    empty: "Nenhum arquivo de espaço de trabalho arquivado encontrado",
    restoring: "Restaurando…",
    delete: "Excluir",
    deleting: "Excluindo…",
    deleted_on: "Excluído em {date}",
    loading: "Carregando espaços arquivados…",
    retry: "Tentar novamente",
    previous: "Anterior",
    next: "Próxima",
    page_range: "{start}–{end} de {total}",
    delete_title: "Excluir espaço de trabalho arquivado",
    delete_warning: "Tem certeza de que deseja excluir permanentemente “{name}”? Esta ação não pode ser desfeita.",
    confirm: "Confirmar",
    list_failed: "Não foi possível carregar os espaços arquivados. {reason}",
    restore_failed: "Não foi possível restaurar o espaço de trabalho. {reason}",
    delete_failed: "Não foi possível excluir o espaço arquivado. {reason}",
    archive_failed: "Não foi possível arquivar o espaço de trabalho antes de excluir. {reason}",
    restored_notice: "“{name}” restaurado para seus espaços locais.",
    deleted_notice: "“{name}” excluído permanentemente.",
    untitled: "Espaço sem título",
});

/// Return the backup copy table for `language_code`, falling back to English.
pub(crate) fn backup_strings(language_code: &str) -> &'static BackupStrings {
    static TABLES: LocaleCache<BackupStrings> = LocaleCache::new();
    TABLES.get(
        Locale::parse(language_code),
        &EN,
        backup_strings_pool,
        BackupStrings::decode,
    )
}

fn backup_strings_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::ZhHans => ZH_HANS,
        Locale::ZhHant => ZH_HANT,
        Locale::Ja => JA,
        Locale::Ko => KO,
        Locale::Fr => FR,
        Locale::De => DE,
        Locale::Es => ES,
        Locale::PtBr => PT_BR,
        _ => return None,
    })
}

pub(crate) fn enable_local_workspace(locale: Locale) -> &'static str {
    match locale {
        Locale::En => "Enable local workspace",
        Locale::ZhHans => "启用本地工作区",
        Locale::ZhHant => "啟用本機工作區",
        Locale::Ja => "ローカルワークスペースを有効化",
        Locale::Ko => "로컬 워크스페이스 활성화",
        Locale::De => "Lokalen Workspace aktivieren",
        Locale::Fr => "Activer l'espace de travail local",
        Locale::Es => "Habilitar espacio de trabajo local",
        Locale::PtBr => "Ativar espaço de trabalho local",
        Locale::Ru => "Включить локальное рабочее пространство",
        Locale::Pl => "Włącz lokalną przestrzeń roboczą",
        Locale::Uk => "Увімкнути локальний робочий простір",
        Locale::It => "Abilita spazio di lavoro locale",
        Locale::Ca => "Habilitar espai de treball local",
        Locale::Da => "Aktivér lokalt arbejdsområde",
        Locale::NbNo => "Aktiver lokalt arbeidsområde",
        Locale::SvSe => "Aktivera lokal arbetsyta",
        Locale::Ar => "تمكين مساحة العمل المحلية",
        Locale::Fa => "فعال‌سازی فضای کاری محلی",
        Locale::Tr => "Yerel çalışma alanını etkinleştir",
        Locale::Hi => "स्थानीय कार्यक्षेत्र सक्षम करें",
        Locale::Kk => "Жергілікті жұмыс кеңістігін қос",
        Locale::Ur => "مقامی ورک اسپیس کو فعال کریں۔",
    }
}

impl BackupStrings {
    /// Format an archive UTC timestamp (in milliseconds) as local `YYYY-MM-DD HH:MM`
    /// using an explicit UTC offset in minutes.
    pub(crate) fn format_archived_at_with_offset(ms: i64, offset_minutes: i32) -> String {
        let local_ms = ms.saturating_add(i64::from(offset_minutes) * 60_000);
        let days = local_ms.div_euclid(DAY_MS);
        let total_minutes = local_ms.rem_euclid(DAY_MS) / 60_000;
        let (y, m, d) = civil_from_days(days);
        format!(
            "{y:04}-{m:02}-{d:02} {:02}:{:02}",
            total_minutes / 60,
            total_minutes % 60
        )
    }

    /// Strip host filesystem paths and raw `(os error N)` suffixes from archive error messages
    /// before displaying them in the settings UI.
    pub(crate) fn sanitize_error(raw: &str) -> String {
        let first = raw
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("");
        let segs: Vec<&str> = first.split(": ").collect();
        let candidate = if segs.iter().any(|seg| looks_like_host_path(seg)) {
            segs.iter()
                .rev()
                .find(|seg| !seg.trim().is_empty() && !looks_like_host_path(seg))
                .copied()
                .unwrap_or("")
                .to_owned()
        } else {
            first.to_owned()
        };
        let trimmed = candidate.trim();
        let no_os = trimmed
            .rfind(" (os error ")
            .filter(|_| trimmed.ends_with(')'))
            .map_or(trimmed, |idx| trimmed[..idx].trim_end());
        let clean = no_os
            .trim()
            .trim_matches(|c: char| matches!(c, ':' | '-' | '—' | ';'))
            .trim();
        if clean.is_empty()
            || clean.contains('/')
            || clean.contains('\\')
            || looks_like_host_path(clean)
        {
            "Storage I/O error".to_owned()
        } else {
            clean.to_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{assert_pools, locale_code};

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            BackupStrings::named_texts,
            backup_strings_pool,
            BackupStrings::decode,
            |locale| backup_strings(locale_code(locale)),
            &[],
        );
    }

    #[test]
    fn backup_copy_has_no_html_entities_and_all_nine_languages_localize() {
        let source = include_str!("backup.rs");
        let entities = ["#", "amp;", "lt;", "gt;", "quot;", "apos;"].map(|tail| format!("&{tail}"));
        for entity in &entities {
            assert!(!source.contains(entity.as_str()), "{entity} in backup.rs");
        }
        for code in ["zh-Hans", "zh-Hant", "ja", "ko", "fr", "de", "es", "pt-BR"] {
            let b = backup_strings(code);
            assert!(!std::ptr::eq(b, &EN), "{code} fell back to English");
            for (copy, en) in [
                (b.title, EN.title),
                (b.subtitle, EN.subtitle),
                (b.empty, EN.empty),
                (b.delete_title, EN.delete_title),
                (b.delete_warning, EN.delete_warning),
                (b.confirm, EN.confirm),
            ] {
                assert_ne!(copy, en, "untranslated backup copy for {code}");
            }
            for (copy, holes) in [
                (b.deleted_on, &["{date}"][..]),
                (b.delete_warning, &["{name}"]),
                (b.list_failed, &["{reason}"]),
                (b.restore_failed, &["{reason}"]),
                (b.delete_failed, &["{reason}"]),
                (b.archive_failed, &["{reason}"]),
                (b.restored_notice, &["{name}"]),
                (b.deleted_notice, &["{name}"]),
                (b.page_range, &["{start}", "{end}", "{total}"]),
            ] {
                for hole in holes {
                    assert!(copy.contains(hole), "{hole} missing in {code}");
                }
            }
        }
    }

    #[test]
    fn archived_timestamp_formats_local_date_and_time_across_day_boundaries() {
        // 2026-12-08 00:00:00 UTC is 1_796_688_000_000 ms.
        const BASE_MS: i64 = 1_796_688_000_000;
        let utc_23_30 = BASE_MS + 23 * 3_600_000 + 30 * 60_000;
        let utc_02_15 = BASE_MS + 2 * 3_600_000 + 15 * 60_000;
        for (ms, offset_min, expected) in [
            (utc_23_30, 0, "2026-12-08 23:30"),
            (utc_23_30, 9 * 60, "2026-12-09 08:30"),
            (utc_23_30, 8 * 60, "2026-12-09 07:30"),
            (utc_02_15, -5 * 60, "2026-12-07 21:15"),
            (utc_02_15, 5 * 60 + 30, "2026-12-08 07:45"),
        ] {
            assert_eq!(
                BackupStrings::format_archived_at_with_offset(ms, offset_min),
                expected,
                "ms={ms} offset={offset_min}"
            );
        }
    }

    #[test]
    fn sanitize_error_strips_host_paths_and_os_error_suffixes() {
        for (raw, expected) in [
            ("disk full", "disk full"),
            (
                "stat /Users/alice/Library/Application Support/AFFiNE/deleted-workspaces/ws-1.affine: Permission denied (os error 13)",
                "Permission denied",
            ),
            (
                "failed to read /home/bob/.local/share/affine/deleted-workspaces/arch-1: No such file or directory (os error 2)",
                "No such file or directory",
            ),
            (
                "open C:\\Users\\lin\\AppData\\Local\\AFFiNE\\deleted-workspaces\\ws.affine: Access is denied",
                "Access is denied",
            ),
            (
                "stat /archive.db: Permission denied (os error 13)",
                "Permission denied",
            ),
            (
                "open /Volumes/Team: 2026/private.db: Permission denied",
                "Permission denied",
            ),
            (
                "/Users/alice/deleted-workspaces/ws-1.affine",
                "Storage I/O error",
            ),
        ] {
            let got = BackupStrings::sanitize_error(raw);
            assert_eq!(got, expected, "raw={raw}");
            assert!(!got.contains("/archive.db") && !got.contains("2026/private.db"));
        }
    }
}
