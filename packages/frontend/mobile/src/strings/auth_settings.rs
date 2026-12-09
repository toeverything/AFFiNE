//! Localized copy for the mobile Settings, SignInSheet, ShareSheet, and Search views.

use super::MobileLocale;

/// Localized copy scoped to the Settings, Sign-In, Share, and Search views.
#[derive(Clone, Copy, Debug)]
pub struct AuthSettingsStrings {
    pub sign_in_or_sign_up: &'static str,
    pub sign_in_card_subtitle: &'static str,
    pub section_account: &'static str,
    pub section_general: &'static str,
    pub section_workspace: &'static str,
    pub section_editor: &'static str,
    pub section_about: &'static str,
    pub section_others: &'static str,
    pub font_style_sans: &'static str,
    pub font_style_serif: &'static str,
    pub font_style_mono: &'static str,
    pub workspace_local_badge: &'static str,
    pub workspace_cloud_badge: &'static str,
    pub workspace_members_label: &'static str,
    pub workspace_members_action: &'static str,
    pub about_version_title: &'static str,
    pub about_editor_version_title: &'static str,
    pub others_discord: &'static str,
    pub others_github: &'static str,
    pub others_website: &'static str,
    pub others_privacy: &'static str,
    pub others_terms: &'static str,
    pub or_divider: &'static str,
    pub email_label: &'static str,
    pub password_label: &'static str,
    pub forgot_password_code: &'static str,
    pub show_password_label: &'static str,
    pub hide_password_label: &'static str,
    pub email_invalid_inline: &'static str,
    pub server_section_label: &'static str,
    pub local_enable_cloud_title: &'static str,
    pub local_enable_cloud_desc: &'static str,
    pub local_link_mode_heading: &'static str,
    pub local_link_copied: &'static str,
    pub search_group_docs: &'static str,
    pub search_group_collections: &'static str,
    pub search_group_tags: &'static str,
    /// Group of the block hits of `Search`: text inside documents.
    pub search_group_blocks: &'static str,
    pub search_create_doc_prefix: &'static str,
}

impl AuthSettingsStrings {
    /// Returns the localized copy table for `locale`.
    pub const fn for_locale(locale: MobileLocale) -> &'static Self {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => &EN_AUTH_SETTINGS,
            MobileLocale::ZhHans => &ZH_AUTH_SETTINGS,
            MobileLocale::Ar => &AR_AUTH_SETTINGS,
        }
    }

    /// Formats the provider OAuth button label (`"Continue with Google"`).
    pub fn continue_with_provider(&self, locale: MobileLocale, provider: &str) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => format!("Continue with {provider}"),
            MobileLocale::ZhHans => format!("使用 {provider} 继续"),
            MobileLocale::Ar => format!("المتابعة عبر {provider}"),
        }
    }

    /// Formats the workspace document count subtitle (`"12 docs"`).
    pub fn workspace_docs_count(&self, locale: MobileLocale, count: usize) -> String {
        match locale {
            MobileLocale::En | MobileLocale::RtlFallback => {
                if count == 1 {
                    "1 doc".to_string()
                } else {
                    format!("{count} docs")
                }
            }
            MobileLocale::ZhHans => format!("{count} 篇文档"),
            MobileLocale::Ar => format!("{count} مستند"),
        }
    }

    /// Formats the quick-create action row label (`Create doc "<query>"`).
    pub fn create_doc_query_label(&self, query: &str) -> String {
        format!("{} \"{query}\"", self.search_create_doc_prefix)
    }
}

const EN_AUTH_SETTINGS: AuthSettingsStrings = AuthSettingsStrings {
    sign_in_or_sign_up: "Sign in / Sign up",
    sign_in_card_subtitle: "Sync your workspaces across devices",
    section_account: "Account",
    section_general: "General",
    section_workspace: "Workspace",
    section_editor: "Editor",
    section_about: "About",
    section_others: "Privacy & others",
    font_style_sans: "Sans",
    font_style_serif: "Serif",
    font_style_mono: "Mono",
    workspace_local_badge: "Local",
    workspace_cloud_badge: "Cloud",
    workspace_members_label: "Members",
    workspace_members_action: "Manage",
    about_version_title: "App version",
    about_editor_version_title: "Editor version",
    others_discord: "Discord group",
    others_github: "Star us on GitHub",
    others_website: "Official website",
    others_privacy: "Privacy",
    others_terms: "Terms of use",
    or_divider: "or",
    email_label: "Email",
    password_label: "Password",
    forgot_password_code: "Forgot password? Sign in with code",
    show_password_label: "Show",
    hide_password_label: "Hide",
    email_invalid_inline: "Please enter a valid email address.",
    server_section_label: "Server",
    local_enable_cloud_title: "Enable AFFiNE Cloud",
    local_enable_cloud_desc: "Enable AFFiNE Cloud to publish this document to the web and share a live link.",
    local_link_mode_heading: "Link view mode",
    local_link_copied: "Link copied",
    search_group_docs: "Docs",
    search_group_collections: "Collections",
    search_group_tags: "Tags",
    search_group_blocks: "In Docs",
    search_create_doc_prefix: "Create doc",
};

