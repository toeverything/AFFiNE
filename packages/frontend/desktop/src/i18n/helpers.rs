//! Parameterized string formatters and shared label helpers covering all 23 locales.

use super::{Locale, WorkbenchStrings, workbench_for};

pub fn n_selected(locale: Locale, count: usize) -> String {
    match locale {
        Locale::ZhHans => format!("已选择 {count} 篇文档"),
        Locale::ZhHant => format!("{count} 已選擇"),
        Locale::Ja => format!("{count} 件選択されました"),
        Locale::Ko => format!("{count}개 선택됨"),
        Locale::De => format!("{count} ausgewählt"),
        Locale::Fr => format!("{count} sélectionnés"),
        Locale::Es => format!("{count} seleccionado"),
        Locale::PtBr => format!("{count} selecionado(s)"),
        Locale::Ru => format!("{count} выбрано"),
        Locale::Pl => format!("{count} wybrano"),
        Locale::Uk => format!("{count} вибрано"),
        Locale::It => format!("{count} selezionato"),
        Locale::Ca => format!("{count} seleccionat"),
        Locale::Da => format!("{count} valgt"),
        Locale::NbNo => format!("{count} valgt"),
        Locale::SvSe => format!("{count} markerade"),
        Locale::Ar => format!("{count} محدد"),
        Locale::Fa => format!("{count} انتخاب شده"),
        Locale::Tr => format!("{count} seçildi"),
        Locale::Hi => format!("{count} चुने गए"),
        Locale::Kk => format!("{count} таңдалды"),
        Locale::Ur => format!("{count} کو منتخب کیا گیا۔"),
        Locale::En => format!("{count} selected"),
    }
}

pub fn created_date(locale: Locale, date: &str) -> String {
    match locale {
        Locale::ZhHans => format!("创建于 {date}"),
        Locale::ZhHant => format!("建立於 {date}"),
        Locale::Ja => format!("作成日 {date}"),
        Locale::Ko => format!("생성일 {date}"),
        Locale::De => format!("Erstellt {date}"),
        Locale::Fr => format!("Créé {date}"),
        Locale::Es => format!("Creado {date}"),
        Locale::PtBr => format!("Criado {date}"),
        Locale::Ru => format!("Создано {date}"),
        Locale::Pl => format!("Utworzono {date}"),
        Locale::Uk => format!("Створено {date}"),
        Locale::It => format!("Creato {date}"),
        Locale::Ca => format!("Creat {date}"),
        Locale::Da => format!("Oprettet {date}"),
        Locale::NbNo => format!("Opprettet {date}"),
        Locale::SvSe => format!("Skapad {date}"),
        Locale::Ar => format!("تم الإنشاء {date}"),
        Locale::Fa => format!("ایجاد شده {date}"),
        Locale::Tr => format!("Oluşturuldu {date}"),
        Locale::Hi => format!("बनाया गया {date}"),
        Locale::Kk => format!("Жасалды {date}"),
        Locale::Ur => format!("بنایا گیا {date}"),
        Locale::En => format!("Created {date}"),
    }
}

pub fn delete_docs_title(locale: Locale, count: usize) -> String {
    match locale {
        Locale::ZhHans => format!("确认删除 {count} 篇文档吗？"),
        Locale::ZhHant => format!("確認刪除 {count} 份文件嗎？"),
        Locale::Ja => format!("{count} 件のドキュメントを削除しますか？"),
        Locale::Ko => format!("{count}개 문서를 삭제하시겠습니까?"),
        Locale::De => format!("{count} Dokumente löschen?"),
        Locale::Fr => format!("Supprimer {count} documents ?"),
        Locale::Es => format!("¿Eliminar {count} documentos?"),
        Locale::PtBr => format!("Excluir {count} documentos?"),
        Locale::Ru => format!("Удалить документы ({count})?"),
        Locale::Pl => format!("Usunąć {count} dokumentów?"),
        Locale::Uk => format!("Видалити {count} документ?"),
        Locale::It => format!("Eliminare {count} documenti?"),
        Locale::Ca => format!("Vols suprimir {count} documents?"),
        Locale::Da => format!("Slet {count} dokumenter?"),
        Locale::NbNo => format!("Slette {count} dokumenter?"),
        Locale::SvSe => format!("Radera {count} dokument?"),
        Locale::Ar => format!("حذف {count} مستندات؟"),
        Locale::Fa => format!("آیا {count} سند را حذف کنید؟"),
        Locale::Tr => format!("{count} doküman silinsin mi?"),
        Locale::Hi => format!("{count} दस्तावेज़ हटाएं?"),
        Locale::Kk => format!("{count} құжатты жоясың ба?"),
        Locale::Ur => format!("{count} دستاویزات کو حذف کریں؟"),
        Locale::En => format!("Delete {count} docs?"),
    }
}

