//! Text templates with named `{placeholder}` arguments.

use std::fmt::{Display, Write};

/// Replace each `{name}` in `template` with the argument of that name.
///
/// `{{` and `}}` give one brace. A placeholder without an argument stays as written.
pub fn fill(template: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(template.len() + 16 * args.len());
    let mut rest = template;
    while let Some(start) = rest.find(['{', '}']) {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        let name_end = tail.strip_prefix('{').and_then(|inner| inner.find('}'));
        let arg = name_end.and_then(|end| {
            let name = &tail[1..=end];
            args.iter()
                .find(|(arg, _)| *arg == name)
                .map(|(_, value)| (end, value))
        });
        match arg {
            Some((end, value)) => {
                // Writing to a `String` does not fail.
                let _ = write!(out, "{value}");
                rest = &tail[end + 2..];
            }
            None => {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::fill;

    #[test]
    fn fill_replaces_named_placeholders() {
        for (template, expected) in [
            ("{count} selected", "3 selected"),
            ("{name} · {count}", "Ana · 3"),
            ("{{count}} {count}", "{count} 3"),
            ("}} {", "} {"),
            ("{missing} {count", "{missing} {count"),
            ("", ""),
            ("已选择 {count} 篇", "已选择 3 篇"),
        ] {
            assert_eq!(fill(template, &[("count", &3), ("name", &"Ana")]), expected);
        }
    }
}