const ZH_AUTH_SETTINGS: AuthSettingsStrings = AuthSettingsStrings {
    sign_in_or_sign_up: "登录 / 注册",
    sign_in_card_subtitle: "跨设备同步你的工作区",
    section_account: "账号",
    section_general: "通用",
    section_workspace: "工作区",
    section_editor: "编辑器",
    section_about: "关于",
    section_others: "隐私 & 其他",
    font_style_sans: "默认",
    font_style_serif: "衬线",
    font_style_mono: "等宽",
    workspace_local_badge: "本地",
    workspace_cloud_badge: "云端",
    workspace_members_label: "成员",
    workspace_members_action: "管理",
    about_version_title: "应用版本",
    about_editor_version_title: "编辑器版本",
    others_discord: "Discord 群组",
    others_github: "在 GitHub 为我们点亮星标",
    others_website: "官网",
    others_privacy: "隐私",
    others_terms: "使用条款",
    or_divider: "或",
    email_label: "邮箱",
    password_label: "密码",
    forgot_password_code: "忘记密码？使用验证码登录",
    show_password_label: "显示",
    hide_password_label: "隐藏",
    email_invalid_inline: "请输入有效的邮箱地址。",
    server_section_label: "服务器",
    local_enable_cloud_title: "启用 AFFiNE Cloud",
    local_enable_cloud_desc: "启用 AFFiNE Cloud 以将此文档发布到网页并分享实时链接。",
    local_link_mode_heading: "链接打开模式",
    local_link_copied: "已复制链接",
    search_group_docs: "文档",
    search_group_collections: "集合",
    search_group_tags: "标签",
    search_group_blocks: "文档内容",
    search_create_doc_prefix: "新建文档",
};

const AR_AUTH_SETTINGS: AuthSettingsStrings = AuthSettingsStrings {
    sign_in_or_sign_up: "تسجيل الدخول / إنشاء حساب",
    sign_in_card_subtitle: "زامن مساحات عملك عبر الأجهزة",
    section_account: "الحساب",
    section_general: "عام",
    section_workspace: "مساحة العمل",
    section_editor: "المحرر",
    section_about: "حول",
    section_others: "الخصوصية والأخرى",
    font_style_sans: "بدون زينة",
    font_style_serif: "مزخرف",
    font_style_mono: "أحادي",
    workspace_local_badge: "محلي",
    workspace_cloud_badge: "سحابي",
    workspace_members_label: "الأعضاء",
    workspace_members_action: "إدارة",
    about_version_title: "إصدار التطبيق",
    about_editor_version_title: "إصدار المحرر",
    others_discord: "مجموعة Discord",
    others_github: "ضع نجمة لنا على GitHub",
    others_website: "الموقع الرسمي",
    others_privacy: "الخصوصية",
    others_terms: "شروط الاستخدام",
    or_divider: "أو",
    email_label: "البريد الإلكتروني",
    password_label: "كلمة المرور",
    forgot_password_code: "نسيت كلمة المرور؟ سجّل برمز التحقق",
    show_password_label: "إظهار",
    hide_password_label: "إخفاء",
    email_invalid_inline: "يرجى إدخال عنوان بريد إلكتروني صالح.",
    server_section_label: "الخادم",
    local_enable_cloud_title: "تفعيل AFFiNE Cloud",
    local_enable_cloud_desc: "فعّل AFFiNE Cloud لنشر هذا المستند على الويب ومشاركة رابط مباشر.",
    local_link_mode_heading: "وضع عرض الرابط",
    local_link_copied: "تم نسخ الرابط",
    search_group_docs: "المستندات",
    search_group_collections: "المجموعات",
    search_group_tags: "الوسوم",
    search_group_blocks: "داخل المستندات",
    search_create_doc_prefix: "إنشاء مستند",
};
