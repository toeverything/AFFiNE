//! Theme tokens, icons and bundled fonts for the editor.
//!
//! Colors, typography, icons and font bytes come from the zero-dependency
//! `ui-tokens` crate so regenerated assets reach every render target cleanly.

use std::{
    borrow::Cow,
    sync::{Arc, OnceLock},
};

use ui::{
    App, Bounds, BoxShadow, Hsla, Pixels, SharedString, TransformationMatrix, Window, point, px,
};

pub use ui_tokens::{
    DARK_THEME, FONT_CODE, FONT_SANS, IconDef, LIGHT_THEME, TYPOGRAPHY, ThemeMode, ThemeTokens,
    bundled_font_bytes, bundled_script_font_bytes, icon_by_name, icons, tokens,
};

/// Registers the tracked repository fonts (`Inter`, `IBM Plex Mono`, `Noto Sans Arabic`,
/// and `Noto Sans Hebrew`) into the active `TextSystem`.
///
/// Must be called before opening any window across macOS, Linux headless, and Web Wasm.
/// Native targets read the bytes that `ui-tokens` embeds.
#[cfg(not(target_arch = "wasm32"))]
pub fn register_bundled_fonts(cx: &App) -> anyhow::Result<()> {
    let fonts: Vec<Cow<'static, [u8]>> = bundled_font_bytes()
        .into_iter()
        .chain(bundled_script_font_bytes())
        .map(Cow::Borrowed)
        .collect();
    cx.text_system().add_fonts(fonts)
}

/// Family names that the editor theme renders with. The Web page must supply a
/// font for each of them.
pub const REQUIRED_FONT_FAMILIES: [&str; 4] =
    [FONT_SANS, FONT_CODE, "Noto Sans Arabic", "Noto Sans Hebrew"];

/// Number of required fonts the Web page supplies, one per `ui-tokens` font file.
pub const WEB_FONT_COUNT: usize = bundled_font_bytes().len() + bundled_script_font_bytes().len();

/// Loads a TrueType or OpenType font (or collection) with the same `fontdb`
/// loader as the text system and returns the family names of its usable faces.
///
/// A face is usable when `fontdb` accepts it and it has glyphs. Data with zero
/// usable faces is an error, so a server that answers a font request with an
/// empty body or an HTML page is caught before the font reaches the text
/// system, which skips such faces without an error.
pub fn validate_font_bytes(bytes: &[u8]) -> anyhow::Result<Vec<String>> {
    anyhow::ensure!(!bytes.is_empty(), "font data is empty");
    let mut db = fontdb::Database::new();
    db.load_font_source(fontdb::Source::Binary(Arc::new(bytes.to_vec())));
    let mut families: Vec<String> = db
        .faces()
        .filter(|face| {
            db.with_face_data(face.id, |data, index| {
                ttf_parser::Face::parse(data, index).is_ok_and(|f| f.number_of_glyphs() > 0)
            }) == Some(true)
        })
        .flat_map(|face| face.families.iter().map(|(name, _)| name.clone()))
        .filter(|name| !name.is_empty())
        .collect();
    anyhow::ensure!(!families.is_empty(), "font data contains 0 usable faces");
    families.sort_unstable();
    families.dedup();
    Ok(families)
}

/// Checks that the Web page supplied [`WEB_FONT_COUNT`] fonts that together
/// cover [`REQUIRED_FONT_FAMILIES`]. `font_families` holds the families of
/// each font, as [`validate_font_bytes`] returns them.
pub fn check_web_font_set(font_families: &[Vec<String>]) -> anyhow::Result<()> {
    let serif_family = crate::block_flow::EditorFontStyle::Serif.family();
    let required_count = font_families
        .iter()
        .filter(|families| !families.iter().any(|family| family == serif_family))
        .count();
    anyhow::ensure!(
        required_count == WEB_FONT_COUNT,
        "expected {WEB_FONT_COUNT} required web fonts, got {required_count}"
    );
    let available: Vec<&String> = font_families.iter().flatten().collect();
    let missing: Vec<&str> = REQUIRED_FONT_FAMILIES
        .into_iter()
        .filter(|required| !available.iter().any(|family| family == required))
        .collect();
    anyhow::ensure!(
        missing.is_empty(),
        "web fonts do not contain the families {}",
        missing.join(", ")
    );
    Ok(())
}

