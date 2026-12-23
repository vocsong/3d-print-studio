//! Parts made from dimensions, so the dimensions can be changed later.

use serde::{Deserialize, Serialize};

/// The smallest and largest side of anything made here, in millimetres.
pub const DIMENSIONS: std::ops::RangeInclusive<f64> = 0.02..=10_000.0;
/// Rounded or bevelled edges, and rows of holes.
const MAX_FEATURES: usize = 16;
/// In one row.
const MAX_HOLES: u32 = 16;
const SMALLEST: f64 = 0.02;
/// How much deeper than the longest part a hole can be, so it goes all the way through.
const PAST_THE_END: f64 = 1.0;
const FURTHEST: f64 = 1_000_000.0;

/// All lengths are in millimetres. The part stands on the bed with its corner at zero, or its
/// middle for round ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub base: Base,
    /// Only for a block.
    #[serde(default)]
    pub edges: Option<Edges>,
    #[serde(default)]
    pub holes: Vec<Holes>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case", deny_unknown_fields)]
pub enum Base {
    Block {
        width: f64,
        depth: f64,
        height: f64,
    },
    Cylinder {
        diameter: f64,
        height: f64,
    },
    Sphere {
        diameter: f64,
    },
    OpenBox {
        width: f64,
        depth: f64,
        height: f64,
        wall: f64,
    },
    /// An open box with walls that divide it from front to back.
    Tray {
        width: f64,
        depth: f64,
        height: f64,
        wall: f64,
        dividers: u32,
    },
    /// Two plates at a right angle, with a hole in each.
    Bracket {
        width: f64,
        depth: f64,
        height: f64,
        wall: f64,
        hole: f64,
    },
    Spacer {
        diameter: f64,
        hole: f64,
        height: f64,
    },
    /// A plate with a hole near each corner.
    MountingPlate {
        width: f64,
        depth: f64,
        height: f64,
        hole: f64,
        inset: f64,
    },
    /// A plate with one hole, to hang it by.
    Label {
        width: f64,
        depth: f64,
        height: f64,
        hole: f64,
        inset: f64,
    },
    /// A peg and a ring, to find out how much room a printed fit needs.
    FitTest {
        peg: f64,
        /// How much wider the hole is than the peg.
        clearance: f64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edges {
    pub kind: EdgeKind,
    pub size: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeKind {
    Round,
    Bevel,
}

/// A row of equal holes. Places are on the part itself, wherever it stands on the plate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Holes {
    pub start: [f64; 3],
    pub direction: [f64; 3],
    pub diameter: f64,
    pub depth: f64,
    pub count: u32,
    /// From each hole to the next.
    pub step: [f64; 3],
}

impl Base {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Block { .. } => "Block",
            Self::Cylinder { .. } => "Cylinder",
            Self::Sphere { .. } => "Sphere",
            Self::OpenBox { .. } => "Open box",
            Self::Tray { .. } => "Tray",
            Self::Bracket { .. } => "Bracket",
            Self::Spacer { .. } => "Spacer",
            Self::MountingPlate { .. } => "Mounting plate",
            Self::Label { .. } => "Label",
            Self::FitTest { .. } => "Fit test",
        }
    }

    /// Each kind of part with sensible dimensions to start from.
    pub fn all() -> [Self; 10] {
        [
            Self::Block {
                width: 20.0,
                depth: 20.0,
                height: 20.0,
            },
            Self::Cylinder {
                diameter: 20.0,
                height: 20.0,
            },
            Self::Sphere { diameter: 20.0 },
            Self::OpenBox {
                width: 40.0,
                depth: 30.0,
                height: 16.0,
                wall: 2.0,
            },
            Self::Tray {
                width: 60.0,
                depth: 40.0,
                height: 16.0,
                wall: 2.0,
                dividers: 1,
            },
            Self::Bracket {
                width: 30.0,
                depth: 25.0,
                height: 25.0,
                wall: 3.0,
                hole: 4.0,
            },
            Self::Spacer {
                diameter: 12.0,
                hole: 5.0,
                height: 6.0,
            },
            Self::MountingPlate {
                width: 40.0,
                depth: 30.0,
                height: 3.0,
                hole: 4.0,
                inset: 6.0,
            },
            Self::Label {
                width: 40.0,
                depth: 20.0,
                height: 2.0,
                hole: 3.0,
                inset: 4.0,
            },
            Self::FitTest {
                peg: 6.0,
                clearance: 0.2,
            },
        ]
    }

    /// The front left and back right corners of what it covers, seen from above.
    pub fn footprint(&self) -> [[f64; 2]; 2] {
        match *self {
            Self::Block { width, depth, .. }
            | Self::OpenBox { width, depth, .. }
            | Self::Tray { width, depth, .. }
            | Self::Bracket { width, depth, .. }
            | Self::MountingPlate { width, depth, .. }
            | Self::Label { width, depth, .. } => [[0.0; 2], [width, depth]],
            Self::Cylinder { diameter, .. }
            | Self::Sphere { diameter }
            | Self::Spacer { diameter, .. } => [[-diameter / 2.0; 2], [diameter / 2.0; 2]],
            Self::FitTest { .. } => [[0.0; 2], [36.0, 16.0]],
        }
    }

    pub fn height(&self) -> f64 {
        match *self {
            Self::Block { height, .. }
            | Self::Cylinder { height, .. }
            | Self::OpenBox { height, .. }
            | Self::Tray { height, .. }
            | Self::Bracket { height, .. }
            | Self::Spacer { height, .. }
            | Self::MountingPlate { height, .. }
            | Self::Label { height, .. } => height,
            Self::Sphere { diameter } => diameter,
            Self::FitTest { .. } => 8.0,
        }
    }

