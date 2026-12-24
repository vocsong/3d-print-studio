mod common;

use common::compare;
use std::fs;
use studio_mesh::{MeshError, Model};
use studio_reference::{Answer, cases};

#[test]
fn every_recorded_3mf_matches_python() {
    let (mut matched, mut refused) = (0, 0);
    for case in cases().unwrap() {
        if !case.name.ends_with(".3mf") {
            continue;
        }
        let bytes = fs::read(&case.path).unwrap();
        match (&case.answer, Model::from_3mf(&bytes)) {
            (Answer::Refused(reason), result) => {
                assert!(
                    matches!(result, Err(MeshError::ThreeMf(_))),
                    "{}: Python refused it: {reason}",
                    case.name
                );
                refused += 1;
            }
            (Answer::Scene(scene), Ok(model)) => {
                assert_eq!(compare(scene, &model, &bytes), [""; 0], "{}", case.name);
                matched += 1;
            }
            (_, Err(error)) => panic!("{}: {error}", case.name),
        }
    }
    assert_eq!((matched, refused), (7, 10));
}

/// One file in a zip, with every field that matters open to tampering.
#[derive(Clone)]
struct Part {
    name: Vec<u8>,
    /// Changes the entry's own header, so that it differs from the list of contents.
    header: fn(&mut [u8]),
    /// Bytes after the data.
    after: Vec<u8>,
    extra: Vec<u8>,
    data: Vec<u8>,
    crc: u32,
    size: u32,
    attributes: u32,
    unix: bool,
    flags: u16,
    method: u16,
}

fn part(name: &str, text: &str) -> Part {
    let data = text.as_bytes().to_vec();
    Part {
        name: name.into(),
        header: |_| (),
        after: Vec::new(),
        extra: Vec::new(),
        crc: crc32fast::hash(&data),
        size: data.len() as u32,
        data,
        attributes: 0,
        unix: false,
        flags: 0,
        method: 0,
    }
}

fn zip(parts: &[Part]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for part in parts {
        let start = out.len() as u32;
        let fields = |out: &mut Vec<u8>, name: &[u8]| {
            for value in [20, part.flags, part.method, 0, 0x21] {
                out.extend(value.to_le_bytes());
            }
            for value in [part.crc, part.data.len() as u32, part.size] {
                out.extend(value.to_le_bytes());
            }
            out.extend((name.len() as u16).to_le_bytes());
            out.extend((part.extra.len() as u16).to_le_bytes());
        };
        out.extend(b"PK\x03\x04");
        fields(&mut out, &part.name);
        out.extend(&part.name);
        out.extend(&part.extra);
        (part.header)(&mut out[start as usize..]);
        out.extend(&part.data);
        out.extend(&part.after);
        list.extend(b"PK\x01\x02\x14");
        list.push(if part.unix { 3 } else { 0 });
        fields(&mut list, &part.name);
        list.extend([0; 6]);
        list.extend(part.attributes.to_le_bytes());
        list.extend(start.to_le_bytes());
        list.extend(&part.name);
        list.extend(&part.extra);
    }
    let start = out.len() as u32;
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    for value in [parts.len() as u16; 2] {
        out.extend(value.to_le_bytes());
    }
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0; 2]);
    out
}

const MODEL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<model xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><object id="1"><mesh>
<vertices><vertex x="0" y="0" z="0"/><vertex x="9" y="0" z="0"/><vertex x="0" y="9" z="0"/><vertex x="0" y="0" z="9"/></vertices>
<triangles><triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="2" v2="0" v3="3"/></triangles>
</mesh></object></resources><build><item objectid="1"/></build></model>"#;

fn read(parts: &[Part]) -> Result<Model, MeshError> {
    Model::from_3mf(&zip(parts))
}

fn with_model(text: &str) -> Result<Model, MeshError> {
    read(&[part("3D/3dmodel.model", text)])
}