std::thread_local! {
    static WEB_FONTS: std::cell::RefCell<Vec<(Vec<u8>, Vec<String>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Validates and queues font bytes that the Web page fetched from its static
/// font assets.
///
/// The page calls this for each font before it opens the window. The Wasm build
/// never references the `ui-tokens` font bytes, so the bundle carries no fonts.
/// A rejected font clears the queue, so the page starts the next attempt from an
/// empty queue.
pub fn register_web_font_bytes(bytes: Vec<u8>) -> anyhow::Result<()> {
    let families = validate_font_bytes(&bytes).inspect_err(|_| clear_web_fonts())?;
    WEB_FONTS.with(|fonts| fonts.borrow_mut().push((bytes, families)));
    Ok(())
}

/// Checks the fonts queued by [`register_web_font_bytes`] with
/// [`check_web_font_set`], and clears the queue when they fail.
pub fn check_web_fonts() -> anyhow::Result<()> {
    let font_families: Vec<Vec<String>> = WEB_FONTS.with(|fonts| {
        fonts
            .borrow()
            .iter()
            .map(|(_, families)| families.clone())
            .collect()
    });
    check_web_font_set(&font_families).inspect_err(|_| clear_web_fonts())
}

fn clear_web_fonts() {
    WEB_FONTS.with(|fonts| fonts.borrow_mut().clear());
}

/// Registers the fonts queued by [`register_web_font_bytes`] into the active
/// `TextSystem`, in the order the page queued them.
#[cfg(target_arch = "wasm32")]
pub fn register_bundled_fonts(cx: &App) -> anyhow::Result<()> {
    check_web_fonts()?;
    let fonts: Vec<Cow<'static, [u8]>> = WEB_FONTS
        .with(|fonts| std::mem::take(&mut *fonts.borrow_mut()))
        .into_iter()
        .map(|(bytes, _)| Cow::Owned(bytes))
        .collect();
    cx.text_system().add_fonts(fonts)
}

/// Color theme of the playground chrome and document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PlaygroundTheme {
    #[default]
    Light,
    Dark,
}

impl PlaygroundTheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }

    /// The generated tokens' name for this theme.
    pub fn mode(self) -> ThemeMode {
        match self {
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
        }
    }

    /// Generated token set of this theme.
    pub fn tokens(self) -> &'static ThemeTokens {
        match self {
            Self::Light => &LIGHT_THEME,
            Self::Dark => &DARK_THEME,
        }
    }

    /// Resolved colors used by the chrome and the page renderer.
    pub fn palette(self) -> Palette {
        static PALETTES: OnceLock<[Palette; 2]> = OnceLock::new();
        let palettes =
            PALETTES.get_or_init(|| [Palette::new(Self::Light), Palette::new(Self::Dark)]);
        match self {
            Self::Light => palettes[0],
            Self::Dark => palettes[1],
        }
    }

    /// Color of a `--affine-*` CSS variable in this theme.
    pub fn css_var(self, name: &str) -> Option<Hsla> {
        self.tokens().color(name).map(hsla)
    }

    /// Resolve a CSS color as stored in documents and awareness payloads: bare `--name`,
    /// `var(--name)`, `var(--name, fallback)`, `rgb(...)`, `rgba(...)`, `#rgb`, `#rrggbb`
    /// or `#rrggbbaa`.
    pub fn css_color(self, value: &str) -> Option<Hsla> {
        let value = value.trim();
        if value.starts_with("--") {
            return self.css_var(value);
        }
        if let Some(inner) = value
            .strip_prefix("var(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            let (name, fallback) = match inner.split_once(',') {
                Some((name, fallback)) => (name.trim(), Some(fallback)),
                None => (inner.trim(), None),
            };
            return self
                .css_var(name)
                .or_else(|| fallback.and_then(|fallback| self.css_color(fallback)));
        }
        if value.starts_with("rgb(") || value.starts_with("rgba(") {
            return parse_rgb_function(value);
        }
        parse_hex_color(value)
    }

    /// Resolve a BlockSuite [`blocksuite_playground_doc::read::ColorValue`] (single string
    /// or `{ light, dark }` map) through [`Self::css_color`], mapping empty/`transparent`
    /// strings to transparent black.
    pub fn resolve_color_value(
        self,
        value: &blocksuite_playground_doc::read::ColorValue,
    ) -> Option<Hsla> {
        let raw = match value {
            blocksuite_playground_doc::read::ColorValue::Single(s) => s.as_str(),
            blocksuite_playground_doc::read::ColorValue::Themed { light, dark } => match self {
                Self::Light => light.as_str(),
                Self::Dark => dark.as_str(),
            },
        };
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("transparent")
            || (trimmed.starts_with("--") && trimmed.ends_with("transparent"))
        {
            return Some(Hsla::transparent_black());
        }
        self.css_color(trimmed)
    }

    /// Box shadow layers of a `--affine-*-shadow` token in this theme, outermost first.
    /// Inset layers are omitted at token generation time.
    pub fn shadows(self, name: &str) -> Vec<BoxShadow> {
        let Some(layers) = self.tokens().shadow(name) else {
            return Vec::new();
        };
        layers
            .iter()
            .map(|layer| BoxShadow {
                color: ui::Rgba {
                    r: layer.r,
                    g: layer.g,
                    b: layer.b,
                    a: layer.a,
                }
                .into(),
                offset: point(px(layer.offset_x), px(layer.offset_y)),
                blur_radius: px(layer.blur_radius),
                spread_radius: px(layer.spread_radius),
                inset: false,
            })
            .collect()
    }
}

