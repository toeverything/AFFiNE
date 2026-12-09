//! Zero-allocation static 23-locale tables for desktop comments and notifications.

use affine_client::remote::NotificationKind;

use super::{
    Locale, LocaleCache, comments_notifications_a, comments_notifications_b, compact_strings,
};

compact_strings! {
    /// Static translation table for the desktop comments sidebar and notifications inbox.
    pub struct CommentsNotificationsStrings {
        pub filter_all: str,
        pub filter_open: str,
        pub filter_resolved: str,
        pub loading_comments: str,
        pub no_comments: str,
        pub retry: str,
        pub load_more: str,
        pub add_comment: str,
        pub write_reply: str,
        pub write_comment: str,
        pub edit_comment: str,
        pub cancel: str,
        pub send: str,
        pub reply: str,
        pub resolve: str,
        pub unresolve: str,
        pub unknown_user: str,
        pub delete_confirm_prompt: str,
        pub delete: str,
        pub edit: str,
        pub comment_changed_error: str,
        pub notifications: str,
        pub loading_notifications: str,
        pub no_new_notifications: str,
        pub mark_all_as_read: str,
        pub mark_as_read: str,
        pub kind_comment: str,
        pub kind_mention: str,
        pub kind_invitation: str,
        pub kind_invitation_accepted: str,
        pub kind_invitation_blocked: str,
        pub kind_invitation_rejected: str,
        pub kind_review_approved: str,
        pub kind_review_declined: str,
        pub kind_review_request: str,
        pub kind_other: str,
    }
}

impl CommentsNotificationsStrings {
    /// Return the localized title for a notification item kind.
    pub const fn notification_kind_title(&self, kind: &NotificationKind) -> &'static str {
        match kind {
            NotificationKind::Comment => self.kind_comment,
            NotificationKind::CommentMention | NotificationKind::Mention => self.kind_mention,
            NotificationKind::Invitation => self.kind_invitation,
            NotificationKind::InvitationAccepted => self.kind_invitation_accepted,
            NotificationKind::InvitationBlocked => self.kind_invitation_blocked,
            NotificationKind::InvitationRejected => self.kind_invitation_rejected,
            NotificationKind::InvitationReviewApproved => self.kind_review_approved,
            NotificationKind::InvitationReviewDeclined => self.kind_review_declined,
            NotificationKind::InvitationReviewRequest => self.kind_review_request,
            NotificationKind::Other(_) => self.kind_other,
        }
    }
}

/// Return the static comments and notifications copy table for `language_code` with zero heap
/// allocations.
pub fn comments_notifications(language_code: &str) -> &'static CommentsNotificationsStrings {
    comments_notifications_for(Locale::parse(language_code))
}

/// Return the static comments and notifications copy table for a resolved [`Locale`].
pub fn comments_notifications_for(locale: Locale) -> &'static CommentsNotificationsStrings {
    static TABLES: LocaleCache<CommentsNotificationsStrings> = LocaleCache::new();
    TABLES.get(
        locale,
        &comments_notifications_a::EN,
        comments_notifications_pool,
        CommentsNotificationsStrings::decode,
    )
}