pub fn delete_doc_desc(locale: Locale, title: &str) -> String {
    match locale {
        Locale::ZhHans => format!("{title} 将被移动到回收站"),
        Locale::ZhHant => format!("{title} 將移至垃圾桶"),
        Locale::Ja => format!("{title} はゴミ箱に移動されます"),
        Locale::Ko => format!("{title} 문서가 휴지통으로 이동됩니다"),
        Locale::De => format!("{title} wird in den Papierkorb verschoben"),
        Locale::Fr => format!("{title} sera déplacé vers la corbeille"),
        Locale::Es => format!("{title} se moverá a la papelera"),
        Locale::PtBr => format!("{title} será movido para a lixeira"),
        Locale::Ru => format!("{title} будет перемещён в корзину"),
        Locale::Pl => format!("{title} zostanie przeniesiony do kosza"),
        Locale::Uk => format!("{title} буде переміщено в кошик"),
        Locale::It => format!("{title} verrà spostato nel cestino"),
        Locale::Ca => format!("{title} es mourà a la paperera"),
        Locale::Da => format!("{title} flyttes til papirkurven"),
        Locale::NbNo => format!("{title} flyttes til papirkurven"),
        Locale::SvSe => format!("{title} kommer att flyttas till papperskorgen"),
        Locale::Ar => format!("{title} سيتم نقله إلى سلة المهملات"),
        Locale::Fa => format!("{title} به سطل زباله منتقل خواهد شد"),
        Locale::Tr => format!("{title} çöp kutusuna taşınacak"),
        Locale::Hi => format!("{title} को ट्रैश में ले जाया जाएगा"),
        Locale::Kk => format!("{title} себетке тасталады"),
        Locale::Ur => format!("{title} کو کوڑے دان میں منتقل کر دیا جائے گا۔"),
        Locale::En => format!("{title} will be moved to trash"),
    }
}

pub fn delete_docs_desc(locale: Locale, count: usize) -> String {
    match locale {
        Locale::ZhHans => format!("{count} 篇文档将移至回收站"),
        Locale::ZhHant => format!("{count} 份文件將移至垃圾桶"),
        Locale::Ja => format!("{count} 件のドキュメントをゴミ箱に移動します"),
        Locale::Ko => format!("{count}개 문서가 휴지통으로 이동됩니다"),
        Locale::De => format!("{count} Dokumente werden in den Papierkorb verschoben"),
        Locale::Fr => format!("{count} documents seront déplacés vers la corbeille"),
        Locale::Es => format!("{count} documentos se moverán a la papelera"),
        Locale::PtBr => format!("{count} documentos serão movidos para a lixeira"),
        Locale::Ru => format!("{count} документов будет перемещено в корзину"),
        Locale::Pl => format!("{count} dokumentów zostanie przeniesionych do kosza"),
        Locale::Uk => format!("{count} документ буде переміщено в кошик"),
        Locale::It => format!("{count} documenti verranno spostati nel cestino"),
        Locale::Ca => format!("{count} documents es mouran a la paperera"),
        Locale::Da => format!("{count} dokumenter flyttes til papirkurven"),
        Locale::NbNo => format!("{count} dokumenter flyttes til papirkurven"),
        Locale::SvSe => format!("{count} dokument kommer att flyttas till papperskorgen"),
        Locale::Ar => format!("{count} مستندات سيتم نقلها إلى سلة المهملات"),
        Locale::Fa => format!("{count} سند به سطل زباله منتقل خواهد شد"),
        Locale::Tr => format!("{count} doküman Çöp Kutusu'na taşınacak"),
        Locale::Hi => format!("{count} दस्तावेज़ ट्रैश में ले जाए जाएंगे"),
        Locale::Kk => format!("{count} құжат себетке тасталады"),
        Locale::Ur => format!(
            "{count} دستاویزات کو کوڑے دان میں منتقل کریں؟ آپ انہیں 30 دن کے اندر کوڑے دان سے واپس لا سکتے ہیں۔"
        ),
        Locale::En => format!("{count} docs will be moved to Trash"),
    }
}

