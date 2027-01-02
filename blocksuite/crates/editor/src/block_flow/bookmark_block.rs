//! Bookmark card bodies and the host-name helper their address rows use.

use std::borrow::Cow;

use crate::theme::{FONT_SANS, IconPaint, TYPOGRAPHY};

use super::*;

fn fit_single_line(
    window: &ui::Window,
    text: &str,
    style: &InlineStyle,
    max_w: f32,
) -> Option<ui::ShapedLine> {
    if max_w < 1.0 {
        return None;
    }
    let shaped = truncate_to_width(window, text, style, max_w);
    (f32::from(shaped.width()) <= max_w).then_some(shaped)
}

fn take_char_prefix(text: &str, max_chars: usize) -> (&str, bool) {
    match text.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => (&text[..byte_idx], true),
        None => (text, false),
    }
}

/// Clamp `text` to at most two lines within `max_w` without shaping an unbounded tail,
/// appending an ellipsis on line two when truncated.
fn clamp_two_lines(
    window: &ui::Window,
    text: &str,
    style: &InlineStyle,
    max_w: f32,
) -> Option<String> {
    if max_w < 1.0 {
        return None;
    }
    let clean: Cow<'_, str> = if text.contains(['\r', '\n']) {
        Cow::Owned(text.replace(['\r', '\n'], " "))
    } else {
        Cow::Borrowed(text)
    };
    let clean = clean.trim();
    if clean.is_empty() {
        return None;
    }

    // Even narrow glyphs take at least ~2 px at 14 px font size, so this prefix budget covers
    // any single line without scanning a multi-kilobyte tail.
    let char_budget = ((max_w / 2.0).ceil() as usize).clamp(4, 512);
    let (probe1, more1) = take_char_prefix(clean, char_budget);
    let shaped1 = shape(window, probe1, style);
    if !more1 && f32::from(shaped1.width()) <= max_w {
        return Some(clean.to_string());
    }

    let mut boundaries: Vec<usize> = probe1.char_indices().map(|(idx, _)| idx).collect();
    boundaries.push(probe1.len());
    let mut lo = 0usize;
    let mut hi = boundaries.len() - 1;
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let end = boundaries[mid];
        if f32::from(shape(window, &probe1[..end], style).width()) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let split1 = boundaries[lo];
    if split1 == 0 {
        return fit_single_line(window, probe1, style, max_w).map(|s| s.text.to_string());
    }

    let line1_end = if clean[split1..].is_empty() || clean[split1..].starts_with(' ') {
        split1
    } else {
        probe1[..split1]
            .rfind(' ')
            .filter(|&space_idx| space_idx > 0)
            .unwrap_or(split1)
    };
    let line1 = clean[..line1_end].trim_end();
    let rest = clean[line1_end..].trim_start();
    if rest.is_empty() {
        return Some(line1.to_string());
    }

    let (probe2, more2) = take_char_prefix(rest, char_budget + 1);
    let line2 = if more2 {
        let truncated = truncate_to_width(window, probe2, style, max_w);
        if f32::from(truncated.width()) <= max_w && truncated.text.ends_with('\u{2026}') {
            Some(truncated)
        } else {
            let mut with_ellipsis = String::with_capacity(probe2.len() + 3);
            with_ellipsis.push_str(probe2);
            with_ellipsis.push('\u{2026}');
            fit_single_line(window, &with_ellipsis, style, max_w)
        }
    } else {
        fit_single_line(window, probe2, style, max_w)
    };

    match line2 {
        Some(shaped2) => Some(format!("{line1}\n{}", shaped2.text)),
        None => Some(line1.to_string()),
    }
}