fn comments_notifications_pool(locale: Locale) -> Option<&'static str> {
    Some(match locale {
        Locale::En => return None,
        Locale::ZhHans => comments_notifications_a::ZH_HANS,
        Locale::ZhHant => comments_notifications_a::ZH_HANT,
        Locale::Ja => comments_notifications_a::JA,
        Locale::Ko => comments_notifications_a::KO,
        Locale::De => comments_notifications_a::DE,
        Locale::Fr => comments_notifications_a::FR,
        Locale::Es => comments_notifications_a::ES,
        Locale::PtBr => comments_notifications_a::PT_BR,
        Locale::Ru => comments_notifications_a::RU,
        Locale::Pl => comments_notifications_a::PL,
        Locale::Uk => comments_notifications_a::UK,
        Locale::It => comments_notifications_b::IT,
        Locale::Ca => comments_notifications_b::CA,
        Locale::Da => comments_notifications_b::DA,
        Locale::NbNo => comments_notifications_b::NB_NO,
        Locale::SvSe => comments_notifications_b::SV_SE,
        Locale::Ar => comments_notifications_b::AR,
        Locale::Fa => comments_notifications_b::FA,
        Locale::Tr => comments_notifications_b::TR,
        Locale::Hi => comments_notifications_b::HI,
        Locale::Kk => comments_notifications_b::KK,
        Locale::Ur => comments_notifications_b::UR,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::assert_pools;

    #[test]
    fn compact_pools_round_trip_in_every_locale() {
        assert_pools(
            CommentsNotificationsStrings::named_texts,
            comments_notifications_pool,
            CommentsNotificationsStrings::decode,
            comments_notifications_for,
            &[],
        );
    }

    const ALL_LOCALES: [&str; 23] = [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk", "it",
        "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
    ];

    #[test]
    fn all_23_locales_cover_comments_and_notifications_copy() {
        let en = comments_notifications("en");
        for code in ALL_LOCALES {
            let locale = Locale::parse_exact(code).expect("canonical locale");
            let s = comments_notifications(code);
            assert_eq!(
                std::ptr::from_ref(s),
                std::ptr::from_ref(comments_notifications_for(locale)),
                "table mismatch for {code}"
            );
            let fields = [
                ("filter_all", s.filter_all),
                ("filter_open", s.filter_open),
                ("filter_resolved", s.filter_resolved),
                ("loading_comments", s.loading_comments),
                ("no_comments", s.no_comments),
                ("retry", s.retry),
                ("load_more", s.load_more),
                ("add_comment", s.add_comment),
                ("write_reply", s.write_reply),
                ("write_comment", s.write_comment),
                ("edit_comment", s.edit_comment),
                ("cancel", s.cancel),
                ("send", s.send),
                ("reply", s.reply),
                ("resolve", s.resolve),
                ("unresolve", s.unresolve),
                ("unknown_user", s.unknown_user),
                ("delete_confirm_prompt", s.delete_confirm_prompt),
                ("delete", s.delete),
                ("edit", s.edit),
                ("comment_changed_error", s.comment_changed_error),
                ("notifications", s.notifications),
                ("loading_notifications", s.loading_notifications),
                ("no_new_notifications", s.no_new_notifications),
                ("mark_all_as_read", s.mark_all_as_read),
                ("mark_as_read", s.mark_as_read),
                ("kind_comment", s.kind_comment),
                ("kind_mention", s.kind_mention),
                ("kind_invitation", s.kind_invitation),
                ("kind_invitation_accepted", s.kind_invitation_accepted),
                ("kind_invitation_blocked", s.kind_invitation_blocked),
                ("kind_invitation_rejected", s.kind_invitation_rejected),
                ("kind_review_approved", s.kind_review_approved),
                ("kind_review_declined", s.kind_review_declined),
                ("kind_review_request", s.kind_review_request),
                ("kind_other", s.kind_other),
            ];
            for (name, val) in fields {
                assert!(!val.is_empty(), "{code}.{name} is empty");
            }
            if code != "en" {
                for (name, val, en_val) in [
                    ("filter_open", s.filter_open, en.filter_open),
                    ("filter_resolved", s.filter_resolved, en.filter_resolved),
                    ("loading_comments", s.loading_comments, en.loading_comments),
                    ("no_comments", s.no_comments, en.no_comments),
                    ("retry", s.retry, en.retry),
                    ("load_more", s.load_more, en.load_more),
                    ("add_comment", s.add_comment, en.add_comment),
                    ("write_reply", s.write_reply, en.write_reply),
                    ("write_comment", s.write_comment, en.write_comment),
                    ("edit_comment", s.edit_comment, en.edit_comment),
                    ("cancel", s.cancel, en.cancel),
                    ("resolve", s.resolve, en.resolve),
                    ("unresolve", s.unresolve, en.unresolve),
                    ("unknown_user", s.unknown_user, en.unknown_user),
                    (
                        "delete_confirm_prompt",
                        s.delete_confirm_prompt,
                        en.delete_confirm_prompt,
                    ),
                    ("delete", s.delete, en.delete),
                    ("edit", s.edit, en.edit),
                    (
                        "comment_changed_error",
                        s.comment_changed_error,
                        en.comment_changed_error,
                    ),
                    (
                        "loading_notifications",
                        s.loading_notifications,
                        en.loading_notifications,
                    ),
                    (
                        "no_new_notifications",
                        s.no_new_notifications,
                        en.no_new_notifications,
                    ),
                    ("mark_all_as_read", s.mark_all_as_read, en.mark_all_as_read),
                    ("mark_as_read", s.mark_as_read, en.mark_as_read),
                    ("kind_comment", s.kind_comment, en.kind_comment),
                    ("kind_mention", s.kind_mention, en.kind_mention),
                    ("kind_invitation", s.kind_invitation, en.kind_invitation),
                    (
                        "kind_invitation_accepted",
                        s.kind_invitation_accepted,
                        en.kind_invitation_accepted,
                    ),
                    (
                        "kind_invitation_blocked",
                        s.kind_invitation_blocked,
                        en.kind_invitation_blocked,
                    ),
                    (
                        "kind_invitation_rejected",
                        s.kind_invitation_rejected,
                        en.kind_invitation_rejected,
                    ),
                    (
                        "kind_review_approved",
                        s.kind_review_approved,
                        en.kind_review_approved,
                    ),
                    (
                        "kind_review_declined",
                        s.kind_review_declined,
                        en.kind_review_declined,
                    ),
                    (
                        "kind_review_request",
                        s.kind_review_request,
                        en.kind_review_request,
                    ),
                ] {
                    assert_ne!(val, en_val, "{code}.{name} fell back to English");
                }
            }
        }
        let zh = comments_notifications("zh-Hans");
        assert_eq!(zh.filter_all, "全部");
        assert_eq!(zh.delete_confirm_prompt, "删除？");
        assert_eq!(zh.mark_all_as_read, "全部标为已读");
        assert_eq!(
            zh.notification_kind_title(&NotificationKind::CommentMention),
            "有人提到了你"
        );
    }
}