pub fn selected_filtered_counts(locale: Locale, selected: usize, filtered: usize) -> String {
    match locale {
        Locale::En => format!("Selected {selected}, filtered {filtered}"),
        Locale::ZhHans => format!("已选择 {selected}，已过滤 {filtered}"),
        Locale::ZhHant => format!("已選取 {selected}，已篩選 {filtered}"),
        Locale::Ja => format!("選択済み {selected}、フィルター済み {filtered}"),
        Locale::Ko => format!("선택됨 {selected}, 필터됨 {filtered}"),
        Locale::De => format!("Ausgewählt {selected}, gefiltert {filtered}"),
        Locale::Fr => format!("Sélectionnés {selected}, filtrés {filtered}"),
        Locale::Es => format!("Seleccionados {selected}, filtrados {filtered}"),
        Locale::PtBr => format!("Selecionados {selected}, filtrados {filtered}"),
        Locale::Ru => format!("Выбрано: {selected}, отфильтровано: {filtered}"),
        Locale::Pl => format!("Wybrano: {selected}, przefiltrowano: {filtered}"),
        Locale::Uk => format!("Вибрано: {selected}, відфільтровано: {filtered}"),
        Locale::It => format!("Selezionati {selected}, filtrati {filtered}"),
        Locale::Ca => format!("Seleccionats {selected}, filtrats {filtered}"),
        Locale::Da => format!("Valgt {selected}, filtreret {filtered}"),
        Locale::NbNo => format!("Valgt {selected}, filtrert {filtered}"),
        Locale::SvSe => format!("Valda {selected}, filtrerade {filtered}"),
        Locale::Ar => format!("المحدد {selected}، المصفى {filtered}"),
        Locale::Fa => format!("انتخاب‌شده {selected}، فیلترشده {filtered}"),
        Locale::Tr => format!("Seçili {selected}, filtrelenen {filtered}"),
        Locale::Hi => format!("चयनित {selected}, फ़िल्टर {filtered}"),
        Locale::Kk => format!("Таңдалды: {selected}, сүзілді: {filtered}"),
        Locale::Ur => format!("منتخب {selected}، فلٹر {filtered}"),
    }
}