/// The field that gives an old-style name in UTF-8. `of` is the name it says it's for.
fn utf8_name(of: &[u8], name: &str) -> Vec<u8> {
    let mut field = b"\x75\x70".to_vec();
    field.extend((name.len() as u16 + 5).to_le_bytes());
    field.push(1);
    field.extend(crc32fast::hash(of).to_le_bytes());
    field.extend(name.as_bytes());
    field
}

#[test]
fn a_zip_that_could_mean_two_things_is_refused() {
    let model = part("3D/3dmodel.model", MODEL);
    let note = part("Metadata/note.txt", "hello");
    assert_eq!(
        read(&[model.clone(), note.clone()]).unwrap().unread_parts,
        ["Metadata/note.txt"]
    );

    let changed = |edit: fn(&mut Part)| {
        let mut note = note.clone();
        edit(&mut note);
        read(&[model.clone(), note])
    };
    type Edit = fn(&mut Part);
    let edits: [(&str, Edit); 23] = [
        ("listed under another name", |part| {
            part.header = |header| header[30] = b'X'
        }),
        ("packed another way in its own header", |part| {
            part.header = |header| header[8] = 8
        }),
        ("another size in its own header", |part| {
            part.header = |header| header[22] += 1
        }),
        ("another checksum in its own header", |part| {
            part.header = |header| header[14] ^= 1
        }),
        ("a second name", |part| {
            part.extra = utf8_name(&part.name, "x.txt")
        }),
        ("a program under its old-style name", |part| {
            (part.name, part.extra) = (b"\x82.sh".to_vec(), utf8_name(b"\x82.sh", "a.txt"))
        }),
        ("a program under its UTF-8 name", |part| {
            (part.name, part.extra) = (b"\x82.txt".to_vec(), utf8_name(b"\x82.txt", "a.sh"))
        }),
        ("a UTF-8 name for another file", |part| {
            (part.name, part.extra) = (b"\x82.txt".to_vec(), utf8_name(b"\x81.txt", "a.txt"))
        }),
        ("too new in its own header", |part| {
            part.header = |header| header[4] = 64
        }),
        ("bytes hidden after it", |part| {
            part.after = b"hidden".to_vec()
        }),
        ("a trailer that disagrees", |part| {
            (part.flags, part.after) = (8, vec![0; 12])
        }),
        ("a patch for another file", |part| part.flags = 0x20),
        ("the same name in capitals", |part| {
            part.name = b"3d/3DMODEL.model".to_vec()
        }),
        ("leaves the package", |part| {
            part.name = b"../note.txt".to_vec()
        }),
        ("a Windows drive", |part| {
            part.name = b"C:/note.txt".to_vec()
        }),
        ("a link to another file", |part| {
            (part.unix, part.attributes) = (true, 0o120_777 << 16)
        }),
        ("encrypted", |part| part.flags = 1),
        ("packed in an unknown way", |part| part.method = 12),
        ("claims to be huge", |part| part.size = 100 * 1024 * 1024),
        ("a program", |part| part.name = b"Metadata/run.EXE".to_vec()),
        ("a sliced file", |part| {
            part.name = b"Metadata/plate_1.gcode".to_vec()
        }),
        ("a packed sliced file", |part| {
            part.name = b"Metadata/plate.gcode.gz".to_vec()
        }),
        ("an invisible name", |part| {
            part.name = "a\u{202e}txt.b".into()
        }),
    ];
    for (name, edit) in edits {
        assert!(changed(edit).is_err(), "{name} should be refused");
    }
    // Sizes and checksum after the data. Bambu Studio leaves out all three before it, while
    // Info-ZIP gives the size.
    let later: [Edit; 2] = [
        |part| part.header = |header| header[14..26].fill(0),
        |part| part.header = |header| header[14..22].fill(0),
    ];
    for edit in later {
        let mut note = note.clone();
        edit(&mut note);
        note.flags = 8;
        note.after = b"PK\x07\x08".to_vec();
        for value in [note.crc, note.size, note.size] {
            note.after.extend(value.to_le_bytes());
        }
        assert!(read(&[model.clone(), note]).is_ok());
    }
    // An old-style name with its UTF-8 form.
    let mut accented = note.clone();
    accented.name = b"Metadata/caf\x82.txt".to_vec();
    accented.extra = utf8_name(&accented.name, "Metadata/caf\u{e9}.txt");
    assert_eq!(
        read(&[model.clone(), accented]).unwrap().unread_parts,
        ["Metadata/caf\u{e9}.txt"]
    );
    for twin in ["Metadata/STRASSE.txt", "Metadata/STRA\u{1e9e}E.txt"] {
        let twins = [part("Metadata/Stra\u{df}e.txt", ""), part(twin, "")];
        assert!(
            read(&[model.clone(), twins[0].clone(), twins[1].clone()]).is_err(),
            "{twin}"
        );
    }
    // An old-style accented name isn't harmful.
    assert!(changed(|part| part.name = b"Metadata/caf\x82.txt".to_vec()).is_ok());

    let good = zip(&[model.clone(), note]);
    for (name, bytes) in [
        ("data after the end", [good.as_slice(), b"x"].concat()),
        ("data before the start", [b"x", good.as_slice()].concat()),
        ("cut short", good[..good.len() - 1].to_vec()),
    ] {
        assert!(Model::from_3mf(&bytes).is_err(), "{name} should be refused");
    }
}