/// Parse `rgb(r, g, b)` or `rgba(r, g, b, a)` with 0-255 channels and a 0-1 alpha.
fn parse_rgb_function(value: &str) -> Option<Hsla> {
    let inner = value.split_once('(')?.1.split_once(')')?.0;
    let mut channels = inner.split(',').map(|part| part.trim().parse::<f32>().ok());
    let mut channel = || channels.next().flatten().map(|value| value / 255.0);
    let (r, g, b) = (channel()?, channel()?, channel()?);
    let a = channels.next().flatten().unwrap_or(1.0);
    Some(ui::Rgba { r, g, b, a }.into())
}

impl From<ThemeMode> for PlaygroundTheme {
    fn from(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::Light,
            ThemeMode::Dark => Self::Dark,
        }
    }
}

/// Convert a generated token color into a UI color.
pub fn hsla(color: tokens::Rgba) -> Hsla {
    let [r, g, b, a] = color.to_f32();
    ui::Rgba { r, g, b, a }.into()
}

fn parse_hex_color(value: &str) -> Option<Hsla> {
    let hex = value.strip_prefix('#')?;
    if !hex.is_ascii() {
        return None;
    }
    let channel = |index: usize, width: usize| -> Option<f32> {
        let digits = hex.get(index * width..(index + 1) * width)?;
        let value = u8::from_str_radix(digits, 16).ok()?;
        let value = if width == 1 { value * 17 } else { value };
        Some(f32::from(value) / 255.0)
    };
    let (width, has_alpha) = match hex.len() {
        3 => (1, false),
        4 => (1, true),
        6 => (2, false),
        8 => (2, true),
        _ => return None,
    };
    Some(
        ui::Rgba {
            r: channel(0, width)?,
            g: channel(1, width)?,
            b: channel(2, width)?,
            a: if has_alpha { channel(3, width)? } else { 1.0 },
        }
        .into(),
    )
}

