//! SVG path data (`d`) for the Slash tooltip figures, traced into a `ui::PathBuilder`.

use ui::{PathBuilder, Pixels, Point, point, px};

/// Feed SVG path data (`M L H V C S Q T A Z`, absolute and relative) into `builder`,
/// offset by `origin`. Unknown commands and malformed numbers end the path early and
/// return `false`.
pub(super) fn trace_svg_path(builder: &mut PathBuilder, d: &str, origin: Point<Pixels>) -> bool {
    let mut tokens = PathTokens {
        rest: d,
        pending: None,
    };
    let at = |x: f32, y: f32| origin + point(px(x), px(y));
    let (mut cur, mut start) = ((0.0_f32, 0.0_f32), (0.0_f32, 0.0_f32));
    // The reflected control point of the previous curve, for `S` and `T`.
    let mut last_ctrl: Option<(char, (f32, f32))> = None;
    let mut command = 'M';
    while let Some(token) = tokens.next_command_or_number() {
        if let PathToken::Command(c) = token {
            command = c;
            if matches!(c, 'Z' | 'z') {
                builder.close();
                cur = start;
                last_ctrl = None;
                continue;
            }
        } else {
            tokens.push_back(token);
        }
        let rel = command.is_ascii_lowercase();
        let base = if rel { cur } else { (0.0, 0.0) };
        let pt = |tokens: &mut PathTokens<'_>| -> Option<(f32, f32)> {
            Some((base.0 + tokens.number()?, base.1 + tokens.number()?))
        };
        match command.to_ascii_uppercase() {
            'M' => {
                let Some(p) = pt(&mut tokens) else {
                    return false;
                };
                builder.move_to(at(p.0, p.1));
                (cur, start) = (p, p);
                // Further pairs after a move are lines.
                command = if rel { 'l' } else { 'L' };
                last_ctrl = None;
            }
            'L' => {
                let Some(p) = pt(&mut tokens) else {
                    return false;
                };
                builder.line_to(at(p.0, p.1));
                cur = p;
                last_ctrl = None;
            }
            'H' => {
                let Some(x) = tokens.number() else {
                    return false;
                };
                cur.0 = if rel { cur.0 + x } else { x };
                builder.line_to(at(cur.0, cur.1));
                last_ctrl = None;
            }
            'V' => {
                let Some(y) = tokens.number() else {
                    return false;
                };
                cur.1 = if rel { cur.1 + y } else { y };
                builder.line_to(at(cur.0, cur.1));
                last_ctrl = None;
            }
            'C' | 'S' => {
                let c1 = if command.eq_ignore_ascii_case(&'C') {
                    let Some(c1) = pt(&mut tokens) else {
                        return false;
                    };
                    c1
                } else {
                    match last_ctrl {
                        Some(('C', c)) => (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1),
                        _ => cur,
                    }
                };
                let (Some(c2), Some(p)) = (pt(&mut tokens), pt(&mut tokens)) else {
                    return false;
                };
                builder.cubic_bezier_to(at(p.0, p.1), at(c1.0, c1.1), at(c2.0, c2.1));
                cur = p;
                last_ctrl = Some(('C', c2));
            }
            'Q' | 'T' => {
                let c = if command.eq_ignore_ascii_case(&'Q') {
                    let Some(c) = pt(&mut tokens) else {
                        return false;
                    };
                    c
                } else {
                    match last_ctrl {
                        Some(('Q', c)) => (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1),
                        _ => cur,
                    }
                };
                let Some(p) = pt(&mut tokens) else {
                    return false;
                };
                builder.curve_to(at(p.0, p.1), at(c.0, c.1));
                cur = p;
                last_ctrl = Some(('Q', c));
            }
            'A' => {
                let (Some(rx), Some(ry), Some(rotation), Some(large), Some(sweep)) = (
                    tokens.number(),
                    tokens.number(),
                    tokens.number(),
                    tokens.flag(),
                    tokens.flag(),
                ) else {
                    return false;
                };
                let Some(p) = pt(&mut tokens) else {
                    return false;
                };
                builder.arc_to(
                    point(px(rx), px(ry)),
                    px(rotation),
                    large,
                    sweep,
                    at(p.0, p.1),
                );
                cur = p;
                last_ctrl = None;
            }
            _ => return false,
        }
    }
    true
}

#[derive(Clone, Copy)]
enum PathToken {
    Command(char),
    Number(f32),
}

struct PathTokens<'a> {
    rest: &'a str,
    /// A number [`Self::next_command_or_number`] read where a command could start.
    pending: Option<f32>,
}

impl<'a> PathTokens<'a> {
    fn skip_separators(&mut self) {
        self.rest = self
            .rest
            .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
    }

    fn next_command_or_number(&mut self) -> Option<PathToken> {
        self.skip_separators();
        let c = self.rest.chars().next()?;
        if c.is_ascii_alphabetic() && c != 'e' && c != 'E' {
            self.rest = &self.rest[1..];
            return Some(PathToken::Command(c));
        }
        self.number().map(PathToken::Number)
    }

    /// Put a number read by [`Self::next_command_or_number`] back. Only numbers are pushed
    /// back, and the parser reads them again with [`Self::number`].
    fn push_back(&mut self, token: PathToken) {
        if let PathToken::Number(n) = token {
            self.pending = Some(n);
        }
    }

    fn number(&mut self) -> Option<f32> {
        if let Some(n) = self.pending.take() {
            return Some(n);
        }
        self.skip_separators();
        let bytes = self.rest.as_bytes();
        let mut end = 0;
        let mut seen_dot = false;
        let mut seen_exp = false;
        while let Some(&b) = bytes.get(end) {
            let ok = match b {
                b'0'..=b'9' => true,
                b'+' | b'-' => end == 0 || matches!(bytes[end - 1], b'e' | b'E'),
                b'.' if !seen_dot && !seen_exp => {
                    seen_dot = true;
                    true
                }
                b'e' | b'E' if !seen_exp && end > 0 => {
                    seen_exp = true;
                    true
                }
                _ => false,
            };
            if !ok {
                break;
            }
            end += 1;
        }
        let value = self.rest.get(..end)?.parse().ok()?;
        self.rest = &self.rest[end..];
        Some(value)
    }

    /// An arc flag, which may be written without a separator (`a1 1 0 01 2 2`).
    fn flag(&mut self) -> Option<bool> {
        self.skip_separators();
        let c = self.rest.chars().next()?;
        self.rest = &self.rest[1..];
        match c {
            '0' => Some(false),
            '1' => Some(true),
            _ => None,
        }
    }
}

#[cfg(test)]
pub(super) fn svg_path_is_complete(d: &str) -> bool {
    trace_svg_path(&mut PathBuilder::fill(), d, point(px(0.0), px(0.0)))
}