impl FlowPass<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn bookmark_body(
        &mut self,
        block_id: &str,
        url: &str,
        title: Option<&str>,
        description: Option<&str>,
        card_style: Option<&str>,
        caption: &str,
        width: f32,
    ) -> BlockBody {
        let style_kind = card_style.unwrap_or("horizontal");
        // Horizontal and list cards span the block; vertical and cube cards keep their own width.
        let (card_w, card_h) = match embed_card_size(style_kind) {
            Some((w, h)) if matches!(style_kind, "vertical" | "cube") => (width.min(w), h),
            Some((_, h)) if style_kind == "list" => (width, h),
            _ => (width, BOOKMARK_HEIGHT),
        };
        // 1px border plus the content's 12px padding.
        let pad = 13.0;
        let inner = (card_w - 2.0 * pad).max(0.0);
        let right_edge = (card_w - pad).max(pad);
        let host = host_name(url);
        let title = title.filter(|title| !title.is_empty()).unwrap_or(host);
        // Without a fetched description the card falls back to the address itself.
        let description = description
            .filter(|description| !description.is_empty())
            .unwrap_or(url);

        let mut prims = vec![Prim::Quad {
            rect: FlowRect::new(0.0, 0.0, card_w, card_h),
            fill: Some(self.palette.background),
            border: Some(self.palette.card_border),
            radius: 8.0,
            dashed: false,
        }];

        let title_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_sm_px,
            600.0,
            self.palette.text_primary,
        );
        let url_style = InlineStyle::new(
            FONT_SANS,
            TYPOGRAPHY.font_xs_px,
            400.0,
            self.palette.text_secondary,
        );
        let url_icon_color = self
            .input
            .theme
            .css_var("--affine-icon-secondary")
            .unwrap_or(self.palette.text_secondary);
        let url_icon_size = 12.0;
        let url_icon_gap = 4.0;

        match style_kind {
            "list" => {
                // `styles.ts:192-218`: single row with title on the left, right-aligned host +
                // 12px `OpenInNewIcon` on the right (`width: 204px`, clamped on narrow cards),
                // and description hidden.
                let list_gap = 4.0;
                let url_slot_w = 204.0_f32.min(inner * 0.45);
                let url_slot_x = right_edge - url_slot_w;
                let mut left_used_right = pad;
                if inner >= 16.0 {
                    prims.push(Prim::Icon {
                        rect: FlowRect::new(pad, (card_h - 16.0) * 0.5, 16.0, 16.0),
                        icon: IconPaint::from_def(&ui_tokens::icons::PUBLISH),
                        color: self.palette.icon,
                    });
                    left_used_right = pad + 16.0;
                }
                let title_x = pad + 16.0 + 8.0;
                let title_avail_w = (url_slot_x - list_gap - title_x).max(0.0);
                if let Some(title_shaped) =
                    fit_single_line(self.window, title, &title_style, title_avail_w)
                {
                    let title_text = title_shaped.text.to_string();
                    let title_w = f32::from(title_shaped.width());
                    prims.push(Prim::Text {
                        x: title_x,
                        y: (card_h - 22.0) * 0.5,
                        layout: self.plain_inline(
                            &title_text,
                            title_style,
                            title_avail_w,
                            22.0,
                            InlineAlign::Left,
                        ),
                        clip: None,
                    });
                    left_used_right = title_x + title_w;
                }
                let open_icon_x = right_edge - url_icon_size;
                if url_slot_w >= url_icon_size && open_icon_x >= left_used_right + list_gap {
                    let url_text_w = (open_icon_x - url_icon_gap - url_slot_x)
                        .min((open_icon_x - url_icon_gap - (left_used_right + list_gap)).max(0.0))
                        .max(0.0);
                    let url_box_x = open_icon_x - url_icon_gap - url_text_w;
                    if let Some(url_shaped) =
                        fit_single_line(self.window, host, &url_style, url_text_w)
                    {
                        let url_text = url_shaped.text.to_string();
                        prims.push(Prim::Text {
                            x: url_box_x,
                            y: (card_h - 20.0) * 0.5,
                            layout: self.plain_inline(
                                &url_text,
                                url_style,
                                url_text_w,
                                20.0,
                                InlineAlign::Right,
                            ),
                            clip: None,
                        });
                    }
                    prims.push(Prim::Icon {
                        rect: FlowRect::new(
                            open_icon_x,
                            (card_h - url_icon_size) * 0.5,
                            url_icon_size,
                            url_icon_size,
                        ),
                        icon: IconPaint::from_def(&ui_tokens::icons::OPEN_IN_NEW),
                        color: url_icon_color,
                    });
                }
            }
            "cube" => {
                // `styles.ts:249-273`: icon stacked above 2-line title, description hidden,
                // host + 12px `OpenInNewIcon` pinned to the bottom padding edge.
                let title_y = pad + 16.0 + 4.0;
                if inner >= 16.0 {
                    prims.push(Prim::Icon {
                        rect: FlowRect::new(pad, pad, 16.0, 16.0),
                        icon: IconPaint::from_def(&ui_tokens::icons::PUBLISH),
                        color: self.palette.icon,
                    });
                }
                if let Some(clamped_title) =
                    clamp_two_lines(self.window, title, &title_style, inner)
                {
                    prims.push(Prim::Text {
                        x: pad,
                        y: title_y,
                        layout: self.plain_inline(
                            &clamped_title,
                            title_style,
                            inner,
                            22.0,
                            InlineAlign::Left,
                        ),
                        clip: Some(FlowRect::new(pad, title_y, inner, 44.0)),
                    });
                }
                let url_y = card_h - pad - 20.0;
                if inner >= url_icon_size {
                    let url_max_w = (inner - url_icon_size - url_icon_gap).max(0.0);
                    if let Some(url_shaped) =
                        fit_single_line(self.window, host, &url_style, url_max_w)
                    {
                        let url_text = url_shaped.text.to_string();
                        let url_layout = self.plain_inline(
                            &url_text,
                            url_style,
                            url_max_w,
                            20.0,
                            InlineAlign::Left,
                        );
                        let icon_x = (pad + url_layout.content_width() + url_icon_gap)
                            .min(right_edge - url_icon_size);
                        prims.push(Prim::Text {
                            x: pad,
                            y: url_y,
                            layout: url_layout,
                            clip: None,
                        });
                        prims.push(Prim::Icon {
                            rect: FlowRect::new(
                                icon_x,
                                url_y + (20.0 - url_icon_size) * 0.5,
                                url_icon_size,
                                url_icon_size,
                            ),
                            icon: IconPaint::from_def(&ui_tokens::icons::OPEN_IN_NEW),
                            color: url_icon_color,
                        });
                    } else {
                        prims.push(Prim::Icon {
                            rect: FlowRect::new(
                                pad,
                                url_y + (20.0 - url_icon_size) * 0.5,
                                url_icon_size,
                                url_icon_size,
                            ),
                            icon: IconPaint::from_def(&ui_tokens::icons::OPEN_IN_NEW),
                            color: url_icon_color,
                        });
                    }
                }
            }
            _ => {
                // `horizontal` / `vertical`: title row, description (2 lines horizontal, 6 lines
                // vertical), and bottom address row with `OpenInNewIcon`.
                if inner >= 16.0 {
                    prims.push(Prim::Icon {
                        rect: FlowRect::new(pad, pad + 3.0, 16.0, 16.0),
                        icon: IconPaint::from_def(&ui_tokens::icons::PUBLISH),
                        color: self.palette.icon,
                    });
                }
                let title_x = pad + 16.0 + 8.0;
                let title_avail_w = (right_edge - title_x).max(0.0);
                if let Some(title_shaped) =
                    fit_single_line(self.window, title, &title_style, title_avail_w)
                {
                    let title_text = title_shaped.text.to_string();
                    prims.push(Prim::Text {
                        x: title_x,
                        y: pad,
                        layout: self.plain_inline(
                            &title_text,
                            title_style,
                            title_avail_w,
                            22.0,
                            InlineAlign::Left,
                        ),
                        clip: None,
                    });
                }

                let description_style = InlineStyle::new(
                    FONT_SANS,
                    TYPOGRAPHY.font_xs_px,
                    400.0,
                    self.palette.text_primary,
                );
                let description_y = pad + 22.0 + 4.0;
                let description_max_h = if style_kind == "vertical" {
                    120.0
                } else {
                    40.0
                };
                if inner >= 1.0
                    && f32::from(shape(self.window, "\u{2026}", &description_style).width())
                        <= inner
                {
                    prims.push(Prim::Text {
                        x: pad,
                        y: description_y,
                        layout: self.plain_inline(
                            description,
                            description_style,
                            inner,
                            20.0,
                            InlineAlign::Left,
                        ),
                        clip: Some(FlowRect::new(pad, description_y, inner, description_max_h)),
                    });
                }

                let url_y = card_h - pad - 20.0;
                if inner >= url_icon_size {
                    let url_max_w = (inner - url_icon_size - url_icon_gap).max(0.0);
                    if let Some(url_shaped) =
                        fit_single_line(self.window, host, &url_style, url_max_w)
                    {
                        let url_text = url_shaped.text.to_string();
                        let url_layout = self.plain_inline(
                            &url_text,
                            url_style,
                            url_max_w,
                            20.0,
                            InlineAlign::Left,
                        );
                        let icon_x = (pad + url_layout.content_width() + url_icon_gap)
                            .min(right_edge - url_icon_size);
                        prims.push(Prim::Text {
                            x: pad,
                            y: url_y,
                            layout: url_layout,
                            clip: None,
                        });
                        prims.push(Prim::Icon {
                            rect: FlowRect::new(
                                icon_x,
                                url_y + (20.0 - url_icon_size) * 0.5,
                                url_icon_size,
                                url_icon_size,
                            ),
                            icon: IconPaint::from_def(&ui_tokens::icons::OPEN_IN_NEW),
                            color: url_icon_color,
                        });
                    } else {
                        prims.push(Prim::Icon {
                            rect: FlowRect::new(
                                pad,
                                url_y + (20.0 - url_icon_size) * 0.5,
                                url_icon_size,
                                url_icon_size,
                            ),
                            icon: IconPaint::from_def(&ui_tokens::icons::OPEN_IN_NEW),
                            color: url_icon_color,
                        });
                    }
                }
            }
        }

        let mut body = BlockBody {
            kind: FlowKind::Bookmark,
            deleted_embed_card: false,
            width,
            height: card_h,
            margin_top: CARD_BLOCK_MARGIN,
            margin_bottom: CARD_BLOCK_MARGIN,
            plain: ui::SharedString::from(title),
            prims,
            text: None,
            prefix: None,
            code_scroll: None,
            attachment_controls: None,
            table_cells: Default::default(),
            caption_slot: None,
        };
        self.push_caption(block_id, &mut body, caption);
        body
    }
}