/// Theme colors resolved once per frame from the generated tokens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub theme: PlaygroundTheme,
    /// `--affine-background-primary-color`
    pub background: Hsla,
    /// `--affine-background-secondary-color`
    pub background_secondary: Hsla,
    /// `--affine-background-overlay-panel-color`
    pub panel: Hsla,
    /// `--affine-background-code-block`
    pub code_background: Hsla,
    /// `--affine-text-primary-color`
    pub text_primary: Hsla,
    /// `--affine-text-secondary-color`
    pub text_secondary: Hsla,
    /// `--affine-placeholder-color`
    pub placeholder: Hsla,
    /// `--affine-border-color`
    pub border: Hsla,
    /// `--affine-divider-color`
    pub divider: Hsla,
    /// `--affine-quote-color`
    pub quote: Hsla,
    /// `--affine-link-color`
    pub link: Hsla,
    /// `--affine-icon-color`
    pub icon: Hsla,
    /// `--affine-blue-700`, the list prefix color.
    pub list_marker: Hsla,
    /// `--affine-brand-color`, the checked to-do box.
    pub brand: Hsla,
    /// `--affine-hover-color`
    pub hover: Hsla,
    /// `--affine-v2-layer-background-tertiary`, the embed card border.
    pub card_border: Hsla,
    /// `--affine-edgeless-grid-color`
    pub edgeless_grid: Hsla,
    /// `--affine-pure-white`, ink on saturated presence colors.
    pub on_accent: Hsla,
    /// `--affine-error-color`, destructive actions.
    pub error: Hsla,
    /// `--affine-background-error-color`, the hover fill of destructive actions.
    pub error_background: Hsla,
    /// `--affine-blue-700`, the keyboard focus ring of list rows.
    pub focus_ring: Hsla,
}

impl Palette {
    pub fn new(theme: PlaygroundTheme) -> Self {
        let tokens = theme.tokens();
        let var = |name: &str, fallback: tokens::Rgba| hsla(tokens.color(name).unwrap_or(fallback));
        Self {
            theme,
            background: hsla(tokens.background_primary),
            background_secondary: hsla(tokens.background_secondary),
            panel: hsla(tokens.background_overlay_panel),
            code_background: hsla(tokens.background_code_block),
            text_primary: hsla(tokens.text_primary),
            text_secondary: hsla(tokens.text_secondary),
            placeholder: hsla(tokens.placeholder),
            border: hsla(tokens.border),
            divider: hsla(tokens.divider),
            quote: hsla(tokens.quote),
            link: hsla(tokens.link),
            icon: hsla(tokens.icon),
            list_marker: var("--affine-blue-700", tokens.primary),
            brand: hsla(tokens.brand),
            hover: hsla(tokens.hover),
            card_border: var("--affine-v2-layer-background-tertiary", tokens.border),
            edgeless_grid: hsla(tokens.edgeless_grid),
            on_accent: var("--affine-pure-white", tokens::Rgba::new(255, 255, 255, 255)),
            error: var("--affine-error-color", tokens.icon),
            error_background: var("--affine-background-error-color", tokens.hover),
            focus_ring: var("--affine-blue-700", tokens.primary),
        }
    }
}

type IconLayer = (&'static str, &'static str, Option<u32>);

/// An icon ready to paint through the monochrome or layered duotone SVG renderer.
#[derive(Clone)]
pub struct IconPaint {
    key: SharedString,
    svg: SharedString,
    layers: Option<&'static [IconLayer]>,
    turn: f32,
}

impl IconPaint {
    /// Construct a zero-allocation icon paint directly from a static `ui-tokens` definition.
    pub fn from_def(icon: &'static IconDef) -> Self {
        Self {
            key: SharedString::new_static(icon.name),
            svg: SharedString::new_static(icon.svg),
            layers: ui_tokens::icons::icon_layers(icon.name),
            turn: 0.0,
        }
    }

    /// Construct a zero-allocation icon paint from an inline monochrome SVG document.
    pub fn inline_svg(key: &'static str, svg: &'static str) -> Self {
        Self {
            key: SharedString::new_static(key),
            svg: SharedString::new_static(svg),
            layers: None,
            turn: 0.0,
        }
    }

    /// Return the icon's cache key / registered name.
    #[cfg(test)]
    pub(crate) fn key(&self) -> &str {
        self.key.as_ref()
    }

    /// Return the pre-built monochrome SVG document, or `""` for a missing icon.
    pub fn svg_str(&self) -> &str {
        self.svg.as_ref()
    }

    /// Return a copy of this icon rotated clockwise by `turn` radians around its center.
    pub fn rotated(mut self, turn: f32) -> Self {
        self.turn = turn;
        self
    }

    /// Look a generated icon up by name from `ui-tokens`.
    pub fn named(name: &str) -> Self {
        if let Some(icon) = icon_by_name(name) {
            return Self::from_def(icon);
        }
        Self {
            key: SharedString::from(format!("playground-icon:missing:{name}")),
            svg: SharedString::from(""),
            layers: None,
            turn: 0.0,
        }
    }