    fn check(&self) -> Result<(), &'static str> {
        let sides: &[f64] = match self {
            Self::Block {
                width,
                depth,
                height,
            } => &[*width, *depth, *height],
            Self::Cylinder { diameter, height } => &[*diameter, *height],
            Self::Sphere { diameter } => &[*diameter],
            Self::OpenBox {
                width,
                depth,
                height,
                wall,
            }
            | Self::Tray {
                width,
                depth,
                height,
                wall,
                ..
            } => &[*width, *depth, *height, *wall],
            Self::Bracket {
                width,
                depth,
                height,
                wall,
                hole,
            } => &[*width, *depth, *height, *wall, *hole],
            Self::Spacer {
                diameter,
                hole,
                height,
            } => &[*diameter, *hole, *height],
            Self::MountingPlate {
                width,
                depth,
                height,
                hole,
                inset,
            }
            | Self::Label {
                width,
                depth,
                height,
                hole,
                inset,
            } => &[*width, *depth, *height, *hole, *inset],
            Self::FitTest { peg, clearance } => {
                let steps = |value: f64| (value * 100.0 - (value * 100.0).round()).abs() < 1e-6;
                let good = (4.0..=10.0).contains(peg)
                    && (0.0..=2.0).contains(clearance)
                    && steps(*peg)
                    && steps(*clearance);
                return need(
                    good,
                    "Use a peg of 4 to 10 mm and 0 to 2 mm of room, in steps of 0.01 mm.",
                );
            }
        };
        need(
            sides.iter().all(|side| DIMENSIONS.contains(side)),
            "Every dimension must be between 0.02 and 10,000 mm.",
        )?;
        match *self {
            Self::OpenBox {
                width,
                depth,
                height,
                wall,
            } => thin_enough(width, depth, height, wall),
            Self::Tray {
                width,
                depth,
                height,
                wall,
                dividers,
            } => {
                thin_enough(width, depth, height, wall)?;
                need(dividers <= 8, "A tray can have up to 8 dividers.")?;
                let space = (width - 2.0 * wall) / f64::from(dividers + 1);
                need(
                    dividers == 0 || space > wall + SMALLEST,
                    "The dividers don't fit. Use fewer, or make the tray wider.",
                )
            }
            Self::Bracket {
                width,
                depth,
                height,
                wall,
                hole,
            } => {
                thin_enough(width, depth, height, wall)?;
                let room = width.min(depth - wall).min(height - wall);
                need(
                    hole + 2.0 * SMALLEST < room,
                    "The holes are too large for the bracket.",
                )
            }
            Self::Spacer { diameter, hole, .. } => need(
                hole + 2.0 * SMALLEST < diameter,
                "The hole must be narrower than the spacer.",
            ),
            Self::MountingPlate {
                width,
                depth,
                hole,
                inset,
                ..
            }
            | Self::Label {
                width,
                depth,
                hole,
                inset,
                ..
            } => need(
                inset > hole / 2.0 + SMALLEST && width.min(depth) > 2.0 * inset + hole + SMALLEST,
                "The holes don't fit. Make them smaller, or move them.",
            ),
            _ => Ok(()),
        }
    }
}

fn thin_enough(width: f64, depth: f64, height: f64, wall: f64) -> Result<(), &'static str> {
    need(
        2.0 * wall + SMALLEST < width.min(depth) && wall + SMALLEST < height,
        "The walls are too thick for that size.",
    )
}

fn need(good: bool, reason: &'static str) -> Result<(), &'static str> {
    if good { Ok(()) } else { Err(reason) }
}

impl Holes {
    pub fn check(&self) -> Result<(), &'static str> {
        let near = |place: &[f64; 3]| place.iter().all(|value| value.abs() <= FURTHEST);
        need(
            near(&self.start) && near(&self.direction) && near(&self.step),
            "The holes are too far away.",
        )?;
        need(
            self.direction.iter().any(|part| part.abs() > 1e-8),
            "The holes need a direction.",
        )?;
        need(
            DIMENSIONS.contains(&self.diameter)
                && (*DIMENSIONS.start()..=DIMENSIONS.end() + PAST_THE_END).contains(&self.depth),
            "Holes must be between 0.02 and 10,000 mm wide and deep.",
        )?;
        need(
            (1..=MAX_HOLES).contains(&self.count),
            "A row can have 1 to 16 holes.",
        )
    }
}

impl Recipe {
    pub fn new(base: Base) -> Self {
        Self {
            base,
            edges: None,
            holes: Vec::new(),
        }
    }

    fn features(&self) -> usize {
        self.holes.len() + usize::from(self.edges.is_some())
    }

    /// Whether another row of holes can be added.
    pub fn takes_more_holes(&self) -> bool {
        self.features() < MAX_FEATURES && !matches!(self.base, Base::FitTest { .. })
    }

    /// Whether the dimensions make sense together. Doesn't build anything.
    pub fn check(&self) -> Result<(), &'static str> {
        self.base.check()?;
        if let Some(edges) = &self.edges {
            let Base::Block { width, depth, .. } = self.base else {
                return Err("Only a block can have rounded or bevelled edges.");
            };
            need(
                DIMENSIONS.contains(&edges.size) && edges.size < width.min(depth) / 2.0,
                "The rounding or bevel must be less than half the block's width and depth.",
            )?;
        }
        need(
            self.features() <= MAX_FEATURES,
            "A part can have up to 16 rows of holes, or 15 with rounded or bevelled edges.",
        )?;
        let fit_test = matches!(self.base, Base::FitTest { .. });
        need(
            !fit_test || self.holes.is_empty(),
            "A fit test can't have holes. Split it first to change its pieces.",
        )?;
        self.holes.iter().try_for_each(Holes::check)
    }
}
