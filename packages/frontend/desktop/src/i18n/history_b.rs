//! Static document history translation tables (Mediterranean, Nordic, RTL, South & Central Asian).

use super::{compact_pool, history::HistoryStrings};

pub(super) const IT: &str = compact_pool!(HistoryStrings {
    unnamed: "senza nome",
    loading: "Caricamento...",
    loading_list: "Caricamento cronologia delle versioni...",
    loading_snapshot: "Caricamento istantanea della versione...",
    empty_list: "Nessuna versione storica ancora registrata.",
    restore_prompt: "Ripristinare questa versione? Lo stato attuale della pagina verrà prima archiviato.",
    confirm_restore: "Conferma ripristino",
    restoring: "Ripristino...",
});

pub(super) const CA: &str = compact_pool!(HistoryStrings {
    unnamed: "sense nom",
    loading: "S'està carregant...",
    loading_list: "S'està carregant l'historial de versions...",
    loading_snapshot: "S'està carregant la instantània de la versió...",
    empty_list: "Encara no s'ha registrat cap versió històrica.",
    restore_prompt: "Vols restaurar aquesta versió? L'estat actual de la pàgina s'arxivarà primer.",
    confirm_restore: "Confirma la restauració",
    restoring: "S'està restaurant...",
});

pub(super) const DA: &str = compact_pool!(HistoryStrings {
    unnamed: "unnamed",
    loading: "Indlæser...",
    loading_list: "Indlæser versionshistorik...",
    loading_snapshot: "Indlæser versionsøjebliksbillede...",
    empty_list: "Ingen historiske versioner registreret endnu.",
    restore_prompt: "Gendan denne version? Din nuværende sidetilstand arkiveres først.",
    confirm_restore: "Bekræft gendannelse",
    restoring: "Gendanner...",
});

pub(super) const NB_NO: &str = compact_pool!(HistoryStrings {
    unnamed: "uten navn",
    loading: "Laster...",
    loading_list: "Laster versjonslogg...",
    loading_snapshot: "Laster versjonsøyeblikksbilde...",
    empty_list: "Ingen historiske versjoner er registrert ennå.",
    restore_prompt: "Gjenopprette denne versjonen? Den nåværende sidetilstanden arkiveres først.",
    confirm_restore: "Bekreft gjenoppretting",
    restoring: "Gjenoppretter...",
});

pub(super) const SV_SE: &str = compact_pool!(HistoryStrings {
    unnamed: "utan namn",
    loading: "Laddar...",
    loading_list: "Laddar versionshistorik...",
    loading_snapshot: "Laddar versionsögonblicksbild...",
    empty_list: "Inga historiska versioner registrerade ännu.",
    restore_prompt: "Återställa den här versionen? Din nuvarande sida arkiveras först.",
    confirm_restore: "Bekräfta återställning",
    restoring: "Återställer...",
});

pub(super) const AR: &str = compact_pool!(HistoryStrings {
    unnamed: "بدون اسم",
    loading: "جارٍ التحميل...",
    loading_list: "جارٍ تحميل سجل الإصدارات...",
    loading_snapshot: "جارٍ تحميل لقطة الإصدار...",
    empty_list: "لم تُسجّل إصدارات تاريخية بعد.",
    restore_prompt: "هل تريد استعادة هذا الإصدار؟ ستُؤرشف حالة صفحتك الحالية أولًا.",
    confirm_restore: "تأكيد الاستعادة",
    restoring: "جارٍ الاستعادة...",
});

pub(super) const FA: &str = compact_pool!(HistoryStrings {
    unnamed: "بدون نام",
    loading: "در حال بارگذاری...",
    loading_list: "در حال بارگذاری تاریخچه نسخه‌ها...",
    loading_snapshot: "در حال بارگذاری عکس فوری نسخه...",
    empty_list: "هنوز هیچ نسخه تاریخی ثبت نشده است.",
    restore_prompt: "این نسخه بازیابی شود؟ وضعیت فعلی صفحه ابتدا بایگانی می‌شود.",
    confirm_restore: "تأیید بازیابی",
    restoring: "در حال بازیابی...",
});

pub(super) const TR: &str = compact_pool!(HistoryStrings {
    unnamed: "isimsiz",
    loading: "Yükleniyor...",
    loading_list: "Sürüm geçmişi yükleniyor...",
    loading_snapshot: "Sürüm anlık görüntüsü yükleniyor...",
    empty_list: "Henüz kayıtlı geçmiş sürüm yok.",
    restore_prompt: "Bu sürüm geri yüklensin mi? Mevcut sayfa durumunuz önce arşivlenecektir.",
    confirm_restore: "Geri yüklemeyi onayla",
    restoring: "Geri yükleniyor...",
});

pub(super) const HI: &str = compact_pool!(HistoryStrings {
    unnamed: "unnamed",
    loading: "लोड हो रहा है...",
    loading_list: "संस्करण इतिहास लोड हो रहा है...",
    loading_snapshot: "संस्करण स्नैपशॉट लोड हो रहा है...",
    empty_list: "अभी तक कोई पिछला संस्करण दर्ज नहीं है।",
    restore_prompt: "क्या यह संस्करण पुनर्स्थापित करें? आपके वर्तमान पृष्ठ की स्थिति पहले संग्रहित की जाएगी।",
    confirm_restore: "पुनर्स्थापना की पुष्टि करें",
    restoring: "पुनर्स्थापित किया जा रहा है...",
});

pub(super) const KK: &str = compact_pool!(HistoryStrings {
    unnamed: "атаусыз",
    loading: "Жүктелуде...",
    loading_list: "Нұсқалар тарихы жүктелуде...",
    loading_snapshot: "Нұсқа снапшоты жүктелуде...",
    empty_list: "Әзірге тарихи нұсқалар жазылмаған.",
    restore_prompt: "Бұл нұсқаны қалпына келтіру керек пе? Ағымдағы бет күйі алдымен мұрағатталады.",
    confirm_restore: "Қалпына келтіруді растау",
    restoring: "Қалпына келтірілуде...",
});

pub(super) const UR: &str = compact_pool!(HistoryStrings {
    unnamed: "بے نام",
    loading: "لوڈ ہو رہا ہے...",
    loading_list: "ورژن کی تاریخ لوڈ ہو رہی ہے...",
    loading_snapshot: "ورژن اسنیپ شاٹ لوڈ ہو رہا ہے...",
    empty_list: "ابھی تک کوئی پرانا ورژن محفوظ نہیں ہے۔",
    restore_prompt: "کیا یہ ورژن بحال کریں؟ آپ کے موجودہ صفحے کی حالت پہلے محفوظ کی جائے گی۔",
    confirm_restore: "بحالی کی تصدیق کریں",
    restoring: "بحال کیا جا رہا ہے...",
});