    fn paint_with_transform(
        &self,
        bounds: Bounds<Pixels>,
        color: Hsla,
        transformation: TransformationMatrix,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(layers) = self.layers {
            for &(key, data, rgb) in layers {
                let layer_color = rgb
                    .map(|value| {
                        let mut c: Hsla = ui::rgb(value).into();
                        c.a *= color.a;
                        c
                    })
                    .unwrap_or(color);
                let _ = window.paint_svg(
                    bounds,
                    SharedString::new_static(key),
                    Some(data.as_bytes()),
                    transformation,
                    layer_color,
                    cx,
                );
            }
            return;
        }
        if self.svg.is_empty() {
            return;
        }
        let _ = window.paint_svg(
            bounds,
            self.key.clone(),
            Some(self.svg.as_bytes()),
            transformation,
            color,
            cx,
        );
    }

    /// Paint the icon into `bounds`, tinted with `color`.
    /// Layered duotone icons paint each layer with its brand color scaled by `color.a`.
    pub fn paint(&self, bounds: Bounds<Pixels>, color: Hsla, window: &mut Window, cx: &mut App) {
        if self.turn.abs() > 1e-5 {
            self.paint_rotated(bounds, color, self.turn, window, cx);
            return;
        }
        self.paint_with_transform(bounds, color, TransformationMatrix::unit(), window, cx);
    }

