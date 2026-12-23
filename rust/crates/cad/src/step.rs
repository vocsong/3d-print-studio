//! Screens the text of a STEP file before the CAD library sees it.
//!
//! Only one self-contained block of data is allowed. Anything that names another file, a
//! document or a web address is refused, as is a file with missing or repeated parts.

use crate::{CadError, MAX_FILE_BYTES};
use std::collections::HashSet;

const MAX_TOKENS: usize = 2_200_000;
const MAX_TOKENS_IN_RECORD: usize = 8192;
const MAX_TOKEN_BYTES: usize = 16_384;
const MAX_NESTING: usize = 32;
const MAX_ENTITIES: usize = 160_000;
const HEADER: [&str; 3] = ["FILE_DESCRIPTION", "FILE_NAME", "FILE_SCHEMA"];

#[derive(Debug, Clone, Copy, PartialEq)]
enum Token<'a> {
    /// A name such as `CARTESIAN_POINT` or `ISO-10303-21`.
    Word(&'a str),
    /// What's between the quotes. A quote inside is still doubled.
    Text(&'a str),
    Reference(u32),
    /// Numbers, `.T.` and `"0F"`. The CAD library checks what they mean.
    Value,
    Mark(u8),
}

fn refused(reason: &'static str) -> CadError {
    CadError::Step(reason)
}

/// Checks that a STEP file is complete and doesn't depend on anything outside itself.
pub fn check_step(bytes: &[u8]) -> Result<(), CadError> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(CadError::TooLarge);
    }
    let text = str::from_utf8(bytes)
        .ok()
        // C++ code may treat a zero as the end of the text and miss what follows.
        .filter(|text| text.is_ascii() && !text.contains('\0'))
        .ok_or(refused("it contains characters that STEP doesn't allow"))?;

    let mut records = Records {
        rest: text,
        tokens: 0,
        record: Vec::new(),
    };
    let missing = refused("part of it is missing");
    let mut is =
        |word: &str| Ok::<_, CadError>(records.next()?.is_some_and(|r| *r == [Token::Word(word)]));
    if !is("ISO-10303-21")? || !is("HEADER")? {
        return Err(refused("it doesn't start like a STEP file"));
    }
    let mut header = HashSet::new();
    loop {
        match records.next()?.ok_or(missing.clone())? {
            [Token::Word("ENDSEC")] => break,
            [Token::Word(name), Token::Mark(b'('), .., Token::Mark(b')')]
                if HEADER.contains(name) && header.insert(name.to_owned()) => {}
            _ => return Err(refused("its header isn't supported")),
        }
    }
    if header.len() != HEADER.len() {
        return Err(refused("its header is incomplete"));
    }
    if records.next()?.is_none_or(|r| *r != [Token::Word("DATA")]) {
        return Err(refused("it needs one plain block of data after the header"));
    }

    let (mut defined, mut used) = (HashSet::new(), HashSet::new());
    loop {
        let (id, parts) = match records.next()?.ok_or(missing.clone())? {
            [Token::Word("ENDSEC")] => break,
            [Token::Reference(id), Token::Mark(b'='), parts @ ..] if is_entry(parts) => {
                (*id, parts)
            }
            _ => return Err(refused("one of its entries is malformed")),
        };
        if id == 0 || id > i32::MAX as u32 || !defined.insert(id) {
            return Err(refused("an entry's number is repeated or out of range"));
        }
        if defined.len() > MAX_ENTITIES {
            return Err(refused("it has more than 160,000 entries"));
        }
        for part in parts {
            match part {
                Token::Word(word) if reaches_outside(word) => {
                    return Err(refused("it refers to other documents"));
                }
                Token::Text(text) if looks_like_a_path(text) => {
                    return Err(refused("it refers to a file or web address"));
                }
                Token::Reference(id) => {
                    used.insert(*id);
                }
                _ => {}
            }
        }
    }
    if records
        .next()?
        .is_none_or(|r| *r != [Token::Word("END-ISO-10303-21")])
        || defined.is_empty()
    {
        return Err(missing);
    }
    if records.next()?.is_some() {
        return Err(refused("it has more data after its end"));
    }
    if !used.is_subset(&defined) {
        return Err(refused("one of its entries refers to a missing one"));
    }
    Ok(())
}

/// Whether this looks like `NAME(…)`, or like `(NAME(…)NAME(…))` for a combined entry.
fn is_entry(parts: &[Token]) -> bool {
    match parts {
        [Token::Word(name), _, .., Token::Mark(b')')] => !name.contains('-'),
        [Token::Mark(b'('), _, .., Token::Mark(b')')] => true,
        _ => false,
    }
}

fn reaches_outside(word: &str) -> bool {
    word.contains("EXTERNAL") || word.contains("DOCUMENT") || matches!(word, "REFERENCE" | "ANCHOR")
}

