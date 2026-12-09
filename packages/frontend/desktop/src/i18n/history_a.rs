//! Static document history translation tables (English, CJK, Western & Eastern European).

use super::{compact_pool, history::HistoryStrings};

pub(super) static EN: HistoryStrings = HistoryStrings {
    unnamed: "unnamed",
    loading: "Loading...",
    loading_list: "Loading version history...",
    loading_snapshot: "Loading version snapshot...",
    empty_list: "No historical versions recorded yet.",
    restore_prompt: "Restore this version? Your current page state will be archived first.",
    confirm_restore: "Confirm restore",
    restoring: "Restoring...",
};

pub(super) const ZH_HANS: &str = compact_pool!(HistoryStrings {
    unnamed: "未命名",
    loading: "加载中...",
    loading_list: "正在加载历史版本...",
    loading_snapshot: "正在加载版本快照...",
    empty_list: "暂无历史版本记录。",
    restore_prompt: "确定恢复此版本？当前页面状态会先被归档。",
    confirm_restore: "确认恢复",
    restoring: "正在恢复...",
});

pub(super) const ZH_HANT: &str = compact_pool!(HistoryStrings {
    unnamed: "未命名",
    loading: "載入中⋯⋯",
    loading_list: "正在載入歷史版本⋯⋯",
    loading_snapshot: "正在載入版本快照⋯⋯",
    empty_list: "尚無歷史版本記錄。",
    restore_prompt: "確定恢復此版本？目前頁面狀態將先被歸檔。",
    confirm_restore: "確認恢復",
    restoring: "正在恢復⋯⋯",
});

pub(super) const JA: &str = compact_pool!(HistoryStrings {
    unnamed: "無名",
    loading: "読み込み中...",
    loading_list: "バージョン履歴を読み込み中...",
    loading_snapshot: "バージョンスナップショットを読み込み中...",
    empty_list: "履歴バージョンはまだ記録されていません。",
    restore_prompt: "このバージョンを復元しますか？現在のページ状態は先にアーカイブされます。",
    confirm_restore: "復元を確認",
    restoring: "復元中...",
});

pub(super) const KO: &str = compact_pool!(HistoryStrings {
    unnamed: "이름 없음",
    loading: "로딩 중...",
    loading_list: "버전 기록 불러오는 중...",
    loading_snapshot: "버전 스냅샷 불러오는 중...",
    empty_list: "아직 기록된 이전 버전이 없습니다.",
    restore_prompt: "이 버전을 복원할까요? 현재 페이지 상태가 먼저 보관됩니다.",
    confirm_restore: "복원 확인",
    restoring: "복원 중...",
});

pub(super) const DE: &str = compact_pool!(HistoryStrings {
    unnamed: "unbenannt",
    loading: "Lade...",
    loading_list: "Versionsverlauf wird geladen...",
    loading_snapshot: "Versions-Snapshot wird geladen...",
    empty_list: "Noch keine historischen Versionen aufgezeichnet.",
    restore_prompt: "Diese Version wiederherstellen? Dein aktueller Seitenstand wird zuerst archiviert.",
    confirm_restore: "Wiederherstellung bestätigen",
    restoring: "Wird wiederhergestellt...",
});

pub(super) const FR: &str = compact_pool!(HistoryStrings {
    unnamed: "non nommé",
    loading: "Chargement...",
    loading_list: "Chargement de l'historique des versions...",
    loading_snapshot: "Chargement de l'instantané de version...",
    empty_list: "Aucune version historique enregistrée pour le moment.",
    restore_prompt: "Restaurer cette version ? L'état actuel de votre page sera d'abord archivé.",
    confirm_restore: "Confirmer la restauration",
    restoring: "Restauration...",
});

pub(super) const ES: &str = compact_pool!(HistoryStrings {
    unnamed: "sin nombre",
    loading: "Cargando...",
    loading_list: "Cargando historial de versiones...",
    loading_snapshot: "Cargando instantánea de la versión...",
    empty_list: "Todavía no hay versiones históricas registradas.",
    restore_prompt: "¿Restaurar esta versión? El estado actual de tu página se archivará primero.",
    confirm_restore: "Confirmar restauración",
    restoring: "Restaurando...",
});

pub(super) const PT_BR: &str = compact_pool!(HistoryStrings {
    unnamed: "sem nome",
    loading: "Carregando...",
    loading_list: "Carregando histórico de versões...",
    loading_snapshot: "Carregando instantâneo da versão...",
    empty_list: "Nenhuma versão histórica registrada ainda.",
    restore_prompt: "Restaurar esta versão? O estado atual da sua página será arquivado primeiro.",
    confirm_restore: "Confirmar restauração",
    restoring: "Restaurando...",
});

pub(super) const RU: &str = compact_pool!(HistoryStrings {
    unnamed: "безымянный",
    loading: "Загрузка...",
    loading_list: "Загрузка истории версий...",
    loading_snapshot: "Загрузка снимка версии...",
    empty_list: "Исторические версии ещё не записаны.",
    restore_prompt: "Восстановить эту версию? Текущее состояние страницы сначала будет архивировано.",
    confirm_restore: "Подтвердить восстановление",
    restoring: "Восстановление...",
});

pub(super) const PL: &str = compact_pool!(HistoryStrings {
    unnamed: "bez nazwy",
    loading: "Ładowanie...",
    loading_list: "Ładowanie historii wersji...",
    loading_snapshot: "Ładowanie migawki wersji...",
    empty_list: "Nie zapisano jeszcze żadnych wersji historycznych.",
    restore_prompt: "Przywrócić tę wersję? Bieżący stan strony zostanie najpierw zarchiwizowany.",
    confirm_restore: "Potwierdź przywracanie",
    restoring: "Przywracanie...",
});

pub(super) const UK: &str = compact_pool!(HistoryStrings {
    unnamed: "без назви",
    loading: "Завантаження...",
    loading_list: "Завантаження історії версій...",
    loading_snapshot: "Завантаження знімка версії...",
    empty_list: "Історичних версій ще не записано.",
    restore_prompt: "Відновити цю версію? Поточний стан сторінки спочатку буде заархівовано.",
    confirm_restore: "Підтвердити відновлення",
    restoring: "Відновлення...",
});