#[test]
fn damaged_or_dishonest_contents_are_refused() {
    let changed = |edit: fn(&mut Part)| {
        let mut model = part("3D/3dmodel.model", MODEL);
        edit(&mut model);
        read(&[model])
    };
    assert!(changed(|_| ()).is_ok());
    assert!(changed(|part| part.crc ^= 1).is_err());
    assert!(changed(|part| part.data[200] ^= 1).is_err());
    assert!(changed(|part| part.size += 1).is_err());
    assert!(changed(|part| part.size -= 1).is_err());
}

/// Two entries that share the same data: how a small file pretends to hold an enormous amount.
#[test]
fn entries_may_not_overlap() {
    let inner = zip(&[part("a.txt", "hello")]);
    let mut outer = part("3D/3dmodel.model", MODEL);
    outer.data.extend(&inner[..inner.len() / 2]);
    let mut bytes = zip(&[outer, part("a.txt", "hello")]);
    assert!(Model::from_3mf(&bytes).is_err());

    // Point the second entry at the first one's header.
    bytes = zip(&[
        part("3D/3dmodel.model", MODEL),
        part("3D/3dmodel.modek", MODEL),
    ]);
    let last = bytes
        .windows(4)
        .rposition(|window| window == b"PK\x01\x02")
        .unwrap();
    bytes[last + 42..last + 46].fill(0);
    assert!(Model::from_3mf(&bytes).is_err());
}

