//! Web collection actions and confirmation labels delegated to `crate::i18n`.

pub(super) struct Copy {
    pub(super) title: &'static str,
    pub(super) description: &'static str,
    pub(super) cancel: &'static str,
    pub(super) confirm: &'static str,
}

pub(super) fn copy(language: &str) -> Copy {
    let t = crate::i18n::workbench(language);
    Copy {
        title: t.collection_add_doc_title,
        description: t.collection_add_doc_desc,
        cancel: t.cancel,
        confirm: t.confirm,
    }
}
