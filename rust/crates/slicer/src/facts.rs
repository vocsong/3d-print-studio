//! What a profile does, in the few numbers that people look for. They're only for showing. What
//! can't be read for sure isn't guessed.

use crate::presets::Settings;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Facts {
    /// In millimetres.
    pub first_layer: Option<f64>,
    pub walls: Option<u32>,
    /// In percent.
    pub infill: Option<f64>,
    pub infill_pattern: Option<String>,
    pub supports: Option<bool>,
    pub brim: Option<Brim>,
    /// How wide the outer wall is, in millimetres.
    pub line: Option<f64>,
    /// The slowest and the fastest, in millimetres per second.
    pub first_layer_speed: Option<[f64; 2]>,
    pub outer_wall_speed: Option<[f64; 2]>,
    /// In cubic millimetres per second.
    pub flow_limit: Option<[f64; 2]>,
    /// In degrees Celsius: the first layer, and later ones.
    pub nozzle: [Option<f64>; 2],
    pub bed: [Option<f64>; 2],
    pub flow_ratio: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brim {
    Auto,
    None,
}

/// A plain positive number with up to `digits` digits before the point. Not a percentage, `auto`
/// or anything else that needs explaining.
fn plain(text: &str, digits: usize, most: f64) -> Option<f64> {
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    let only_digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    let written = (1..=digits).contains(&whole.len()) && (1..=6).contains(&part.len());
    let number = text
        .parse()
        .ok()
        .filter(|_| written && only_digits(whole) && only_digits(part));
    number.filter(|number| *number > 0.0 && *number <= most)
}

impl Facts {
    pub fn new(process: &Settings, filament: &Settings, bed: &str) -> Self {
        let text = |key: &str| process.get(key).and_then(Value::as_str);
        let length = |key: &str| text(key).and_then(|text| plain(text, 2, 4.0));
        let percent = |text: &str| {
            let text = text.strip_suffix('%')?;
            if text == "0" {
                return Some(0.0);
            }
            plain(text, 3, 100.0)
        };
        // One number for each combination of nozzles and flows. This nozzle has three.
        let several = |settings: &Settings, key: &str, count: usize, most: f64| {
            let list = settings.get(key)?.as_array()?;
            let numbers: Option<Vec<f64>> = list
                .iter()
                .map(|item| plain(item.as_str()?, 4, most))
                .collect();
            let numbers = numbers.filter(|numbers| numbers.len() == count)?;
            let least = numbers.iter().copied().fold(f64::INFINITY, f64::min);
            let most = numbers.iter().copied().fold(0.0, f64::max);
            Some([least, most])
        };
        // Which one counts isn't certain, so they have to agree.
        let one = |key: &str, count: usize, most: f64| {
            let [least, most] = several(filament, key, count, most)?;
            (least == most).then_some(least)
        };
        let known_width =
            text("wall_generator") == Some("classic") && text("detect_thin_wall") == Some("0");
        let textured = |key: &str| {
            let textured = bed == "Textured PEI Plate";
            textured.then(|| one(key, 1, 160.0)).flatten()
        };
        Self {
            first_layer: length("initial_layer_print_height"),
            walls: text("wall_loops")
                .filter(|text| (1..=2).contains(&text.len()))
                .and_then(|text| text.parse().ok()),
            infill: text("sparse_infill_density").and_then(percent),
            infill_pattern: text("sparse_infill_pattern")
                .filter(|pattern| matches!(*pattern, "grid" | "gyroid"))
                .map(str::to_owned),
            supports: match text("enable_support") {
                Some("0") => Some(false),
                Some("1") => Some(true),
                _ => None,
            },
            brim: match text("brim_type") {
                Some("auto_brim") => Some(Brim::Auto),
                Some("no_brim") => Some(Brim::None),
                _ => None,
            },
            line: known_width
                .then(|| length("outer_wall_line_width"))
                .flatten(),
            first_layer_speed: several(process, "initial_layer_speed", 3, 2000.0),
            outer_wall_speed: several(process, "outer_wall_speed", 3, 2000.0),
            flow_limit: several(filament, "filament_max_volumetric_speed", 3, 1000.0),
            nozzle: [
                one("nozzle_temperature_initial_layer", 3, 500.0),
                one("nozzle_temperature", 3, 500.0),
            ],
            bed: [
                textured("textured_plate_temp_initial_layer"),
                textured("textured_plate_temp"),
            ],
            flow_ratio: one("filament_flow_ratio", 3, 3.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(value: Value) -> Settings {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn plain_values_are_shown_and_others_are_not_guessed() {
        let process = settings(json!({
            "initial_layer_print_height": "0.24", "wall_loops": "3",
            "sparse_infill_density": "18.5%", "sparse_infill_pattern": "gyroid",
            "enable_support": "1", "brim_type": "auto_brim", "wall_generator": "classic",
            "detect_thin_wall": "0", "outer_wall_line_width": "0.42",
            "initial_layer_speed": ["50", "60", "50"], "machine_start_gcode": "secret",
        }));
        let filament = settings(json!({
            "nozzle_temperature": ["220", "220", "220"], "textured_plate_temp": ["55"],
            "nozzle_temperature_initial_layer": ["220", "225", "220"],
            "filament_flow_ratio": ["0.98", "0.98", "0.98"],
        }));
        let facts = Facts::new(&process, &filament, "Textured PEI Plate");
        let expected = Facts {
            first_layer: Some(0.24),
            walls: Some(3),
            infill: Some(18.5),
            infill_pattern: Some("gyroid".to_owned()),
            supports: Some(true),
            brim: Some(Brim::Auto),
            line: Some(0.42),
            first_layer_speed: Some([50.0, 60.0]),
            nozzle: [None, Some(220.0)],
            bed: [None, Some(55.0)],
            flow_ratio: Some(0.98),
            ..Facts::default()
        };
        assert_eq!(facts, expected);
        // On another plate those temperatures don't count.
        let other = Facts::new(&process, &filament, "Cool Plate");
        assert_eq!(other.bed, [None, None]);

        let odd = settings(json!({
            "initial_layer_print_height": "90%", "wall_loops": ["2"],
            "sparse_infill_density": "110%", "enable_support": "yes", "brim_width": "5",
            "wall_generator": "arachne", "outer_wall_line_width": "0.42",
            "outer_wall_speed": ["200", "300"], "initial_layer_speed": ["50", "auto", "50"],
        }));
        let facts = Facts::new(&odd, &Settings::new(), "Textured PEI Plate");
        assert_eq!(facts, Facts::default());
    }
}