#[test]
fn xml_that_reaches_outside_or_never_ends_is_refused() {
    assert!(with_model(MODEL).is_ok());
    assert!(
        with_model(&MODEL.replace(
            "<resources>",
            "<!-- </a> <b> --><![CDATA[<c>]]><?note <d> ?><resources>"
        ))
        .is_ok()
    );
    // Only real declarations count towards the limit on namespaces.
    let mentions = format!("<!-- {} --><resources>", "xmlns ".repeat(1000));
    assert!(with_model(&MODEL.replace("<resources>", &mentions)).is_ok());
    let deep = |count: usize| format!("{}{}", "<a>".repeat(count), "</a>".repeat(count));
    // Closing tags in comments, to make deep nesting look shallow.
    let disguised = format!(
        "{}{}",
        "<a><!-- </a> -->".repeat(100_000),
        "</a>".repeat(100_000)
    );
    let quoted = format!("{}{}", "<a b='/>'>".repeat(100_000), "</a>".repeat(100_000));
    for (name, text) in [
        (
            "a definition",
            MODEL.replace(
                "<model",
                "<!DOCTYPE m [<!ENTITY a SYSTEM 'file:///c:/x'>]><model",
            ),
        ),
        ("an undefined name", MODEL.replace("id=\"1\"", "id=\"&a;\"")),
        (
            "a base address",
            MODEL.replace("<resources>", "<resources xml:base=\"http://x\">"),
        ),
        ("another encoding", MODEL.replace("UTF-8", "UTF-7")),
        (
            "a nonsense header",
            MODEL.replace("encoding=\"UTF-8\"", "encoding=\"3\""),
        ),
        ("a missing end", MODEL.replace("</model>", "")),
        (
            "deep nesting",
            MODEL.replace("<resources>", &format!("{}<resources>", deep(50))),
        ),
        (
            "extreme nesting",
            MODEL.replace("<resources>", &format!("{}<resources>", deep(1_000_000))),
        ),
        (
            "disguised nesting",
            MODEL.replace("<resources>", &format!("{disguised}<resources>")),
        ),
        (
            "quoted nesting",
            MODEL.replace("<resources>", &format!("{quoted}<resources>")),
        ),
        (
            "an empty element too deep",
            MODEL.replace(
                "<resources>",
                &format!("{}<b/>{}<resources>", "<a>".repeat(39), "</a>".repeat(39)),
            ),
        ),
        ("a million attributes", {
            let many: String = (0..1_000_000).map(|i| format!(" a{i}=\"\"")).collect();
            MODEL.replace("<resources>", &format!("<resources{many}>"))
        }),
        ("many namespaces", {
            let many: String = (0..100_000)
                .map(|i| format!("<a xmlns:n{i}=\"x\"/>"))
                .collect();
            MODEL.replace("<resources>", &format!("{many}<resources>"))
        }),
        ("too many attributes", {
            let many: String = (0..40).map(|i| format!(" a{i}=\"\"")).collect();
            MODEL.replace("<resources>", &format!("<resources{many}>"))
        }),
    ] {
        assert!(with_model(&text).is_err(), "{name} should be refused");
    }
}

/// Each group holds the one before it many times, so a few lines describe billions of parts.
#[test]
fn nested_copies_stay_within_limits() {
    let group = |id: usize, inside: usize, copies: usize| {
        let copies = format!("<component objectid=\"{inside}\"/>").repeat(copies);
        format!("<object id=\"{id}\"><components>{copies}</components></object>")
    };
    let nested = |levels: usize, copies: usize| {
        let groups: String = (0..levels)
            .map(|level| group(level + 2, level + 1, copies))
            .collect();
        let text = MODEL.replace("</resources>", &format!("{groups}</resources>"));
        with_model(&text.replace(
            "<item objectid=\"1\"/>",
            &format!("<item objectid=\"{}\"/>", levels + 1),
        ))
    };
    assert_eq!(nested(7, 2).unwrap().objects.len(), 128);
    assert!(nested(8, 2).is_err());
    assert!(nested(20, 100).is_err());
    assert_eq!(nested(24, 1).unwrap().objects.len(), 1);
    assert!(nested(25, 1).is_err());
}

/// A project as Bambu Studio writes it: `items` are the parts of each object, `plates` the objects
/// on each plate, and `settings` what it knows about the printer.
fn bambu(model: &str, layout: &str, settings: &str) -> Result<Model, MeshError> {
    read(&[
        part("3D/3dmodel.model", model),
        part("Metadata/model_settings.config", layout),
        part("Metadata/project_settings.config", settings),
    ])
}

