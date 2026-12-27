use std::{borrow::Cow, fs, path::Path};

use ui::{PlatformTextSystem, TextSystem, font};
use ui_tokens::FONT_SANS;

const FACES: [&str; 4] = [
    "NotoSerif-Regular.ttf",
    "NotoSerif-Bold.ttf",
    "NotoSerif-Italic.ttf",
    "NotoSerif-BoldItalic.ttf",
];

#[cfg(target_os = "android")]
pub(crate) fn load(text: &TextSystem, platform_text: &dyn PlatformTextSystem) -> &'static str {
    load_from(
        text,
        platform_text,
        Path::new("/system/fonts"),
        "Noto Serif",
    )
}

fn load_from(
    text: &TextSystem,
    platform_text: &dyn PlatformTextSystem,
    dir: &Path,
    family: &'static str,
) -> &'static str {
    let mut fonts = Vec::with_capacity(FACES.len());
    for face in FACES {
        let Ok(bytes) = fs::read(dir.join(face)) else {
            return FONT_SANS;
        };
        if !playground::theme::validate_font_bytes(&bytes)
            .is_ok_and(|names| names.iter().any(|name| name == family))
        {
            return FONT_SANS;
        }
        fonts.push(Cow::Owned(bytes));
    }
    if text.add_fonts(fonts).is_ok() && platform_text.font_id(&font(family)).is_ok() {
        family
    } else {
        FONT_SANS
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use ui::{CosmicTextSystem, FontStyle, FontWeight};
    use ui_tokens::FONT_CODE;

    use super::*;

    fn isolated_text_system() -> (Arc<CosmicTextSystem>, TextSystem) {
        let platform = Arc::new(CosmicTextSystem::new_without_system_fonts("Roboto"));
        let text = TextSystem::new(platform.clone());
        text.add_fonts(
            ui_tokens::bundled_font_bytes()
                .into_iter()
                .map(Cow::Borrowed)
                .collect(),
        )
        .unwrap();
        (platform, text)
    }

    #[test]
    fn serif_load_checks_all_faces_before_registration_and_resolves_the_family() {
        const SERIF: &str = "Source Serif 4";
        const REGULAR: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../component/src/fonts/source-serif-4/SourceSerif4-Regular.ttf"
        ));
        const BOLD: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../component/src/fonts/source-serif-4/SourceSerif4-Bold.ttf"
        ));
        const ITALIC: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../component/src/fonts/source-serif-4/SourceSerif4-Italic.ttf"
        ));
        const BOLD_ITALIC: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../component/src/fonts/source-serif-4/SourceSerif4-BoldItalic.ttf"
        ));

        let dir = std::env::temp_dir().join(format!("affine-serif-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let (platform, text) = isolated_text_system();
        let generation = text.font_generation();
        let load = |family| load_from(&text, platform.as_ref(), &dir, family);

        for (name, bytes) in FACES.into_iter().zip([REGULAR, BOLD, ITALIC, BOLD_ITALIC]) {
            assert_eq!(load(SERIF), FONT_SANS);
            assert_eq!(text.font_generation(), generation);
            fs::write(dir.join(name), b"invalid").unwrap();
            assert_eq!(load(SERIF), FONT_SANS);
            assert_eq!(text.font_generation(), generation);
            fs::write(dir.join(name), bytes).unwrap();
        }
        assert_eq!(load("Noto Serif"), FONT_SANS);
        assert_eq!(text.font_generation(), generation);
        assert_eq!(load(SERIF), SERIF);
        assert_eq!(text.font_generation(), generation + 1);
        fs::remove_dir_all(dir).unwrap();

        assert!(text.all_font_names().iter().any(|name| name == SERIF));
        let mono = text.resolve_font(&font(FONT_CODE));
        let sans = text.resolve_font(&font(FONT_SANS));
        let mut faces = Vec::new();
        for (weight, style) in [
            (FontWeight::NORMAL, FontStyle::Normal),
            (FontWeight::BOLD, FontStyle::Normal),
            (FontWeight::NORMAL, FontStyle::Italic),
            (FontWeight::BOLD, FontStyle::Italic),
        ] {
            let descriptor = ui::Font {
                weight,
                style,
                ..font(SERIF)
            };
            let exact = platform.font_id(&descriptor).unwrap();
            assert_eq!(text.resolve_font(&descriptor), exact);
            assert_ne!(exact, mono);
            assert_ne!(exact, sans);
            assert!(!faces.contains(&exact));
            faces.push(exact);
        }
    }

    #[test]
    fn serif_load_uses_inter_when_the_named_family_cannot_shape_latin() {
        const NO_LATIN: &str = "Noto Sans Arabic";

        let dir = std::env::temp_dir().join(format!("affine-serif-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        for face in FACES {
            fs::write(dir.join(face), ui_tokens::NOTO_SANS_ARABIC_REGULAR_TTF).unwrap();
        }
        let (platform, text) = isolated_text_system();
        let family = load_from(&text, platform.as_ref(), &dir, NO_LATIN);
        fs::remove_dir_all(dir).unwrap();
        assert!(text.all_font_names().iter().any(|name| name == NO_LATIN));
        assert!(platform.font_id(&font(NO_LATIN)).is_err());
        assert_eq!(family, FONT_SANS);
        assert_eq!(
            text.resolve_font(&font(family)),
            platform.font_id(&font(FONT_SANS)).unwrap()
        );
    }
}