pub fn permanent_delete_desc(locale: Locale, count: usize) -> String {
    if count == 1 {
        match locale {
            Locale::En => "This document will be permanently deleted. This action cannot be undone.".to_owned(),
            Locale::ZhHans => "此文档将被永久删除，此操作无法撤销。".to_owned(),
            Locale::ZhHant => "此文件將被永久刪除，此操作無法復原。".to_owned(),
            Locale::Ja => "このドキュメントは完全に削除されます。この操作は取り消せません。".to_owned(),
            Locale::Ko => "이 문서가 영구적으로 삭제됩니다. 이 작업은 되돌릴 수 없습니다.".to_owned(),
            Locale::De => "Dieses Dokument wird dauerhaft gelöscht. Diese Aktion kann nicht rückgängig gemacht werden.".to_owned(),
            Locale::Fr => "Ce document sera supprimé définitivement. Cette action est irréversible.".to_owned(),
            Locale::Es => "Este documento se eliminará permanentemente. Esta acción no se puede deshacer.".to_owned(),
            Locale::PtBr => "Este documento será excluído permanentemente. Esta ação não pode ser desfeita.".to_owned(),
            Locale::Ru => "Этот документ будет удалён навсегда. Это действие нельзя отменить.".to_owned(),
            Locale::Pl => "Po usunięciu nie można cofnąć tej czynności. Czy potwierdzasz?".to_owned(),
            Locale::Uk => "Після видалення ви не зможете скасувати цю дію. Ви підтверджуєте?".to_owned(),
            Locale::It => "Una volta eliminato, non è possibile annullare quest'azione. Confermi?".to_owned(),
            Locale::Ca => "Un cop esborrat, no podràs refer-ho. Confirmes?".to_owned(),
            Locale::Da => "Når du har slettet, kan du ikke fortryde denne handling. Bekræfter du?".to_owned(),
            Locale::NbNo => "Når dette er slettet, kan du ikke angre handlingen. Bekrefter du?".to_owned(),
            Locale::SvSe => "När du har raderat kan du inte ångra denna åtgärd. Bekräftar du?".to_owned(),
            Locale::Ar => "بمجرد الحذف، لا يمكنك التراجع عن هذا الإجراء. هل تؤكد؟".to_owned(),
            Locale::Fa => "پس از حذف، نمی‌توانید این عمل را لغو کنید. آیا تأیید می‌کنید؟".to_owned(),
            Locale::Tr => "Silindikten sonra bu işlemi geri alamazsınız. Onaylıyor musunuz?".to_owned(),
            Locale::Hi => "स्थायी रूप से हटाने के बाद आप इस कार्रवाई को पूर्ववत नहीं कर सकते। क्या आप पुष्टि करते हैं?".to_owned(),
            Locale::Kk => "Жойылғаннан кейін бұл әрекетті болдырмау мүмкін емес. Растайсың ба?".to_owned(),
            Locale::Ur => "ایک بار حذف ہونے کے بعد، آپ اس کارروائی کو کالعدم نہیں کر سکتے۔ کیا آپ تصدیق کرتے ہیں؟".to_owned(),
        }
    } else {
        match locale {
            Locale::En => format!(
                "These {count} documents will be permanently deleted. This action cannot be undone."
            ),
            Locale::ZhHans => format!("这 {count} 篇文档将被永久删除，此操作无法撤销。"),
            Locale::ZhHant => format!("這 {count} 份文件將被永久刪除，此操作無法復原。"),
            Locale::Ja => format!(
                "これら {count} 件のドキュメントは完全に削除されます。この操作は取り消せません。"
            ),
            Locale::Ko => format!(
                "이 {count}개의 문서가 영구적으로 삭제됩니다. 이 작업은 되돌릴 수 없습니다."
            ),
            Locale::De => format!(
                "Diese {count} Dokumente werden dauerhaft gelöscht. Diese Aktion kann nicht rückgängig gemacht werden."
            ),
            Locale::Fr => format!(
                "Ces {count} documents seront supprimés définitivement. Cette action est irréversible."
            ),
            Locale::Es => format!(
                "Estos {count} documentos se eliminarán permanentemente. Esta acción no se puede deshacer."
            ),
            Locale::PtBr => format!(
                "Estes {count} documentos serão excluídos permanentemente. Esta ação não pode ser desfeita."
            ),
            Locale::Ru => format!(
                "Эти документы ({count}) будут удалены навсегда. Это действие нельзя отменить."
            ),
            Locale::Pl => format!(
                "Te dokumenty ({count}) zostaną trwale usunięte. Tej operacji nie można cofnąć."
            ),
            Locale::Uk => {
                format!("Ці документи ({count}) буде видалено назавжди. Цю дію не можна скасувати.")
            }
            Locale::It => format!(
                "Questi {count} documenti verranno eliminati definitivamente. Non è possibile annullare questa azione."
            ),
            Locale::Ca => format!(
                "Aquests {count} documents se suprimiran permanentment. Aquesta acció no es pot desfer."
            ),
            Locale::Da => format!(
                "Disse {count} dokumenter bliver slettet permanent. Denne handling kan ikke fortrydes."
            ),
            Locale::NbNo => format!(
                "Disse {count} dokumentene slettes permanent. Denne handlingen kan ikke angres."
            ),
            Locale::SvSe => {
                format!("Dessa {count} dokument raderas permanent. Denna åtgärd kan inte ångras.")
            }
            Locale::Ar => {
                format!("سيتم حذف هذه المستندات ({count}) نهائيًا. لا يمكن التراجع عن هذا الإجراء.")
            }
            Locale::Fa => {
                format!("این {count} سند به‌طور دائمی حذف خواهند شد. این عمل قابل بازگشت نیست.")
            }
            Locale::Tr => {
                format!("Bu {count} doküman kalıcı olarak silinecek. Bu işlem geri alınamaz.")
            }
            Locale::Hi => format!(
                "ये {count} दस्तावेज़ स्थायी रूप से हटा दिए जाएंगे। यह कार्रवाई पूर्ववत नहीं की जा सकती।"
            ),
            Locale::Kk => {
                format!("Бұл {count} құжат біржола жойылады. Бұл әрекетті болдырмау мүмкін емес.")
            }
            Locale::Ur => format!(
                "یہ {count} دستاویزات مستقل طور پر حذف ہو جائیں گی۔ اس کارروائی کو کالعدم نہیں کیا جا سکتا۔"
            ),
        }
    }
}