fn looks_like_a_path(text: &str) -> bool {
    let slash = |byte: Option<&u8>| matches!(byte, Some(b'/' | b'\\'));
    let bytes = text.as_bytes();
    let after_dots = bytes
        .iter()
        .take(2)
        .take_while(|byte| **byte == b'.')
        .count();
    let scheme = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_alphanumeric() || b"+.-".contains(byte))
        .count();
    let letter_first = bytes.first().is_some_and(u8::is_ascii_alphabetic);
    slash(bytes.get(after_dots))
        || letter_first
            && (bytes[1..].starts_with(b":/")
                || bytes[1..].starts_with(b":\\")
                || bytes[scheme..].starts_with(b"://"))
        || bytes
            .get(..5)
            .is_some_and(|start| start.eq_ignore_ascii_case(b"file:"))
}

/// Splits the text into the records between semicolons.
struct Records<'a> {
    rest: &'a str,
    tokens: usize,
    record: Vec<Token<'a>>,
}

impl<'a> Records<'a> {
    /// The next record without its semicolon, or `None` at the end of the file.
    fn next(&mut self) -> Result<Option<&[Token<'a>]>, CadError> {
        self.record.clear();
        let mut depth = 0;
        while let Some(token) = self.token()? {
            self.tokens += 1;
            if self.tokens > MAX_TOKENS {
                return Err(refused("it's too complex"));
            }
            match token {
                Token::Mark(b';') if depth == 0 && !self.record.is_empty() => {
                    return Ok(Some(&self.record));
                }
                Token::Mark(b'(') if depth < MAX_NESTING => depth += 1,
                Token::Mark(b')') if depth > 0 => depth -= 1,
                Token::Mark(b';' | b'(' | b')') => {
                    return Err(refused(
                        "its brackets don't match, or are nested too deeply",
                    ));
                }
                _ => {}
            }
            self.record.push(token);
            if self.record.len() >= MAX_TOKENS_IN_RECORD {
                return Err(refused("it's too complex"));
            }
        }
        if self.record.is_empty() {
            Ok(None)
        } else {
            Err(refused("part of it is missing"))
        }
    }

    fn token(&mut self) -> Result<Option<Token<'a>>, CadError> {
        let unreadable = || refused("part of it isn't valid STEP text");
        loop {
            self.rest = self
                .rest
                .trim_start_matches([' ', '\t', '\n', '\r', '\u{b}', '\u{c}']);
            let Some(comment) = self.rest.strip_prefix("/*") else {
                break;
            };
            self.rest = comment.split_once("*/").ok_or_else(unreadable)?.1;
        }
        let bytes = self.rest.as_bytes();
        let Some(&first) = bytes.first() else {
            return Ok(None);
        };
        let run = |from: usize, allowed: fn(&u8) -> bool| {
            from + bytes[from..]
                .iter()
                .take_while(|byte| allowed(byte))
                .count()
        };
        let word = |byte: &u8| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_');
        let (token, length) = match first {
            b'=' | b'(' | b')' | b',' | b'$' | b'*' | b';' => (Token::Mark(first), 1),
            b'A'..=b'Z' | b'_' => {
                let end = run(
                    1,
                    |byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'-'),
                );
                (Token::Word(&self.rest[..end]), end)
            }
            b'#' => {
                let end = run(1, u8::is_ascii_digit);
                if end > 11 {
                    return Err(unreadable());
                }
                let id = self.rest[1..end].parse().map_err(|_| unreadable())?;
                (Token::Reference(id), end)
            }
            b'\'' => {
                let mut end = 1;
                loop {
                    end = run(end, |byte| *byte != b'\'');
                    match bytes.get(end..end + 2) {
                        Some(b"''") => end += 2,
                        _ if end < bytes.len() => break,
                        _ => return Err(unreadable()),
                    }
                }
                (Token::Text(&self.rest[1..end]), end + 1)
            }
            b'"' => {
                let end = run(1, |byte| matches!(byte, b'0'..=b'9' | b'A'..=b'F'));
                if bytes.get(end) != Some(&b'"') {
                    return Err(unreadable());
                }
                (Token::Value, end + 1)
            }
            b'.' if bytes.get(1).is_some_and(|b| word(b) && !b.is_ascii_digit()) => {
                let end = run(1, |byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_'));
                if bytes.get(end) != Some(&b'.') {
                    return Err(unreadable());
                }
                (Token::Value, end + 1)
            }
            _ => {
                let start = usize::from(matches!(first, b'+' | b'-'));
                let whole = run(start, u8::is_ascii_digit);
                let mut end = whole;
                if bytes.get(end) == Some(&b'.') {
                    end = run(end + 1, u8::is_ascii_digit);
                }
                if whole == start && end < start + 2 {
                    return Err(unreadable());
                }
                if matches!(bytes.get(end), Some(b'E' | b'e')) {
                    let sign = usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
                    let digits = end + 1 + sign;
                    let exponent = run(digits.min(bytes.len()), u8::is_ascii_digit);
                    if exponent > digits {
                        end = exponent;
                    }
                }
                (Token::Value, end)
            }
        };
        if length > MAX_TOKEN_BYTES {
            return Err(refused("it's too complex"));
        }
        self.rest = &self.rest[length..];
        Ok(Some(token))
    }
}
