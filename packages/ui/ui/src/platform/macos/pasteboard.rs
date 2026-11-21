use std::{ffi::CStr, path::PathBuf, ptr::NonNull};

use objc2::{class, msg_send, rc::Retained};
#[expect(deprecated, reason = "Preserve the file-copy pasteboard format")]
use objc2_app_kit::NSFilenamesPboardType;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardNameFind, NSPasteboardTypeHTML as HTML,
    NSPasteboardTypePNG as PNG_TYPE, NSPasteboardTypeString as TEXT, NSPasteboardTypeTIFF as TIFF,
};
use objc2_foundation::{NSArray, NSData, NSString, ns_string};
use strum::IntoEnumIterator as _;

use crate::{
    ClipboardEntry, ClipboardItem, ClipboardString, ExternalPaths, Image, ImageFormat, hash,
};

const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

pub struct Pasteboard(Retained<NSPasteboard>);

impl Pasteboard {
    pub fn general() -> Option<Self> {
        let board = unsafe { msg_send![class!(NSPasteboard), generalPasteboard] };
        Option::map(board, Self)
    }

    pub fn find() -> Option<Self> {
        let board =
            unsafe { msg_send![class!(NSPasteboard), pasteboardWithName: NSPasteboardNameFind] };
        Option::map(board, Self)
    }

    pub fn read(&self) -> Option<ClipboardItem> {
        #[expect(deprecated, reason = "Preserve the file-copy pasteboard format")]
        let files = unsafe { self.0.propertyListForType(NSFilenamesPboardType) };
        let paths = files
            .and_then(|files| files.downcast::<NSArray>().ok())
            .into_iter()
            .flatten()
            .filter_map(|file| {
                let path = file.downcast_ref::<NSString>()?.UTF8String();
                let path = NonNull::new(path.cast_mut())?;
                let text = unsafe { CStr::from_ptr(path.as_ptr()) }.to_string_lossy();
                Some(PathBuf::from(text.into_owned()))
            })
            .collect::<smallvec::SmallVec<_>>();
        let (string, rich) = self.read_string();
        let first = match paths.is_empty() {
            false => Some(ClipboardEntry::ExternalPaths(ExternalPaths(paths))),
            true if !rich => ImageFormat::iter().find_map(|format| self.read_image(format)),
            _ => None,
        };
        let string = string.map(ClipboardEntry::String);
        let entries: Vec<_> = first.into_iter().chain(string).collect();
        (!entries.is_empty()).then_some(ClipboardItem { entries })
    }

    fn read_image(&self, format: ImageFormat) -> Option<ClipboardEntry> {
        let kind = image_type(format);
        self.0.types()?.containsObject(kind).then_some(())?;
        let data = self.0.dataForType(kind)?;
        let allowed = 1..=MAX_IMAGE_BYTES;
        let bytes = allowed.contains(&data.len()).then(|| data.to_vec())?;
        let id = hash(&bytes);
        Some(ClipboardEntry::Image(Image { format, bytes, id }))
    }

    fn read_string(&self) -> (Option<ClipboardString>, bool) {
        let data = |kind| self.0.dataForType(kind).map(|data| data.to_vec());
        let utf8 = |kind| String::from_utf8(data(kind)?).ok();
        let html = utf8(unsafe { HTML });
        let bytes = data(unsafe { TEXT });
        if bytes.is_none() && html.is_none() {
            return (None, false);
        }
        let text = String::from_utf8_lossy(bytes.as_deref().unwrap_or(&[])).into_owned();
        let hash = ClipboardString::text_hash(&text).to_be_bytes();
        let matching = data(ns_string!("zed-text-hash")).as_deref() == Some(hash.as_slice());
        let metadata = matching.then(|| utf8(ns_string!("zed-metadata"))).flatten();
        let rich = metadata.is_some() || html.as_deref().is_some_and(html_has_visible_text);
        let json = |html| serde_json::json!({"text/html":html}).to_string();
        let metadata = metadata.or_else(|| html.map(json));
        (Some(ClipboardString { text, metadata }), rich)
    }