/// Host of a URL without scheme, credentials, port or path; the input itself if it has none.
pub(super) fn host_name(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if host.starts_with('[') {
        let Some(end) = host.find(']') else {
            return url;
        };
        if host[1..end].parse::<std::net::Ipv6Addr>().is_err() {
            return url;
        }
        let after = &host[end + 1..];
        if !after.is_empty()
            && after.strip_prefix(':').is_none_or(|port| {
                port.is_empty()
                    || !port.bytes().all(|b| b.is_ascii_digit())
                    || port.parse::<u16>().is_err()
            })
        {
            return url;
        }
        &host[..=end]
    } else {
        host.split(':').next().unwrap_or(host)
    };
    if host.is_empty() { url } else { host }
}

#[cfg(test)]
mod tests {
    use blocksuite_playground_doc::{schema::BlockSpec, session::PageDocSession};
    use ui::{AppContext, Application, HeadlessPlatform, WindowOptions};
    use ui_tokens::icons;

    use super::{BlockFlow, FlowInput, Prim};
    use crate::theme::PlaygroundTheme;

    #[test]
    fn bookmark_without_favicon_uses_the_sixteen_pixel_publish_icon() {
        let mut page = PageDocSession::new("test-bookmark", 77).unwrap();
        let mut add = |id, spec, parent| page.add_block(id, spec, parent, None, 1).unwrap();
        add(
            "root",
            BlockSpec::Page {
                title: String::new(),
            },
            None,
        );
        add("note", BlockSpec::Note { xywh: None }, Some("root"));
        add(
            "bookmark",
            BlockSpec::Bookmark {
                url: "https://example.com/".into(),
                title: None,
                description: None,
            },
            Some("note"),
        );
        let snapshot = page.read_page_snapshot().unwrap();
        let input = FlowInput {
            typography: Default::default(),
            snapshot: &snapshot,
            width: 640.0,
            theme: PlaygroundTheme::Light,
            page_titles: &Default::default(),
            images: &Default::default(),
            pdf_previews: None,
            doc_directory: None,
            equation_draft: None,
            env_rev: 0,
            direction: ui::Direction::Ltr,
            locale: ui_i18n::Locale::En,
            form_factor: super::FormFactor::Desktop,
            default_code_line_numbers: None,
            utc_offset_minutes: 0,
            utc_offset_at: None,
        };
        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                let layout = BlockFlow::new().layout(&input, window);
                let card = layout.block("bookmark").unwrap();
                assert!(card.body.prims.iter().any(|prim| {
                    matches!(prim, Prim::Icon { rect, icon, .. }
                        if rect.w == 16.0 && rect.h == 16.0 && icon.key() == icons::PUBLISH.name)
                }));
            })
        })
        .unwrap();
    }

    #[test]
    fn host_name_preserves_ipv6_literals_and_falls_back_on_unclosed_brackets() {
        for (url, expected) in [
            ("http://[::1]:8080/path", "[::1]"),
            ("https://[2001:db8::1]/x?y=1", "[2001:db8::1]"),
            ("https://user:pass@[fe80::1]:443/a#frag", "[fe80::1]"),
            ("http://[::1/path", "http://[::1/path"),
            ("http://[]/path", "http://[]/path"),
            ("http://[::1]extra/x", "http://[::1]extra/x"),
            ("http://[::1]:bad/x", "http://[::1]:bad/x"),
            ("http://[::1]:+80/x", "http://[::1]:+80/x"),
            ("http://[::1]:65535/x", "[::1]"),
            ("http://[::1]:65536/x", "http://[::1]:65536/x"),
            ("http://[::1]:99999/x", "http://[::1]:99999/x"),
            ("http://[::1]:/x", "http://[::1]:/x"),
            ("http://[not-ipv6]/x", "http://[not-ipv6]/x"),
            ("https://example.com:8443/docs", "example.com"),
            ("https://example.com/", "example.com"),
            ("", ""),
        ] {
            assert_eq!(super::host_name(url), expected, "url={url}");
        }
    }

    #[test]
    fn bookmark_card_styles_match_js_fields_open_icon_and_list_non_overlap() {
        use std::collections::{BTreeMap, HashMap};

        use blocksuite_playground_doc::read::{
            BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText,
        };

        let make_snapshot = |style: &str, url: &str| {
            let mut props = BTreeMap::new();
            props.insert("prop:style".into(), serde_json::json!(style));
            PageSnapshot {
                doc_id: format!("bm-{style}"),
                surface_ref_registration: Default::default(),
                root: Some(BlockNode {
                    id: "root".into(),
                    flavour: "affine:page".into(),
                    version: None,
                    content: BlockContent::Page {
                        title: RichText::default(),
                    },
                    props: BTreeMap::new(),
                    children: vec![BlockNode {
                        id: "note".into(),
                        flavour: "affine:note".into(),
                        version: None,
                        content: BlockContent::Note {
                            display_mode: NoteDisplayMode::Both,
                            xywh: String::new(),
                            background: serde_json::Value::Null,
                            hidden: false,
                        },
                        props: BTreeMap::new(),
                        children: vec![BlockNode {
                            id: "bm".into(),
                            flavour: "affine:bookmark".into(),
                            version: None,
                            content: BlockContent::Bookmark {
                                url: url.into(),
                                title: Some("Very Long Bookmark Title For Overlap Check".into()),
                                description: Some("Unique description body text".into()),
                                caption: String::new(),
                            },
                            props,
                            children: Vec::new(),
                        }],
                    }],
                }),
                detached: Vec::new(),
                lookup: Default::default(),
            }
        };

        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        let page_titles = BTreeMap::new();
        let images = HashMap::new();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                for (style, width, url, expect_desc, expect_host) in [
                    (
                        "horizontal",
                        640.0,
                        "https://example.com/guide",
                        true,
                        "example.com",
                    ),
                    (
                        "vertical",
                        640.0,
                        "https://example.com/guide",
                        true,
                        "example.com",
                    ),
                    ("cube", 640.0, "http://[::1]:8080/app", false, "[::1]"),
                    (
                        "list",
                        640.0,
                        "https://[2001:db8::1]/spec",
                        false,
                        "[2001:db8::1]",
                    ),
                    (
                        "list",
                        220.0,
                        "https://sub.domain.example.com/spec",
                        false,
                        "sub.dom",
                    ),
                ] {
                    let snapshot = make_snapshot(style, url);
                    let input = FlowInput {
                        typography: Default::default(),
                        snapshot: &snapshot,
                        width,
                        theme: PlaygroundTheme::Light,
                        page_titles: &page_titles,
                        images: &images,
                        pdf_previews: None,
                        doc_directory: None,
                        equation_draft: None,
                        env_rev: 0,
                        direction: ui::Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: super::FormFactor::Desktop,
                        default_code_line_numbers: None,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    };
                    let layout = BlockFlow::new().layout(&input, window);
                    let card = layout.block("bm").unwrap();
                    let texts: Vec<(f32, f32, f32, String)> = card
                        .body
                        .prims
                        .iter()
                        .filter_map(|p| match p {
                            Prim::Text { x, y, layout, .. } => {
                                let text: String = layout
                                    .pieces
                                    .iter()
                                    .map(|pc| pc.shaped.text.as_ref())
                                    .collect();
                                Some((*x, *y, layout.content_width(), text))
                            }
                            _ => None,
                        })
                        .collect();

                    let has_desc = texts
                        .iter()
                        .any(|(_, _, _, t)| t.contains("Unique description"));
                    assert_eq!(has_desc, expect_desc, "style={style} width={width}");

                    let has_url = texts.iter().any(|(_, _, _, t)| t.contains(expect_host));
                    assert!(
                        has_url,
                        "style={style} width={width} missing host {expect_host:?} in {texts:?}"
                    );

                    let open_icon = card.body.prims.iter().find_map(|p| match p {
                        Prim::Icon { rect, icon, .. } if icon.key() == icons::OPEN_IN_NEW.name => {
                            Some(*rect)
                        }
                        _ => None,
                    });
                    let open_rect = open_icon.unwrap_or_else(|| {
                        panic!("style={style} width={width} missing OpenInNewIcon")
                    });
                    assert_eq!((open_rect.w, open_rect.h), (12.0, 12.0));

                    if style == "cube" {
                        // Icon sits above title text (`styles.ts:256-260`).
                        let publish_y = card
                            .body
                            .prims
                            .iter()
                            .find_map(|p| match p {
                                Prim::Icon { rect, icon, .. }
                                    if icon.key() == icons::PUBLISH.name =>
                                {
                                    Some(rect.y + rect.h)
                                }
                                _ => None,
                            })
                            .unwrap();
                        assert!(
                            texts[0].1 >= publish_y,
                            "cube title must sit below favicon: title_y={} publish_bottom={}",
                            texts[0].1,
                            publish_y
                        );
                    }

                    if style == "list" {
                        assert_eq!(texts.len(), 2, "list style should have title + url only");
                        let (title_x, _, title_w, _) = &texts[0];
                        let (url_x, _, _, _) = &texts[1];
                        assert!(
                            title_x + title_w <= *url_x,
                            "list title overlaps url at width={width}: title_end={} url_x={}",
                            title_x + title_w,
                            url_x
                        );
                        assert!(
                            *url_x + texts[1].2 <= open_rect.x,
                            "list url overlaps OpenInNewIcon at width={width}"
                        );
                    }
                }
            })
        })
        .unwrap();
    }

    #[test]
    fn bookmark_cube_long_title_truncates_to_two_lines_with_ellipsis_in_bounded_time() {
        use std::collections::{BTreeMap, HashMap};

        use blocksuite_playground_doc::read::{
            BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText,
        };

        let mut props = BTreeMap::new();
        props.insert("prop:style".into(), serde_json::json!("cube"));
        let long_title = "LongUnbrokenWord".repeat(125);
        assert_eq!(long_title.len(), 2000);
        let snapshot = PageSnapshot {
            doc_id: "bm-cube-long".into(),
            surface_ref_registration: Default::default(),
            root: Some(BlockNode {
                id: "root".into(),
                flavour: "affine:page".into(),
                version: None,
                content: BlockContent::Page {
                    title: RichText::default(),
                },
                props: BTreeMap::new(),
                children: vec![BlockNode {
                    id: "note".into(),
                    flavour: "affine:note".into(),
                    version: None,
                    content: BlockContent::Note {
                        display_mode: NoteDisplayMode::Both,
                        xywh: String::new(),
                        background: serde_json::Value::Null,
                        hidden: false,
                    },
                    props: BTreeMap::new(),
                    children: vec![BlockNode {
                        id: "bm".into(),
                        flavour: "affine:bookmark".into(),
                        version: None,
                        content: BlockContent::Bookmark {
                            url: "https://example.com/long".into(),
                            title: Some(long_title),
                            description: Some("Hidden in cube".into()),
                            caption: String::new(),
                        },
                        props,
                        children: Vec::new(),
                    }],
                }],
            }),
            detached: Vec::new(),
            lookup: Default::default(),
        };
        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        let page_titles = BTreeMap::new();
        let images = HashMap::new();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                for width in [27.0, 170.0] {
                    let input = FlowInput {
                        typography: Default::default(),
                        snapshot: &snapshot,
                        width,
                        theme: PlaygroundTheme::Light,
                        page_titles: &page_titles,
                        images: &images,
                        pdf_previews: None,
                        doc_directory: None,
                        equation_draft: None,
                        env_rev: 0,
                        direction: ui::Direction::Ltr,
                        locale: ui_i18n::Locale::En,
                        form_factor: super::FormFactor::Desktop,
                        default_code_line_numbers: None,
                        utc_offset_minutes: 0,
                        utc_offset_at: None,
                    };
                    let layout = BlockFlow::new().layout(&input, window);
                    let card = layout.block("bm").unwrap();
                    let title_text = card.body.prims.iter().find_map(|p| match p {
                        Prim::Text { x, y, layout, .. } if *y < 100.0 => Some((*x, layout)),
                        _ => None,
                    });
                    if width == 170.0 {
                        let (x, text_layout) = title_text.expect("cube title at 170px");
                        assert_eq!(
                            text_layout.line_count, 2,
                            "cube long title at 170px should wrap to exactly 2 lines"
                        );
                        assert_eq!(
                            text_layout.pieces.len(),
                            2,
                            "cube long title at 170px should emit 2 line pieces"
                        );
                        let last_piece = text_layout.pieces.last().expect("second line piece");
                        assert!(
                            last_piece.shaped.text.ends_with('\u{2026}'),
                            "cube second line should end with ellipsis, got {:?}",
                            last_piece.shaped.text
                        );
                        assert!(
                            x + text_layout.content_width() <= 170.0 - 12.0 + 0.5,
                            "cube title overflows inner width: right={}",
                            x + text_layout.content_width()
                        );
                    } else if let Some((x, text_layout)) = title_text {
                        assert!(text_layout.line_count <= 2 && text_layout.pieces.len() <= 2);
                        assert!(x + text_layout.content_width() <= width + 0.5);
                    }
                }

                // Exact two-line split checks for LTR word boundaries and pure RTL runs.
                let title_style = super::InlineStyle::new(
                    super::FONT_SANS,
                    super::TYPOGRAPHY.font_sm_px,
                    600.0,
                    ui::black(),
                );
                let ltr_text = "BB BB BBBB";
                let ltr_fit_w =
                    f32::from(super::shape(window, "BB BB", &title_style).width()).ceil();
                let ltr_clamped = super::clamp_two_lines(window, ltr_text, &title_style, ltr_fit_w)
                    .expect("LTR two-line clamp");
                let ltr_lines: Vec<&str> = ltr_clamped.lines().collect();
                assert_eq!(
                    ltr_lines,
                    vec!["BB BB", "BBBB"],
                    "LTR word boundary should keep complete words on line 1 without ellipsis"
                );
                assert!(!ltr_clamped.contains('\u{2026}'));
                assert_eq!(ltr_lines.join(" "), ltr_text);

                let rtl_text = "\u{05D0}".repeat(8);
                let rtl_fit_w =
                    f32::from(super::shape(window, &"\u{05D0}".repeat(5), &title_style).width())
                        .ceil();
                let rtl_clamped =
                    super::clamp_two_lines(window, &rtl_text, &title_style, rtl_fit_w)
                        .expect("RTL two-line clamp");
                let rtl_lines: Vec<&str> = rtl_clamped.lines().collect();
                assert_eq!(
                    rtl_lines.len(),
                    2,
                    "pure RTL title should fill 2 lines instead of collapsing to 1"
                );
                assert!(!rtl_clamped.contains('\u{2026}'));
                assert_eq!(rtl_lines.concat(), rtl_text);
            })
        })
        .unwrap();
    }

    #[test]
    fn bookmark_all_styles_stay_in_bounds_and_non_overlapping_at_narrow_widths() {
        use std::collections::{BTreeMap, HashMap};

        use blocksuite_playground_doc::read::{
            BlockContent, BlockNode, NoteDisplayMode, PageSnapshot, RichText,
        };

        let app = Application::with_platform(HeadlessPlatform::new(800, 600, 1.0))
            .run_embedded(|cx| crate::register_bundled_fonts(cx).unwrap());
        let win = app
            .update(|cx| {
                cx.open_window(WindowOptions::default(), |_, cx| cx.new(|_| ui::EmptyView))
            })
            .unwrap();
        let page_titles = BTreeMap::new();
        let images = HashMap::new();

        app.update(|cx| {
            win.update(cx, |_, window, _| {
                for style in ["horizontal", "vertical", "cube", "list"] {
                    let mut props = BTreeMap::new();
                    props.insert("prop:style".into(), serde_json::json!(style));
                    let snapshot = PageSnapshot {
                        doc_id: format!("bm-narrow-{style}"),
                        surface_ref_registration: Default::default(),
                        root: Some(BlockNode {
                            id: "root".into(),
                            flavour: "affine:page".into(),
                            version: None,
                            content: BlockContent::Page {
                                title: RichText::default(),
                            },
                            props: BTreeMap::new(),
                            children: vec![BlockNode {
                                id: "note".into(),
                                flavour: "affine:note".into(),
                                version: None,
                                content: BlockContent::Note {
                                    display_mode: NoteDisplayMode::Both,
                                    xywh: String::new(),
                                    background: serde_json::Value::Null,
                                    hidden: false,
                                },
                                props: BTreeMap::new(),
                                children: vec![BlockNode {
                                    id: "bm".into(),
                                    flavour: "affine:bookmark".into(),
                                    version: None,
                                    content: BlockContent::Bookmark {
                                        url: "https://sub.domain.example.com/path/to/spec".into(),
                                        title: Some(
                                            "Bookmark Title That Must Fit Safely In Narrow Cards"
                                                .into(),
                                        ),
                                        description: Some(
                                            "Long bookmark description for narrow card geometry"
                                                .into(),
                                        ),
                                        caption: String::new(),
                                    },
                                    props,
                                    children: Vec::new(),
                                }],
                            }],
                        }),
                        detached: Vec::new(),
                        lookup: Default::default(),
                    };

                    for width in [0.0, 20.0, 50.0, 99.0, 220.0, 640.0] {
                        let input = FlowInput {
                            typography: Default::default(),
                            snapshot: &snapshot,
                            width,
                            theme: PlaygroundTheme::Light,
                            page_titles: &page_titles,
                            images: &images,
                            pdf_previews: None,
                            doc_directory: None,
                            equation_draft: None,
                            env_rev: 0,
                            direction: ui::Direction::Ltr,
                            locale: ui_i18n::Locale::En,
                            form_factor: super::FormFactor::Desktop,
                            default_code_line_numbers: None,
                            utc_offset_minutes: 0,
                            utc_offset_at: None,
                        };
                        let layout = BlockFlow::new().layout(&input, window);
                        let card = layout.block("bm").unwrap();
                        let card_w = match style {
                            "cube" => width.min(170.0),
                            "vertical" => width.min(364.0),
                            _ => width,
                        };
                        let boxes: Vec<super::FlowRect> = card
                            .body
                            .prims
                            .iter()
                            .filter_map(|p| match p {
                                Prim::Icon { rect, .. } => Some(*rect),
                                Prim::Text {
                                    x, y, layout, clip, ..
                                } => Some(clip.unwrap_or_else(|| {
                                    super::FlowRect::new(
                                        *x,
                                        *y,
                                        layout.content_width(),
                                        layout.height(),
                                    )
                                })),
                                _ => None,
                            })
                            .collect();

                        for b in &boxes {
                            assert!(
                                b.x >= -0.5 && b.right() <= card_w + 0.5,
                                "style={style} width={width} card_w={card_w}: prim {b:?} out of bounds"
                            );
                        }
                        for i in 0..boxes.len() {
                            for j in (i + 1)..boxes.len() {
                                let a = boxes[i];
                                let b = boxes[j];
                                let disjoint = a.right() <= b.x + 0.5
                                    || b.right() <= a.x + 0.5
                                    || a.bottom() <= b.y + 0.5
                                    || b.bottom() <= a.y + 0.5;
                                assert!(
                                    disjoint,
                                    "style={style} width={width}: prims overlap: a={a:?} b={b:?}"
                                );
                            }
                        }
                    }
                }
            })
        })
        .unwrap();
    }
}