fn plate(number: usize, objects: &[usize]) -> String {
    let objects: String = objects
        .iter()
        .map(|id| {
            format!(r#"<model_instance><metadata key="object_id" value="{id}"/></model_instance>"#)
        })
        .collect();
    format!(r#"<plate><metadata key="plater_id" value="{number}"/>{objects}</plate>"#)
}

/// Copying a part inside an object gives both the same number.
#[test]
fn copies_of_a_part_keep_their_own_names_filaments_and_roles() {
    let model = MODEL
        .replace(
            "</resources>",
            r#"<object id="2"><components><component objectid="1"/><component objectid="1" transform="1 0 0 0 1 0 0 0 1 30 0 0"/><component objectid="1" transform="1 0 0 0 1 0 0 0 1 60 0 0"/></components></object></resources>"#,
        )
        .replace(r#"<item objectid="1"/>"#, r#"<item objectid="2"/>"#);
    let part = |name: &str, kind: &str, filament: &str| {
        format!(
            r#"<part id="1" subtype="{kind}"><metadata key="name" value="{name}"/><metadata key="extruder" value="{filament}"/></part>"#
        )
    };
    let settings =
        r##"{"filament_colour": ["#FF0000", "#00FF00"], "filament_type": ["PLA", "PETG"]}"##;
    let read = |parts: &[String]| {
        let layout = format!(
            r#"<config><object id="2"><metadata key="name" value="Lamp"/>{}</object>{}</config>"#,
            parts.concat(),
            plate(1, &[2])
        );
        let model = bambu(&model, &layout, settings).unwrap();
        let objects = model.objects.into_iter();
        objects
            .map(|object| {
                (
                    object.name,
                    object.filament,
                    object.vendor_role,
                    object.printable,
                )
            })
            .collect::<Vec<_>>()
    };
    let named = |name: &str, filament: usize| (name.to_owned(), Some(filament), None, true);
    let hole = "negative_part".to_owned();
    assert_eq!(
        read(&[
            part("Foot", "normal_part", "1"),
            part("Foot_2", "normal_part", "2"),
            part("Hole", "negative_part", "1"),
        ]),
        [
            named("Foot", 0),
            named("Foot_2", 1),
            ("Hole".to_owned(), Some(0), Some(hole), false),
        ]
    );
    // One entry is about all copies.
    assert_eq!(
        read(&[part("Foot", "normal_part", "2")]),
        vec![named("Foot", 1); 3]
    );
}

/// Bambu Studio shows plates next to each other, 1.2 beds apart, and saves places that way.
#[test]
fn parts_are_where_they_are_on_their_own_plate() {
    // Three plates are laid out as two and one.
    let places = [[10.0, 20.0], [240.0 + 11.0, 21.0], [12.0, -240.0 + 22.0]];
    // The parts of each plate, in the order of the file.
    let ordered = |places: &[[f64; 2]], plates: &[(usize, &[usize])], bed: &str| {
        let shape = MODEL
            .split_once("<mesh>")
            .unwrap()
            .1
            .split_once("</mesh>")
            .unwrap()
            .0;
        let object = |id: usize| format!(r#"<object id="{id}"><mesh>{shape}</mesh></object>"#);
        let item = |(place, id): (&[f64; 2], usize)| {
            let [x, y] = place;
            format!(r#"<item objectid="{id}" transform="1 0 0 0 1 0 0 0 1 {x} {y} 0"/>"#)
        };
        let start = MODEL.split_once("<object").unwrap().0;
        let model = format!(
            "{start}{}</resources><build>{}</build></model>",
            (1..=places.len()).map(object).collect::<String>(),
            places.iter().zip(1..).map(item).collect::<String>()
        );
        let plates = plates.iter().map(|(number, parts)| plate(*number, parts));
        let layout = format!("<config>{}</config>", plates.collect::<String>());
        let settings = format!(r#"{{"printable_area": {bed}}}"#);
        let model = bambu(&model, &layout, &settings).unwrap();
        let place = |object: &studio_mesh::Object| {
            let rows = object.transform.rows();
            [rows[0][3], rows[1][3]]
        };
        model.objects.iter().map(place).collect::<Vec<_>>()
    };
    let read = |places: [[f64; 2]; 3], bed: &str| {
        ordered(&places, &[(1, &[1]), (2, &[2]), (3, &[3])], bed)
    };
    let bed = r#"["0x0", "200x0", "200x200", "0x200"]"#;
    assert_eq!(
        read(places, bed),
        [[10.0, 20.0], [11.0, 21.0], [12.0, 22.0]]
    );
    // Nothing to go by, or laid out by a program that does it another way.
    for bed in [
        "[]",
        r#"["-100x-100", "100x100"]"#,
        r#"["0x0", "wide"]"#,
        "7",
    ] {
        assert_eq!(read(places, bed), places, "{bed}");
    }
    let on_top = [[10.0, 20.0], [11.0, 21.0], [12.0, 22.0]];
    assert_eq!(read(on_top, bed), on_top);

    // One part that's parked beside its plate doesn't change what the others say.
    let parts: &[(usize, &[usize])] = &[(1, &[1]), (2, &[2, 3, 4])];
    let parked = [[10.0, 20.0], [100.0, 50.0], [120.0, 50.0], [330.0, 100.0]];
    assert_eq!(ordered(&parked, parts, bed), parked);
    let beside = [[10.0, 20.0], [300.0, 50.0], [340.0, 50.0], [90.0, 100.0]];
    let back = [[10.0, 20.0], [60.0, 50.0], [100.0, 50.0], [-150.0, 100.0]];
    assert_eq!(ordered(&beside, parts, bed), back);
    // Plates are laid out by their numbers, not by their order in the file.
    let mixed: &[(usize, &[usize])] = &[(3, &[3]), (1, &[1]), (2, &[2])];
    assert_eq!(ordered(&places, mixed, bed), read(places, bed));
}

/// The same zip with its numbers in 64-bit fields, as older slicers write it.
fn zip64(parts: &[Part], tamper: fn(&mut Vec<u8>, usize)) -> Vec<u8> {
    let plain = zip(parts);
    let end = plain.len() - 22;
    let word = |at: usize| u32::from_le_bytes(plain[at..at + 4].try_into().unwrap());
    let start = word(end + 16) as usize;
    let mut out = plain[..start].to_vec();
    let mut at = start;
    while at < end {
        let name = u16::from_le_bytes([plain[at + 28], plain[at + 29]]) as usize;
        let mut entry = plain[at..at + 46 + name].to_vec();
        entry[20..28].fill(255);
        entry[30] = 28;
        entry[42..46].fill(255);
        entry.extend([1, 0, 24, 0]);
        for field in [24, 20, 42] {
            entry.extend(u64::from(word(at + field)).to_le_bytes());
        }
        out.extend(entry);
        at += 46 + name;
    }
    let record = out.len();
    out.extend(b"PK\x06\x06\x2c\0\0\0\0\0\0\0\x2d\0\x2d\0\0\0\0\0\0\0\0\0");
    let count = parts.len() as u64;
    for value in [count, count, (record - start) as u64, start as u64] {
        out.extend(value.to_le_bytes());
    }
    out.extend(b"PK\x06\x07\0\0\0\0");
    out.extend((record as u64).to_le_bytes());
    out.extend([1, 0, 0, 0]);
    out.extend(b"PK\x05\x06\0\0\0\0\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\xff\0\0");
    tamper(&mut out, record);
    out
}

/// Python's importer refuses these, but they're common: PrusaSlicer writes them too.
#[test]
fn older_slicers_64_bit_zips_are_read_as_strictly() {
    let parts = [
        part("3D/3dmodel.model", MODEL),
        part("Metadata/note.txt", "hello"),
    ];
    let model = Model::from_3mf(&zip64(&parts, |_, _| ())).unwrap();
    assert_eq!(model, read(&parts).unwrap());

    type Edit = fn(&mut Vec<u8>, usize);
    let edits: [(&str, Edit); 8] = [
        ("another count", |bytes, record| bytes[record + 32] += 1),
        ("counts that disagree", |bytes, record| {
            bytes[record + 24] += 1
        }),
        ("another start", |bytes, record| bytes[record + 48] ^= 1),
        ("an enormous start", |bytes, record| {
            bytes[record + 55] = 255
        }),
        ("a pointer to elsewhere", |bytes, record| {
            bytes[record + 64] ^= 1
        }),
        ("a short count that disagrees", |bytes, record| {
            bytes[record + 84..record + 88].copy_from_slice(&[9, 0, 9, 0])
        }),
        ("an entry of enormous size", |bytes, record| {
            bytes[record - 17] = 255
        }),
        ("an entry that starts elsewhere", |bytes, record| {
            bytes[record - 8] ^= 1
        }),
    ];
    for (name, edit) in edits {
        assert!(
            Model::from_3mf(&zip64(&parts, edit)).is_err(),
            "{name} should be refused"
        );
    }
}