    pub fn write(&self, item: ClipboardItem) {
        let entries = item.entries;
        if matches!(entries.as_slice(), [ClipboardEntry::ExternalPaths(_)]) {
            return;
        }
        self.0.clearContents();
        match entries.as_slice() {
            [] => {}
            [ClipboardEntry::String(string)] => self.write_plaintext(string),
            [ClipboardEntry::Image(image)] => self.set_data(image_type(image.format), &image.bytes),
            _ => {
                let mut combined = ClipboardString::new(String::new());
                for entry in entries {
                    if let ClipboardEntry::String(text) = entry {
                        combined.text.push_str(&text.text);
                        combined.metadata = combined.metadata.or(text.metadata);
                    }
                }
                self.write_plaintext(&combined);
            }
        }
    }

    fn set_data(&self, kind: &NSString, bytes: &[u8]) {
        self.0
            .setData_forType(Some(&NSData::with_bytes(bytes)), kind);
    }

    fn write_plaintext(&self, string: &ClipboardString) {
        self.set_data(unsafe { TEXT }, string.text.as_bytes());
        let Some(meta) = &string.metadata else { return };
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(meta)
            && let Some(html) = value["text/html"].as_str()
        {
            self.set_data(unsafe { HTML }, html.as_bytes());
        }
        let hash = ClipboardString::text_hash(&string.text).to_be_bytes();
        self.set_data(ns_string!("zed-text-hash"), &hash);
        self.set_data(ns_string!("zed-metadata"), meta.as_bytes());
    }
}

fn html_has_visible_text(mut html: &str) -> bool {
    let has_name = |tag: &str, name: &str| {
        let prefix = tag.get(..name.len());
        let next = tag.as_bytes().get(name.len());
        let matches = prefix.is_some_and(|prefix| prefix.eq_ignore_ascii_case(name));
        matches && next.is_none_or(|byte| b" \t\n\r\x0c/>".contains(byte))
    };
    loop {
        html = html.trim_start();
        if let Some(tail) = skip_space_entity(html) {
            html = tail;
            continue;
        }
        if let Some(comment) = html.strip_prefix("<!--") {
            html = comment.split_once("-->").map_or("", |(_, tail)| tail);
            continue;
        }
        let valid = |b: &u8| b.is_ascii_alphabetic() || b"/!".contains(b);
        if !matches!(html.as_bytes(), [b'<', first, ..] if valid(first)) {
            return !html.is_empty();
        }
        let tag = &html[1..];
        let mut quote = None;
        let end = tag.find(|ch| {
            if matches!(ch, '\'' | '"') && quote.is_none_or(|open| ch == open) {
                quote = quote.xor(Some(ch));
            }
            ch == '>' && quote.is_none()
        });
        let Some(end) = end else { return false };
        html = &tag[end + 1..];
        let tag = &tag[..end];
        let hidden = ["style", "script", "title"];
        let name = hidden.into_iter().find(|name| has_name(tag, name));
        if let Some(name) = name.filter(|_| !tag.ends_with('/')) {
            let mut ends = html.match_indices("</");
            let end = ends.find(|(i, _)| has_name(&html[i + 2..], name));
            html = end.map_or("", |(i, _)| &html[i..]);
        }
    }
}

fn skip_space_entity(html: &str) -> Option<&str> {
    let (entity, tail) = html.strip_prefix('&')?.split_once(';')?;
    let named = ["nbsp", "ensp", "emsp", "thinsp", "Tab", "NewLine"];
    let (digits, radix) = match entity.as_bytes() {
        [b'#', b'x' | b'X', ..] => (&entity[2..], 16),
        [b'#', ..] => (&entity[1..], 10),
        _ => return named.contains(&entity).then_some(tail),
    };
    let code = u32::from_str_radix(digits, radix).ok()?;
    let space = char::from_u32(code)?.is_whitespace();
    (space && !digits.starts_with('+')).then_some(tail)
}

