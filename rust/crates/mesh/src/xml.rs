//! Reads XML with limits, and without the features that let a file reach outside itself or grow.

use crate::{
    MeshError,
    model::is_visible,
    package::{bad, need},
};
use roxmltree::{Document, Node, ParsingOptions};

const MAX_ELEMENTS: usize = 1_250_000;
/// Elements, and the text and comments between them.
const MAX_NODES: u32 = 4_000_000;
const MAX_DEPTH: usize = 40;
const MAX_ATTRIBUTES: usize = 32;
const MAX_NAMESPACES: usize = 256;
const MAX_NAME: usize = 400;
const DAMAGED: &str = "its description is damaged";
const TOO_COMPLEX: &str = "its description is too complex";

/// Definitions (`<!DOCTYPE …>`) are refused: they can include other files, or expand endlessly.
pub(crate) fn parse(bytes: &[u8]) -> Result<Document<'_>, MeshError> {
    let text = str::from_utf8(bytes).map_err(|_| bad(DAMAGED))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    check_header(text)?;
    check_size(text)?;
    let options = ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    let document = Document::parse_with_options(text, options).map_err(|_| bad(DAMAGED))?;

    let namespaces = document.root_element().namespaces();
    need(
        namespaces.len() <= 32 && namespaces.clone().all(|n| n.uri().chars().count() <= 256),
        TOO_COMPLEX,
    )?;
    // A name counts with its namespace, written as {namespace}name.
    let short = |space: Option<&str>, name: &str| {
        space.map_or(0, |space| space.chars().count() + 2) + name.chars().count() <= MAX_NAME
    };
    for element in document.descendants().filter(Node::is_element) {
        let mut attributes = element.attributes();
        need(attributes.len() <= MAX_ATTRIBUTES, TOO_COMPLEX)?;
        need(
            short(element.tag_name().namespace(), element.tag_name().name()),
            TOO_COMPLEX,
        )?;
        let plain = attributes.all(|attribute| {
            let (space, name) = (attribute.namespace(), attribute.name());
            let elsewhere = name == "base" && space == Some(roxmltree::NS_XML_URI);
            !elsewhere && short(space, name) && attribute.value().chars().count() <= 16_384
        });
        need(plain, TOO_COMPLEX)?;
    }
    Ok(document)
}

/// A file that says it's in another encoding would be misread, so refuse it.
fn check_header(text: &str) -> Result<(), MeshError> {
    let Some(header) = text
        .strip_prefix("<?xml")
        .filter(|rest| rest.starts_with(|c: char| c.is_ascii_whitespace()))
    else {
        return Ok(());
    };
    let header = header.split_once("?>").ok_or(bad(DAMAGED))?.0;
    let value = |name: &str| {
        let rest = header
            .split_once(name)?
            .1
            .trim_start()
            .strip_prefix('=')?
            .trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        rest[1..].split_once(quote).map(|(value, _)| value)
    };
    let encoding = !header.contains("encoding")
        || value("encoding").is_some_and(|name| {
            matches!(
                name.to_lowercase().as_str(),
                "utf-8" | "utf8" | "us-ascii" | "ascii"
            )
        });
    need(
        matches!(value("version"), Some("1.0" | "1.1")) && encoding,
        "its description isn't in UTF-8",
    )
}

/// Checked before parsing, because the parser itself slows down or runs out of memory on very deep
/// nesting, very many attributes, or many namespaces.
fn check_size(text: &str) -> Result<(), MeshError> {
    let (mut depth, mut elements, mut namespaces) = (0_usize, 0, 0);
    let bytes = text.as_bytes();
    let mut at = 0;
    while let Some(found) = bytes[at..].iter().position(|byte| *byte == b'<') {
        at += found + 1;
        match bytes.get(at) {
            Some(b'/') => depth = depth.saturating_sub(1),
            // Tags inside a comment or literal text don't count.
            Some(b'!' | b'?') => {
                let rest = &text[at..];
                let close = [("!--", "-->"), ("![CDATA[", "]]>"), ("?", "?>")];
                let close = close.iter().find(|(open, _)| rest.starts_with(open));
                let (open, close) = close.ok_or(bad(DAMAGED))?;
                let length = rest[open.len()..].find(close).ok_or(bad(DAMAGED))?;
                at += open.len() + length + close.len();
            }
            None => {}
            Some(_) => {
                // Quotes may hold `>`, so skip over them to find where the tag really ends.
                let (mut quote, mut last, mut values) = (None, 0, 0);
                let end = bytes[at..].iter().position(|&byte| {
                    match quote {
                        Some(open) if byte == open => quote = None,
                        Some(_) => {}
                        None if byte == b'>' => return true,
                        None if matches!(byte, b'"' | b'\'') => {
                            quote = Some(byte);
                            values += 1;
                        }
                        None => {}
                    }
                    last = byte;
                    false
                });
                let end = at + end.ok_or(bad(DAMAGED))?;
                namespaces += text[at..end].matches("xmlns").count();
                at = end;
                elements += 1;
                let small =
                    depth < MAX_DEPTH && elements <= MAX_ELEMENTS && namespaces <= MAX_NAMESPACES;
                // Namespaces look like attributes here. The exact limit is checked later.
                need(small && values <= MAX_ATTRIBUTES + 32, TOO_COMPLEX)?;
                depth += usize::from(last != b'/');
            }
        }
    }
    Ok(())
}

pub(crate) fn children<'a, 'input>(
    node: Node<'a, 'input>,
) -> impl DoubleEndedIterator<Item = Node<'a, 'input>> {
    node.children().filter(Node::is_element)
}

/// The one child with this name, or `None` if there are none or several.
pub(crate) fn only<'a, 'input>(
    node: Node<'a, 'input>,
    name: (&str, &str),
) -> Option<Node<'a, 'input>> {
    let mut found = children(node).filter(|child| child.has_tag_name(name));
    found.next().filter(|_| found.next().is_none())
}

/// Short, visible text that identifies something.
pub(crate) fn identifier(text: Option<&str>) -> Result<&str, MeshError> {
    let usable = |text: &&str| {
        !text.is_empty() && text.chars().count() <= 160 && text.chars().all(is_visible)
    };
    text.filter(usable).ok_or(bad(DAMAGED))
}

/// A plain whole number.
pub(crate) fn whole(text: Option<&str>, min: usize, max: usize) -> Result<usize, MeshError> {
    let digits = |text: &&str| {
        (1..=10).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
    };
    let number = text.filter(digits).and_then(|text| text.parse().ok());
    number
        .filter(|number| (min..=max).contains(number))
        .ok_or(bad("it has a number that is missing or out of range"))
}

/// A plain decimal number, no further than `limit` from zero.
pub(crate) fn number(text: Option<&str>, limit: f64) -> Result<f64, MeshError> {
    let plain =
        |byte: u8| byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E');
    let number = text
        .filter(|text| text.len() <= 64 && text.bytes().all(plain))
        .and_then(|text| text.parse::<f64>().ok());
    number
        .filter(|number| number.abs() <= limit)
        .ok_or(bad("it has a number that is missing or out of range"))
}
