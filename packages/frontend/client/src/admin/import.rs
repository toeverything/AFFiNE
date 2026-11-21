//! The account import file: RFC 4180 CSV with the columns `Username,Email,Password`.

use std::{collections::HashMap, iter::Peekable, str::Chars};

use super::{NewUser, PasswordLimits};

/// The largest number of columns of an import row.
const IMPORT_COLUMNS: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportIssue {
    /// The row breaks the CSV syntax or has more than three columns.
    Malformed,
    InvalidEmail,
    DuplicateEmail,
    InvalidPassword,
}

/// One data row of an account import file. Its `Debug` output hides the password, because
/// `NewUser` prints it redacted.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportRow {
    /// The line number in the file where the row starts, from 1.
    pub line: usize,
    pub user: NewUser,
    pub issue: Option<ImportIssue>,
}

/// Whether `email` has the shape of an address: one `@`, a local part, and a domain with a dot
/// that neither starts nor ends the domain. The server checks the address again.
pub fn is_plausible_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !email.chars().any(char::is_whitespace)
}

/// One CSV record and the line where it starts. `None` fields mark a syntax error.
struct Record {
    line: usize,
    fields: Option<Vec<String>>,
}

/// Whether a record break (`\n` or `\r\n`) comes next.
fn at_break(chars: &Peekable<Chars<'_>>) -> bool {
    let mut ahead = chars.clone();
    match ahead.next() {
        Some('\n') => true,
        Some('\r') => ahead.next() == Some('\n'),
        _ => false,
    }
}

/// Skip the rest of a broken record.
fn skip_line(chars: &mut Peekable<Chars<'_>>, line: &mut usize) {
    for c in chars.by_ref() {
        if c == '\n' {
            *line += 1;
            return;
        }
    }
}

/// Split `text` into RFC 4180 records. Outside quotes, `\n` and `\r\n` end a record. A quoted
/// field may hold commas, line breaks, and `""` for one quote, and keeps every `\r` and `\n` as
/// written. A quote inside an unquoted field, text after a closing quote, and an unclosed quote
/// break the record.
fn records(text: &str) -> Vec<Record> {
    let mut chars = text.chars().peekable();
    let mut line = 1;
    let mut out = Vec::new();
    while chars.peek().is_some() {
        let start = line;
        let mut fields = Vec::new();
        let mut valid = true;
        loop {
            let mut field = String::new();
            if chars.next_if_eq(&'"').is_some() {
                let mut closed = false;
                while let Some(c) = chars.next() {
                    match c {
                        '"' if chars.next_if_eq(&'"').is_some() => field.push('"'),
                        '"' => {
                            closed = true;
                            break;
                        }
                        '\n' => {
                            line += 1;
                            field.push('\n');
                        }
                        c => field.push(c),
                    }
                }
                valid &= closed;
            } else {
                while !at_break(&chars) {
                    let Some(c) = chars.next_if(|c| *c != ',') else {
                        break;
                    };
                    valid &= c != '"';
                    field.push(c);
                }
            }
            fields.push(field);
            if at_break(&chars) {
                chars.next_if_eq(&'\r');
                chars.next();
                line += 1;
                break;
            }
            match chars.next() {
                Some(',') => {}
                None => break,
                Some(_) => {
                    valid = false;
                    skip_line(&mut chars, &mut line);
                    break;
                }
            }
        }
        out.push(Record {
            line: start,
            fields: valid.then_some(fields),
        });
    }
    out
}