    /// Paint the icon into `bounds` turned clockwise by `turn` radians around its center.
    pub fn paint_rotated(
        &self,
        bounds: Bounds<Pixels>,
        color: Hsla,
        turn: f32,
        window: &mut Window,
        cx: &mut App,
    ) {
        let scale = window.scale_factor();
        let center = bounds.center();
        let transformation = TransformationMatrix::unit()
            .translate(center.scale(scale))
            .rotate(ui::radians(turn))
            .translate(center.scale(-scale));
        self.paint_with_transform(bounds, color, transformation, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns `font` with every PostScript name record (name ID 6) renamed to an
    /// unused name ID, keeping the glyphs and the family names.
    fn without_post_script_name(font: &[u8]) -> Vec<u8> {
        let mut out = font.to_vec();
        let be16 = |at: usize| usize::from(u16::from_be_bytes([font[at], font[at + 1]]));
        let be32 = |at: usize| {
            u32::from_be_bytes([font[at], font[at + 1], font[at + 2], font[at + 3]]) as usize
        };
        let record = (0..be16(4))
            .map(|i| 12 + i * 16)
            .find(|&at| &font[at..at + 4] == b"name")
            .expect("name table");
        let name = be32(record + 8);
        for i in 0..be16(name + 2) {
            let name_id = name + 6 + i * 12 + 6;
            if be16(name_id) == 6 {
                out[name_id..name_id + 2].copy_from_slice(&0x7fff_u16.to_be_bytes());
            }
        }
        out
    }

    #[test]
    fn validate_font_bytes_accepts_bundled_fonts_and_rejects_broken_data() {
        let [inter, plex_mono, ..] = bundled_font_bytes();
        let [arabic, hebrew] = bundled_script_font_bytes();
        let html: &[u8] = b"<!doctype html>";
        let no_post_script_name = without_post_script_name(hebrew);
        let no_faces = "font data contains 0 usable faces";
        let cases: [(&str, &[u8], Result<&str, &str>); 8] = [
            ("inter", inter, Ok("Inter")),
            ("plex mono", plex_mono, Ok("IBM Plex Mono")),
            ("arabic", arabic, Ok("Noto Sans Arabic")),
            ("hebrew", hebrew, Ok("Noto Sans Hebrew")),
            ("empty", b"", Err("font data is empty")),
            ("html", html, Err(no_faces)),
            ("truncated", &inter[..1024], Err(no_faces)),
            ("no postscript name", &no_post_script_name, Err(no_faces)),
        ];
        for (name, bytes, expected) in cases {
            match (validate_font_bytes(bytes), expected) {
                (Ok(families), Ok(family)) => {
                    assert!(families.iter().any(|f| f == family), "{name}: {families:?}");
                }
                (Err(err), Err(message)) => assert_eq!(err.to_string(), message, "{name}"),
                (result, _) => panic!("{name}: unexpected {result:?}"),
            }
        }
    }

    #[test]
    fn web_font_queue_clears_on_failure_and_accepts_a_new_attempt() {
        let bundled: Vec<&[u8]> = bundled_font_bytes()
            .into_iter()
            .chain(bundled_script_font_bytes())
            .collect();
        for bytes in &bundled[..3] {
            register_web_font_bytes(bytes.to_vec()).unwrap();
        }
        assert!(register_web_font_bytes(Vec::new()).is_err());
        for bytes in &bundled[..WEB_FONT_COUNT - 1] {
            register_web_font_bytes(bytes.to_vec()).unwrap();
        }
        assert!(check_web_fonts().is_err());
        for bytes in &bundled {
            register_web_font_bytes(bytes.to_vec()).unwrap();
        }
        check_web_fonts().unwrap();
    }

    #[test]
    fn web_font_set_requires_base_faces_and_accepts_optional_editor_serif() {
        let bundled: Vec<Vec<String>> = bundled_font_bytes()
            .into_iter()
            .chain(bundled_script_font_bytes())
            .map(|bytes| validate_font_bytes(bytes).unwrap())
            .collect();
        check_web_font_set(&bundled).unwrap();

        let without_hebrew = &bundled[..WEB_FONT_COUNT - 1];
        assert!(check_web_font_set(without_hebrew).is_err());
        let mut hebrew_replaced = bundled.clone();
        hebrew_replaced[WEB_FONT_COUNT - 1] = bundled[0].clone();
        let err = check_web_font_set(&hebrew_replaced).unwrap_err();
        assert!(err.to_string().contains("Noto Sans Hebrew"), "{err}");
        let serif = vec![crate::block_flow::EditorFontStyle::Serif.family().into()];
        let mut with_serif = bundled;
        with_serif.extend([serif.clone(), serif]);
        check_web_font_set(&with_serif).unwrap();
        with_serif.remove(WEB_FONT_COUNT - 1);
        assert!(check_web_font_set(&with_serif).is_err());
    }

    #[test]
    fn css_colors_resolve_variables_fallbacks_and_hex() {
        let light = PlaygroundTheme::Light;
        let dark = PlaygroundTheme::Dark;

        assert_eq!(
            light.css_var("--affine-text-primary-color"),
            Some(hsla(LIGHT_THEME.text_primary))
        );
        assert_eq!(
            dark.css_color("var(--affine-multi-players-purple)"),
            dark.css_var("--affine-multi-players-purple")
        );
        assert!(dark.css_var("--affine-multi-players-purple").is_some());
        assert_eq!(
            light.css_color("var(--affine-not-a-token, #ff8a00)"),
            light.css_color("#ff8a00")
        );
        assert_eq!(light.css_color("#fff"), light.css_color("#ffffffff"));
        assert_eq!(light.css_color("#12"), None);
        assert_eq!(light.css_color("rebeccapurple"), None);
        assert_eq!(PlaygroundTheme::parse("dark"), Some(dark));
        assert_eq!(dark.toggled(), light);
        assert_eq!(light.palette().theme, light);
        assert_ne!(light.palette().background, dark.palette().background);
    }

    #[test]
    fn palette_semantic_colors_match_their_tokens_in_both_themes() {
        let rgba = |r, g, b| hsla(tokens::Rgba::new(r, g, b, 255));
        for (theme, error, error_background, focus_ring) in [
            (
                PlaygroundTheme::Light,
                rgba(235, 67, 53),
                rgba(253, 236, 235),
                rgba(28, 129, 217),
            ),
            (
                PlaygroundTheme::Dark,
                rgba(188, 54, 42),
                rgba(46, 26, 24),
                rgba(55, 106, 154),
            ),
        ] {
            let palette = theme.palette();
            assert_eq!(palette.error, error, "{theme:?}");
            assert_eq!(palette.error_background, error_background, "{theme:?}");
            assert_eq!(palette.focus_ring, focus_ring, "{theme:?}");
        }
    }

    #[test]
    fn shadow_tokens_expose_compile_time_layers_with_exact_semantics() {
        let light = PlaygroundTheme::Light;
        let dark = PlaygroundTheme::Dark;

        assert_eq!(light.tokens().shadows.len(), 26);
        assert_eq!(dark.tokens().shadows.len(), 26);

        // 3-layer paper shadow in both themes.
        let light_paper = light.shadows("--affine-note-shadow-paper");
        let dark_paper = dark.shadows("--affine-note-shadow-paper");
        assert_eq!(light_paper.len(), 3);
        assert_eq!(dark_paper.len(), 3);
        assert_ne!(light_paper, dark_paper);

        // Inset layer is omitted at generation time, leaving 2 outer layers.
        assert_eq!(light.shadows("--affine-popover-shadow").len(), 2);
        assert_eq!(dark.shadows("--affine-popover-shadow").len(), 2);

        // Hex alpha (#00000024 / #00000052) retains exact f32 channel precision.
        let light_toolbar = light.shadows("--affine-toolbar-shadow");
        let dark_toolbar = dark.shadows("--affine-toolbar-shadow");
        assert_eq!(light_toolbar.len(), 1);
        assert_eq!(dark_toolbar.len(), 1);
        assert_eq!(
            light_toolbar[0].color,
            ui::Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0x24 as f32 / 255.0,
            }
            .into()
        );
        assert_eq!(
            dark_toolbar[0].color,
            ui::Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0x52 as f32 / 255.0,
            }
            .into()
        );

        // Negative spread_radius is preserved.
        let float_btn = light.shadows("--affine-float-button-shadow-1");
        assert_eq!(float_btn.len(), 2);
        assert_eq!(float_btn[0].spread_radius, px(-3.0));
        assert_eq!(float_btn[1].spread_radius, px(-2.0));

        // `unset` and unknown shadow names resolve to empty slices.
        assert!(light.shadows("--affine-button-inner-shadow").is_empty());
        assert!(dark.shadows("--affine-button-inner-shadow").is_empty());
        assert!(light.shadows("--affine-not-a-shadow").is_empty());
    }