fn image_type(format: ImageFormat) -> &'static NSString {
    match format {
        ImageFormat::Png => unsafe { PNG_TYPE },
        ImageFormat::Tiff => unsafe { TIFF },
        ImageFormat::Jpeg => ns_string!("public.jpeg"),
        ImageFormat::Gif => ns_string!("com.compuserve.gif"),
        ImageFormat::Webp => ns_string!("org.webmproject.webp"),
        ImageFormat::Bmp => ns_string!("com.microsoft.bmp"),
        ImageFormat::Svg => ns_string!("public.svg-image"),
        ImageFormat::Ico => ns_string!("com.microsoft.ico"),
        // https://en.wikipedia.org/w/index.php?title=Netpbm&oldid=1336679433
        ImageFormat::Pnm => ns_string!("public.pbm"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // One white pixel.
    const PNG: &[u8] =
        b"\x89\x50\x4e\x47\x0d\x0a\x1a\x0a\x00\x00\x00\x0d\x49\x48\x44\x52\x00\x00\x00\x01\x00\x00\
        \x00\x01\x08\x00\x00\x00\x00\x3a\x7e\x9b\x55\x00\x00\x00\x0a\x49\x44\x41\x54\x78\x9c\x63\
        \xf8\x0f\x00\x01\x01\x01\x00\xb1\x38\xf6\x14\x00\x00\x00\x00\x49\x45\x4e\x44\xae\x42\x60\
        \x82";

    static PBOARD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct PrivateBoard(Pasteboard, std::sync::MutexGuard<'static, ()>);

    impl Drop for PrivateBoard {
        fn drop(&mut self) {
            let () = unsafe { msg_send![&*self.0.0, releaseGlobally] };
        }
    }

    fn private_board() -> PrivateBoard {
        let guard = PBOARD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let board = unsafe { msg_send![class!(NSPasteboard), pasteboardWithUniqueName] };
        PrivateBoard(Pasteboard(board), guard)
    }

    #[test]
    fn an_image_comes_before_its_name_and_rich_text_keeps_its_html() {
        let url = "https://example.com/photo.png";
        let payload = "A".repeat(1024 * 1024);
        let large = format!(r#"<img src="data:image/png;base64,{payload}">"#);
        #[rustfmt::skip]
        let cases = [
            ("", false, true), ("<b>x</b>", false, false), ("a < b", false, false), ("< 5", false, false), ("<img>", true, false),
            (r#"<meta charset="utf-8"><style>img{max-width:100%}</style><!-- copied --><img src="https://example.com/photo.png">"#, false, true),
            (r#"<p>Caption</p><img src="https://example.com/photo.png">"#, false, false), ("&nbsp;Caption", false, false),
            (&large, false, true), (r#"<span class="Apple-converted-space">&nbsp;</span><img>"#, false, true),
            ("<title/>Hello", false, false), ("<img>&#160;", false, true), ("\u{00a0}<img>", false, true), ("<img>&#xA0;", false, true),
            ("<head><!-- </head> --><title>Photo</title></head><body><img></body>", false, true),
            ("<head><title>Photo</title><body><b>Caption</b><img></body>", false, false),
            ("<head><title>Photo</title></head><body><b>Caption</b><img></body>", false, false),
        ];
        for (html, internal, image_first) in cases {
            let board = private_board();
            let mut value = serde_json::json!({"text/html":html});
            board.0.set_data(unsafe { TEXT }, url.as_bytes());
            if internal {
                value["reference"] = "page-id".into();
                let item = ClipboardItem::new_string_with_json_metadata(url.into(), &value);
                board.0.write(item);
            } else if !html.is_empty() {
                board.0.set_data(unsafe { HTML }, html.as_bytes());
            }
            board.0.set_data(unsafe { PNG_TYPE }, PNG);
            let mut entries = board.0.read().unwrap().entries;
            board.0.set_data(unsafe { TEXT }, b"updated");
            let changed = board.0.read_string().0;
            let ClipboardEntry::String(text) = entries.pop().unwrap() else {
                panic!("missing text")
            };
            assert_eq!(entries.len(), usize::from(image_first));
            assert!(entries.iter().all(is_png));
            assert_eq!(text.text, url);
            assert_eq!(text.metadata, (!html.is_empty()).then(|| value.to_string()));
            if internal {
                let fallback = serde_json::json!({"text/html":html}).to_string();
                assert_eq!(changed.unwrap().metadata, Some(fallback));
            }
        }
    }

    fn is_png(entry: &ClipboardEntry) -> bool {
        matches!(entry, ClipboardEntry::Image(i) if i.format == ImageFormat::Png && i.bytes == PNG)
    }

    #[test]
    fn empty_and_oversized_tiffs_do_not_block_a_png() {
        let tiff = unsafe { TIFF };
        for size in [0, 33 * 1024 * 1024] {
            let board = private_board();
            board.0.set_data(tiff, &vec![0; size]);
            board.0.set_data(unsafe { PNG_TYPE }, PNG);
            let len = board.0.0.dataForType(tiff).map(|data| data.len());
            let mut formats = [ImageFormat::Tiff, ImageFormat::Png].into_iter();
            let image = formats.find_map(|format| board.0.read_image(format));
            assert_eq!(len, Some(size));
            assert!(image.as_ref().is_some_and(is_png));
        }
    }
}
