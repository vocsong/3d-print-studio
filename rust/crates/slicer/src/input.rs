//! What the slicer gets: only shapes, where they are on the plate. No settings, and nothing else that
//! was in the file they came from.

use std::fmt::Write as _;
use studio_export::zip::pack;
use studio_mesh::{Mesh, clean_name};

/// All parts on one plate together. The slicer gets this limit too.
pub const MAX_TRIANGLES: usize = 1_000_000;
const MAX_NAME: usize = 120;

const TYPES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
    <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
    <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
    <Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/>\
    </Types>";
const LINKS: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
    <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
    <Relationship Id=\"model\" Target=\"/3D/3dmodel.model\" \
    Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>";

fn escape(text: &str) -> String {
    let mut safe = String::with_capacity(text.len());
    for letter in text.chars() {
        match letter {
            '&' => safe.push_str("&amp;"),
            '<' => safe.push_str("&lt;"),
            '>' => safe.push_str("&gt;"),
            '"' => safe.push_str("&quot;"),
            _ => safe.push(letter),
        }
    }
    safe
}

/// A 3MF file with these parts. They have to be where they are on the plate already.
pub fn write(parts: &[(String, Mesh)]) -> Vec<u8> {
    let mut text = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" \
         xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\"><resources>",
    );
    let mut build = String::new();
    for (number, (name, mesh)) in (1..).zip(parts) {
        let name = clean_name(Some(name), "Part");
        let name: String = name.chars().take(MAX_NAME).collect();
        let _ = write!(
            text,
            "<object id=\"{number}\" type=\"model\" name=\"{}\"><mesh><vertices>",
            escape(&name)
        );
        for [x, y, z] in mesh.vertices() {
            // As short as it can be and still be the same number.
            let _ = write!(text, "<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>");
        }
        text.push_str("</vertices><triangles>");
        for [a, b, c] in mesh.triangles() {
            let _ = write!(text, "<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>");
        }
        text.push_str("</triangles></mesh></object>");
        let _ = write!(build, "<item objectid=\"{number}\"/>");
    }
    let _ = write!(text, "</resources><build>{build}</build></model>");
    pack(&[
        ("[Content_Types].xml", TYPES.as_bytes()),
        ("_rels/.rels", LINKS.as_bytes()),
        ("3D/3dmodel.model", text.as_bytes()),
    ])
}