/// Read an account import file.
///
/// The first record is the header. Blank lines and rows without an email are skipped. The name
/// and the email lose the spaces around them; the password keeps every character. An email that
/// occurs twice (without regard to case) marks each of its rows. An empty password is absent
/// and valid; another password must fit `limits`.
pub fn parse_user_import_csv(text: &str, limits: PasswordLimits) -> Vec<ImportRow> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows: Vec<ImportRow> = records(text)
        .into_iter()
        .skip(1)
        .filter_map(|record| {
            let Some(fields) = record
                .fields
                .filter(|fields| fields.len() <= IMPORT_COLUMNS)
            else {
                return Some(ImportRow {
                    line: record.line,
                    user: NewUser {
                        email: String::new(),
                        name: None,
                        password: None,
                    },
                    issue: Some(ImportIssue::Malformed),
                });
            };
            let mut fields = fields.into_iter();
            let name = fields.next().map(|name| name.trim().to_owned());
            let email = fields.next().map(|email| email.trim().to_owned());
            let password = fields.next().filter(|password| !password.is_empty());
            Some(ImportRow {
                line: record.line,
                user: NewUser {
                    email: email.filter(|email| !email.is_empty())?,
                    name: name.filter(|name| !name.is_empty()),
                    password,
                },
                issue: None,
            })
        })
        .collect();
    let mut counts = HashMap::<String, usize>::new();
    for row in rows.iter().filter(|row| row.issue.is_none()) {
        *counts.entry(row.user.email.to_lowercase()).or_default() += 1;
    }
    for row in rows.iter_mut().filter(|row| row.issue.is_none()) {
        row.issue = if !is_plausible_email(&row.user.email) {
            Some(ImportIssue::InvalidEmail)
        } else if counts
            .get(&row.user.email.to_lowercase())
            .is_some_and(|count| *count > 1)
        {
            Some(ImportIssue::DuplicateEmail)
        } else if row.user.password.as_deref().is_some_and(|password| {
            let length = password.chars().count();
            length < limits.min_length as usize || length > limits.max_length as usize
        }) {
            Some(ImportIssue::InvalidPassword)
        } else {
            None
        };
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: PasswordLimits = PasswordLimits {
        min_length: 8,
        max_length: 32,
    };

    fn summary(text: &str) -> Vec<(usize, String, Option<ImportIssue>)> {
        parse_user_import_csv(text, LIMITS)
            .into_iter()
            .map(|row| (row.line, row.user.email, row.issue))
            .collect()
    }

    #[test]
    fn import_rows_carry_their_line_and_issue() {
        let text = "\u{feff}Username,Email,Password\r\n\
                    Lin,lin@example.com,\r\n\
                    \n\
                    ,bad-address,\n\
                    Ada,ada@example.com,short\n\
                    Dup,dup@example.com,\n\
                    Dup2,DUP@example.com,longenough\n\
                    NoMail,,\n\
                    Max,max@example.com,longenough";
        let issue = |line, email: &str, issue| (line, email.to_owned(), issue);
        assert_eq!(
            summary(text),
            [
                issue(2, "lin@example.com", None),
                issue(4, "bad-address", Some(ImportIssue::InvalidEmail)),
                issue(5, "ada@example.com", Some(ImportIssue::InvalidPassword)),
                issue(6, "dup@example.com", Some(ImportIssue::DuplicateEmail)),
                issue(7, "DUP@example.com", Some(ImportIssue::DuplicateEmail)),
                issue(9, "max@example.com", None),
            ]
        );
        assert!(summary("Username,Email,Password").is_empty());
    }

    #[test]
    fn quoted_fields_keep_commas_quotes_line_breaks_and_password_spaces() {
        let text = "Username,Email,Password\n\
                    \"Lin, Jr.\",lin@example.com,\"abcdefgh,xyz\"\n\
                    \"Say \"\"hi\"\"\",ada@example.com,\"pass\"\"word\"\n\
                    \"Two\nlines\",max@example.com,  padded pass  \n\
                    Kai,kai@example.com,\"  quoted padded  \"";
        let rows = parse_user_import_csv(text, LIMITS);
        let found: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row.line,
                    row.user.name.as_deref(),
                    row.user.password.as_deref(),
                    row.issue,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (2, Some("Lin, Jr."), Some("abcdefgh,xyz"), None),
                (3, Some("Say \"hi\""), Some("pass\"word"), None),
                (4, Some("Two\nlines"), Some("  padded pass  "), None),
                (6, Some("Kai"), Some("  quoted padded  "), None),
            ]
        );
    }

    #[test]
    fn crlf_file_keeps_quoted_line_breaks_and_the_next_row_line() {
        let text = "Username,Email,Password\r\n\
                    Lin,lin@example.com,\"pass\r\nword-1\nend\r\"\r\n\
                    Ada,ada@example.com,longenough\r\n";
        let rows = parse_user_import_csv(text, LIMITS);
        let found: Vec<_> = rows
            .iter()
            .map(|row| {
                (
                    row.line,
                    row.user.email.as_str(),
                    row.user.password.as_deref().map(str::as_bytes),
                    row.issue,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    2,
                    "lin@example.com",
                    Some(&b"pass\r\nword-1\nend\r"[..]),
                    None
                ),
                (5, "ada@example.com", Some(&b"longenough"[..]), None),
            ]
        );
    }

    #[test]
    fn broken_rows_are_malformed_and_do_not_stop_the_file() {
        let text = "Username,Email,Password\n\
                    Lin,lin@example.com,pass\"word\n\
                    \"Ada\"x,ada@example.com,\n\
                    A,a@example.com,password1,extra\n\
                    Max,max@example.com,\n\
                    \"Open,open@example.com,";
        let issue = |line, email: &str, issue| (line, email.to_owned(), issue);
        assert_eq!(
            summary(text),
            [
                issue(2, "", Some(ImportIssue::Malformed)),
                issue(3, "", Some(ImportIssue::Malformed)),
                issue(4, "", Some(ImportIssue::Malformed)),
                issue(5, "max@example.com", None),
                issue(6, "", Some(ImportIssue::Malformed)),
            ]
        );
    }

    #[test]
    fn email_shape_check() {
        for (email, plausible) in [
            ("lin@example.com", true),
            ("lin@example", false),
            ("@example.com", false),
            ("lin@.example.com", false),
            ("lin@example.com.", false),
            ("lin@@example.com", false),
            ("lin @example.com", false),
            ("lin", false),
        ] {
            assert_eq!(is_plausible_email(email), plausible, "{email}");
        }
    }

    #[test]
    fn import_row_debug_hides_the_password() {
        let rows = parse_user_import_csv("U,E,P\nLin,lin@example.com,\"p8-secret!\"", LIMITS);
        let shown = format!("{rows:?}");
        assert!(!shown.contains("p8-secret!"), "{shown}");
    }
}
