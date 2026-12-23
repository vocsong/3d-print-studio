//! A sliced file that no slicer made, for the tests. There's nothing to print with it.

#[cfg(feature = "made-up")]
use crate::{
    archive::check,
    job::{Slice, Sliced, UsedProfile},
};
use crate::{
    archive::{
        CODE_LINK, CONTENT_TYPES, CORE, Given, INSTRUCTIONS, MODEL, MODEL_LINK, PRODUCTION,
        PlateReport, RELATIONSHIPS, UsedFilament,
    },
    engine::{Profile, made_up},
};
use md5::{Digest as _, Md5};
use serde_json::json;
use std::collections::BTreeMap;
use studio_export::zip::pack;
use studio_mesh::Bounds;

pub const VERSION: &str = "02.09.01.70";

/// A sliced file before it's packed, and what goes with it.
pub struct Made {
    pub files: BTreeMap<&'static str, String>,
    pub report: PlateReport,
    pub given: Vec<Given>,
    pub profile: Profile,
    /// Written instead of the right one.
    pub sum: Option<String>,
}

/// Two blocks of this height, the way the slicer writes them, with these instructions.
pub fn made(height: f64, instructions: String) -> Made {
    let profile = made_up("PLA");
    let mut files = BTreeMap::new();
    files.insert(
        "[Content_Types].xml",
        format!(
            "<Types xmlns=\"{CONTENT_TYPES}\"><Default Extension=\"rels\" ContentType=\"r\"/>\
             <Default Extension=\"gcode\" ContentType=\"text/x.gcode\"/></Types>"
        ),
    );
    let links = |links: &[(&str, &str)]| {
        let link = |(number, (kind, target)): (usize, &(&str, &str))| {
            format!("<Relationship Id=\"r{number}\" Type=\"{kind}\" Target=\"/{target}\"/>")
        };
        let links: String = links.iter().enumerate().map(link).collect();
        format!("<Relationships xmlns=\"{RELATIONSHIPS}\">{links}</Relationships>")
    };
    let picture = ("thumbnail", "Metadata/plate_1.png");
    files.insert("_rels/.rels", links(&[(MODEL_LINK, MODEL), picture]));
    files.insert("Metadata/plate_1.png", "a picture".to_owned());
    files.insert(
        "3D/_rels/3dmodel.model.rels",
        links(&[
            (MODEL_LINK, "3D/Objects/object_1.model"),
            (MODEL_LINK, "3D/Objects/object_2.model"),
        ]),
    );
    files.insert(
        "Metadata/_rels/model_settings.config.rels",
        links(&[(CODE_LINK, INSTRUCTIONS)]),
    );
    let block = |id: u32| {
        let corner = |n: u32| {
            let side = |bit: u32, size: f64| {
                if n >> bit & 1 == 1 { size } else { -size }
            };
            let [x, y, z] = [side(0, 5.0), side(1, 5.0), side(2, height / 2.0)];
            format!("<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>")
        };
        let corners: String = (0..8).map(corner).collect();
        let faces = [
            [0, 2, 1],
            [1, 2, 3],
            [4, 5, 6],
            [5, 7, 6],
            [0, 1, 4],
            [1, 5, 4],
            [2, 6, 3],
            [3, 6, 7],
            [0, 4, 2],
            [2, 4, 6],
            [1, 3, 5],
            [3, 7, 5],
        ];
        let face = |[a, b, c]: [u32; 3]| format!("<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"/>");
        let faces: String = faces.into_iter().map(face).collect();
        format!(
            "<model unit=\"millimeter\" xmlns=\"{CORE}\"><resources><object id=\"{id}\">\
             <mesh><vertices>{corners}</vertices><triangles>{faces}</triangles></mesh></object>\
             </resources></model>"
        )
    };
    files.insert("3D/Objects/object_1.model", block(1));
    files.insert("3D/Objects/object_2.model", block(3));
    let object = |id: u32, file: u32, part: u32| {
        format!(
            "<object id=\"{id}\"><components><component p:path=\"/3D/Objects/object_{file}.model\" \
             objectid=\"{part}\" transform=\"1 0 0 0 1 0 0 0 1 0 0 {}\"/></components></object>",
            height / 2.0
        )
    };
    files.insert(
        MODEL,
        format!(
            "<model unit=\"millimeter\" xmlns=\"{CORE}\" xmlns:p=\"{PRODUCTION}\"><resources>{}{}\
             </resources><build><item objectid=\"2\" transform=\"1 0 0 0 1 0 0 0 1 20 20 0\" \
             printable=\"1\"/><item objectid=\"4\" transform=\"0 1 0 -2 0 0 0 0 1 60 30 0\" \
             printable=\"1\"/></build></model>",
            object(2, 1, 1),
            object(4, 2, 3)
        ),
    );
    let notes = |id: u32, name: &str| {
        format!(
            "<object id=\"{id}\"><metadata key=\"name\" value=\"{name}\"/>\
             <metadata key=\"extruder\" value=\"1\"/><metadata face_count=\"12\"/>\
             <part id=\"1\" subtype=\"normal_part\"><mesh_stat face_count=\"12\" edges_fixed=\"0\" \
             degenerate_facets=\"0\" facets_removed=\"0\" facets_reversed=\"0\" \
             backwards_edges=\"0\"/></part></object>"
        )
    };
    files.insert(
        "Metadata/model_settings.config",
        format!(
            "<config>{}{}<plate><metadata key=\"plater_id\" value=\"1\"/><metadata \
             key=\"gcode_file\" value=\"{INSTRUCTIONS}\"/><metadata key=\"filament_maps\" \
             value=\"1\"/></plate></config>",
            notes(2, "Block"),
            notes(4, "Frame")
        ),
    );
    let mut settings = json!({
        "printer_model": "Printer", "printer_variant": "0.4", "nozzle_diameter": ["0.4"],
        "default_nozzle_volume_type": ["Standard"], "printer_settings_id": "Printer 0.4",
        "print_settings_id": "Standard", "filament_settings_id": ["PLA Basic"],
        "filament_type": ["PLA"], "curr_bed_type": "Textured PEI Plate",
        "printable_height": "256", "printable_area": ["0x0", "256x0", "256x256", "0x256"],
        "bed_exclude_area": [], "gcode_flavor": "marlin", "enable_support": "0",
        "layer_height": "0.2", "filament_colour": ["#112233"],
    });
    for part in [
        &profile.machine_settings,
        &profile.process_settings,
        &profile.filament_settings,
    ] {
        for (key, value) in part {
            settings[key] = value.clone();
        }
    }
    files.insert("Metadata/project_settings.config", settings.to_string());
    files.insert(
        "Metadata/slice_info.config",
        format!(
            "<config><header><header_item key=\"X-BBL-Client-Type\" value=\"slicer\"/><header_item \
             key=\"X-BBL-Client-Version\" value=\"{VERSION}\"/></header><plate>\
             <metadata key=\"index\" value=\"1\"/><metadata key=\"nozzle_diameters\" value=\"0.4\"/>\
             <metadata key=\"prediction\" value=\"61\"/><metadata key=\"weight\" value=\"0.25\"/>\
             <metadata key=\"pause_count\" value=\"0\"/><metadata key=\"outside\" value=\"false\"/>\
             <metadata key=\"support_used\" value=\"false\"/><metadata key=\"filament_maps\" \
             value=\"1\"/><filament id=\"1\" tray_info_idx=\"GFX00\" type=\"PLA\" color=\"#112233\" \
             used_m=\"0.08\" used_g=\"0.25\" nozzle_diameter=\"0.40\" volume_type=\"Standard\" \
             used_for_object=\"true\" used_for_support=\"false\" directly_used=\"true\"/>\
             <nozzle id=\"0\" extruder_id=\"1\" nozzle_diameter=\"0.4\" volume_type=\"Standard\"/>\
             </plate></config>"
        ),
    );
    files.insert(
        "Metadata/plate_1.json",
        json!({ "version": 2, "bed_type": "textured_plate", "first_extruder": 0,
            "filament_ids": [0], "is_seq_print": false, "filament_colors": ["#112233"],
            "nozzle_diameter": 0.4000000059604645, "bbox_objects": [{}, {}] })
        .to_string(),
    );
    files.insert(
        "Metadata/filament_sequence.json",
        json!({ "plate_1": { "nozzle_sequence": [0], "optimal_assignment": [0],
            "sequence": [1] } })
        .to_string(),
    );
    files.insert(INSTRUCTIONS, instructions);
    let part = |min: [f64; 2], max: [f64; 2]| Given {
        triangles: 12,
        bounds: Bounds {
            min: [min[0], min[1], 0.0],
            max: [max[0], max[1], height],
        },
    };
    Made {
        files,
        report: PlateReport {
            id: 1,
            warning_message: String::new(),
            triangle_count: 24,
            total_predication: 61.2,
            filaments: vec![UsedFilament {
                id: 1,
                filament_id: "GFX00".to_owned(),
                total_used_g: 0.251,
                main_used_g: 0.251,
            }],
        },
        // The second one is turned and twice as wide.
        given: vec![
            part([15.0, 15.0], [25.0, 25.0]),
            part([50.0, 25.0], [70.0, 35.0]),
        ],
        profile,
        sum: None,
    }
}

impl Made {
    pub fn packed(&self) -> Vec<u8> {
        let sum = crate::hex(&Md5::digest(&self.files[INSTRUCTIONS])).to_uppercase();
        let sum = self.sum.clone().unwrap_or(sum);
        let files = self
            .files
            .iter()
            .map(|(name, text)| (*name, text.as_bytes()));
        let sum = ("Metadata/plate_1.gcode.md5", sum.as_bytes());
        pack(&files.chain([sum]).collect::<Vec<_>>())
    }
}

/// What slicing those would give, ready to save.
#[cfg(feature = "made-up")]
pub fn made_up_slice(store: &studio_core::Store) -> Result<Sliced, studio_core::Error> {
    let made = blocks();
    let file = made.packed();
    let checked = check(&file, &made.report, &made.profile, &made.given, VERSION);
    let (summary, instructions_hash, _) = checked.map_err(crate::job::refused)?;
    let slice = Slice {
        file: String::new(),
        summary,
        profile: UsedProfile::new(&made.profile),
        version: VERSION.to_owned(),
        variant: "made-up".to_owned(),
        notes: vec!["default_colour".to_owned(), "tool_put_away".to_owned()],
        input_hash: String::new(),
        instructions_hash,
    };
    let file = store.stage(&mut &file[..], "plate.gcode.3mf", "slice")?;
    Ok(Sliced { slice, file })
}

/// Ten layers of a solid block and of a frame. The frame has a bridge on layer 5, and on layer 7 a
/// line that has nothing below it.
pub fn blocks() -> Made {
    const LAYERS: u32 = 10;
    let mut code = format!(
        "; BambuStudio {VERSION}\n; total layer number: {LAYERS}\n; EXECUTABLE_BLOCK_START\nT0\n\
         ; MACHINE_START_GCODE_END\nG90\nG21\nM83\n"
    );
    let around = |code: &mut String, feature: &str, [x0, y0, x1, y1]: [f64; 4]| {
        code.push_str(&format!("G1 X{x0} Y{y0} F6000\n; FEATURE: {feature}\n"));
        for (x, y) in [(x1, y0), (x1, y1), (x0, y1), (x0, y0)] {
            code.push_str(&format!("G1 X{x} Y{y} E.3 F1000\n"));
        }
    };
    for layer in 1..=LAYERS {
        let z = f64::from(layer) / 5.0;
        code.push_str(&format!(
            "; CHANGE_LAYER\n; Z_HEIGHT: {z}\n; LAYER_HEIGHT: 0.2\n; OBJECT_ID: 8\n\
             G1 X15.2 Y15.2 F6000\nG1 Z{z}\n; LINE_WIDTH: 0.42\n"
        ));
        around(&mut code, "Outer wall", [15.2, 15.2, 24.8, 24.8]);
        let inside = match layer {
            1 => "Bottom surface",
            LAYERS => "Top surface",
            _ => "Sparse infill",
        };
        code.push_str(&format!("; LINE_WIDTH: 0.45\n; FEATURE: {inside}\n"));
        let step = if inside == "Sparse infill" { 5 } else { 1 };
        for line in (1..21).step_by(step) {
            let y = 15.5 + 0.43 * f64::from(line);
            code.push_str(&format!("G1 X15.6 Y{y:.2} F6000\nG1 X24.4 E.4 F2000\n"));
        }
        code.push_str("; OBJECT_ID: 9\n; LINE_WIDTH: 0.42\n");
        around(&mut code, "Outer wall", [50.2, 25.2, 69.8, 34.8]);
        if layer == 5 {
            code.push_str(
                "G1 X50.6 Y30 F6000\n; FEATURE: Bridge\n; LINE_WIDTH: 0.4\n; LAYER_HEIGHT: 0.4\n\
                 G1 X69.4 E.9 F600\n; LAYER_HEIGHT: 0.2\n",
            );
        }
        if layer == 7 {
            code.push_str("G1 X55 Y30 F6000\n; FEATURE: Overhang wall\nG1 X65 E.4 F600\n");
        }
    }
    code.push_str("; MACHINE_END_GCODE_START\nT65535\n; EXECUTABLE_BLOCK_END\n");
    made(2.0, code)
}