    #[test]
    fn palette_error_colors_match_ui_tokens_error_color_in_both_themes() {
        for theme in [PlaygroundTheme::Light, PlaygroundTheme::Dark] {
            let palette = Palette::new(theme);
            let tokens = theme.tokens();
            let expected_error = hsla(
                tokens
                    .color("--affine-error-color")
                    .expect("--affine-error-color token"),
            );
            let expected_bg = hsla(
                tokens
                    .color("--affine-background-error-color")
                    .expect("--affine-background-error-color token"),
            );
            assert_eq!(palette.error, expected_error, "{theme:?} palette.error");
            assert_eq!(
                palette.error_background, expected_bg,
                "{theme:?} palette.error_background"
            );
        }
    }

    #[test]
    fn icons_serialize_to_parseable_monochrome_svg() {
        for name in [
            "CheckBoxCheckSolidIcon",
            "CheckBoxUnIcon",
            "ToggleDownIcon",
            "ToggleRightIcon",
            "LinkIcon",
            "LinkedPageIcon",
            "BoldIcon",
            "ItalicIcon",
            "UnderLineIcon",
            "StrikeThroughIcon",
            "CodeIcon",
            "CopyIcon",
            "DragCursorIcon",
            "TextIcon",
            "Heading1Icon",
            "Heading6Icon",
            "QuoteIcon",
            "DividerIcon",
            "BulletedListIcon",
            "NumberedListIcon",
            "CheckBoxCheckLinearIcon",
            "CodeBlockIcon",
            "MoveLeftIcon",
            "MoveRightIcon",
            "InvisibleIcon",
        ] {
            let icon = icon_by_name(name).unwrap_or_else(|| panic!("icon {name} is generated"));
            let paint = IconPaint::from_def(icon);
            let svg = paint.svg_str();
            assert!(svg.starts_with("<svg "), "{svg}");
            assert!(svg.ends_with("</svg>"), "{svg}");
            assert!(svg.contains("<path "), "{svg}");
            assert!(!svg.contains("currentColor"), "{svg}");
        }
    }

    #[test]
    fn icon_paint_borrows_the_name_and_svg() {
        let icon = icon_by_name("CopyIcon").unwrap();
        let paint = IconPaint::from_def(icon);
        assert_eq!(paint.key.as_ptr(), icon.name.as_ptr());
        assert_eq!(paint.svg.as_ptr(), icon.svg.as_ptr());
    }
}