pub fn create_new_doc_as(locale: Locale, query: &str, edgeless: bool) -> String {
    let t = workbench_for(locale);
    let prefix = if edgeless {
        t.create_new_edgeless_prefix
    } else {
        t.create_new_page_prefix
    };
    format!("{prefix}{query}")
}

pub fn qa_state(locale: Locale, active: bool) -> &'static str {
    let t = workbench_for(locale);
    if active {
        t.qs_switch_on
    } else {
        t.qs_switch_off
    }
}

pub fn localize_sidebar_empty(msg: &'static str, t: &'static WorkbenchStrings) -> &'static str {
    match msg {
        "Empty folder" => t.empty_folder,
        "Empty collection" => t.empty_collection,
        "No docs" => t.no_docs,
        "No linked docs" => t.no_linked_docs,
        _ => msg,
    }
}

pub fn tree_menu_label(key: &'static str, t: &'static WorkbenchStrings) -> &'static str {
    match key {
        "Open" => t.open,
        "Edit collection" => t.edit_collection,
        "Add docs" => t.add_docs,
        "View Info" => t.view_info,
        "Open in new tab" => t.open_in_new_tab,
        "Open in split view" => t.open_in_split_view,
        "Remove from favourites" => t.remove_from_favourites,
        "Add to favourites" => t.add_to_favourites,
        "Remove from favorites" => t.remove_from_favorites,
        "Add to favorites" => t.add_to_favorites,
        "Add linked doc" => t.add_linked_doc,
        "Duplicate" => t.duplicate,
        "Rename" => t.rename,
        "Remove from folder" => t.remove_from_folder,
        "Move to trash" => t.move_to_trash,
        "New doc" => t.new_doc,
        "New folder" => t.new_folder,
        "Add tags" => t.add_tags,
        "Add collections" => t.add_collections,
        "Delete folder" => t.delete_folder,
        "Delete" => t.delete,
        _ => key,
    }
}

#[cfg(test)]
mod spelling_tests {
    use super::tree_menu_label;
    use crate::i18n::{EN, workbench};

    #[test]
    fn english_favorite_and_trash_labels_are_us_spelling_consistent() {
        assert_eq!(EN.favorites, "Favorites");
        assert_eq!(EN.add_to_favorites, "Add to favorites");
        assert_eq!(EN.remove_from_favorites, "Remove from favorites");
        assert_eq!(EN.add_to_favourites, "Add to favorites");
        assert_eq!(EN.remove_from_favourites, "Remove from favorites");
        assert_eq!(EN.move_to_trash, "Move to trash");
        for lang in ["en", "da", "hi"] {
            let s = workbench(lang);
            assert_eq!(s.add_to_favourites, "Add to favorites");
            assert_eq!(s.remove_from_favourites, "Remove from favorites");
        }
        assert_eq!(workbench("en").move_to_trash, "Move to trash");
        assert_eq!(tree_menu_label("Add to favorites", &EN), "Add to favorites");
        assert_eq!(
            tree_menu_label("Remove from favorites", &EN),
            "Remove from favorites"
        );
        assert_eq!(tree_menu_label("Move to trash", &EN), "Move to trash");
    }
}
