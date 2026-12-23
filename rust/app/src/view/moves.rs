//! Draws a sliced plate: every line that's going to be printed, as wide and as thick as it will be.

use super::{
    camera::Camera,
    draw::{COLOUR, DEPTH, SAMPLES, Settings, settings},
};
use eframe::egui_wgpu::wgpu::{self, util::DeviceExt as _};
use std::{collections::BTreeMap, ops::Range};
use studio_mesh::Bounds;
use studio_slicer::toolpath::Toolpath;

/// Three numbers for the place, four bytes for the kind of move, and the part's number.
const STOP_BYTES: usize = 20;
/// How many lines go in one piece. Graphics cards don't take everything at once.
pub const PIECE: usize = 4_000_000;
/// In place of a kind of move: nothing goes from the last stop to this one.
const JUMP: u8 = 255;
/// How many kinds of moves there can be.
pub const KINDS: usize = 128;
const LOOK_BYTES: u64 = 64 + 16 + 16 + 16 * KINDS as u64;
/// How bright the layers below the one that's looked at are.
const BELOW: f32 = 0.35;

/// The moves of a sliced plate, ready for the graphics card.
///
/// The nozzle goes from stop to stop. Each stop says how the nozzle got there, so a line takes two of
/// them, and most stops are the end of one line and the start of the next.
pub struct Moves {
    stops: Vec<u8>,
    /// The first line of each layer, and the end of the last one.
    layers: Vec<usize>,
    /// Around everything that's printed.
    pub bounds: Bounds,
}

/// Which of the moves to show, and how.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    /// Counted from 0. Nothing above it is shown.
    pub layer: usize,
    /// Nothing below it either.
    pub alone: bool,
    /// Only this part, by its place among [`Toolpath::objects`].
    pub part: Option<usize>,
    /// One for each of [`Toolpath::features`]. `None` hides those.
    pub colours: Vec<Option<[u8; 3]>>,
}

/// In steps of a hundredth of a millimetre, or of half that.
fn steps(size: f32, per_millimetre: f32) -> u8 {
    (size * per_millimetre).round().clamp(1.0, 255.0) as u8
}

impl Moves {
    pub fn new(path: &Toolpath) -> Self {
        let parts: BTreeMap<u32, u32> = path.objects.iter().copied().zip(1..).collect();
        // Everything about a kind of move, the way a stop has it.
        let kinds = path.kinds.iter().map(|kind| {
            let printed = kind.filament.is_some();
            let [width, height] = if printed {
                [steps(kind.width, 100.0), steps(kind.height, 200.0)]
            } else {
                // Travelling leaves nothing behind. This is only to see it.
                [12, 24]
            };
            // While travelling, the slicer still has the number of the part it just left.
            let part = kind.object.filter(|_| printed);
            let part = part.and_then(|part| parts.get(&part)).unwrap_or(&0);
            let mut bytes = [kind.feature, width, height, 0, 0, 0, 0, 0];
            bytes[4..].copy_from_slice(&part.to_le_bytes());
            (bytes, printed)
        });
        let kinds: Vec<_> = kinds.collect();
        let mut stops: Vec<u8> = Vec::with_capacity((path.segments + 2) * STOP_BYTES);
        let mut stop = |place: [f32; 3], kind: [u8; 8]| {
            stops.extend(place.map(f32::to_le_bytes).as_flattened());
            stops.extend(kind);
        };
        let (mut last, mut count) = (None, 0);
        let mut layers = Vec::with_capacity(path.layers.len() + 1);
        let mut bounds: Option<Bounds> = None;
        for layer in &path.layers {
            layers.push(count.max(1) - 1);
            let (mut min, mut max) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
            for segment in &layer.segments {
                if last != Some(segment.from) {
                    stop(segment.from, [JUMP, 0, 0, 0, 0, 0, 0, 0]);
                    count += 1;
                }
                let (kind, printed) = kinds[segment.kind as usize];
                stop(segment.to, kind);
                count += 1;
                last = Some(segment.to);
                if printed {
                    for end in [segment.from, segment.to] {
                        for axis in 0..3 {
                            min[axis] = min[axis].min(end[axis]);
                            max[axis] = max[axis].max(end[axis]);
                        }
                    }
                }
            }
            if min[0] <= max[0] {
                min[2] -= layer.height as f32;
                let layer = Bounds {
                    min: min.map(f64::from),
                    max: max.map(f64::from),
                };
                bounds = Some(bounds.map_or(layer, |bounds| bounds.with(&layer)));
            }
        }
        layers.push(count.max(1) - 1);
        Self {
            stops,
            layers,
            bounds: bounds.unwrap_or(Bounds {
                min: [0.0; 3],
                max: [1.0; 3],
            }),
        }
    }

    /// The lines that are shown: those below the layer, and those on it.
    fn shown(&self, look: &Look) -> [Range<usize>; 2] {
        let last = self.layers.len() - 1;
        let layer = look.layer.min(last.max(1) - 1);
        let (start, end) = (self.layers[layer], self.layers[(layer + 1).min(last)]);
        let below = if look.alone { start } else { 0 };
        [below..start, start..end]
    }
}

/// The moves in the graphics card's memory, and what draws them.
pub struct MovesPainter {
    pipeline: wgpu::RenderPipeline,
    /// One slot for the layers below, and one for the layer itself.
    settings: Settings,
    pieces: Vec<wgpu::Buffer>,
    /// How many lines are in each of them.
    piece: usize,
    shown: [Range<usize>; 2],
    look: Look,
    /// Nothing is above the layer that's looked at.
    whole: bool,
}

impl MovesPainter {
    pub fn new(device: &wgpu::Device, moves: &Moves, look: Look, piece: usize) -> Self {
        let source = concat!(include_str!("light.wgsl"), include_str!("moves.wgsl"));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("moves"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("look"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(LOOK_BYTES),
                },
                count: None,
            }],
        });
        let from = wgpu::vertex_attr_array![0 => Float32x3];
        let to = wgpu::vertex_attr_array![1 => Float32x3, 2 => Uint8x4, 3 => Uint32];
        let buffer = |attributes| {
            Some(wgpu::VertexBufferLayout {
                array_stride: STOP_BYTES as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes,
            })
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("moves"),
            layout: Some(
                &device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("moves"),
                    bind_group_layouts: &[Some(&layout)],
                    immediate_size: 0,
                }),
            ),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("move_corner"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                buffers: &[buffer(&from[..]), buffer(&to[..])],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("move_surface"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                targets: &[Some(COLOUR.into())],
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..wgpu::PrimitiveState::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::GreaterEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..wgpu::MultisampleState::default()
            },
            multiview_mask: None,
            cache: None,
        });
        // Each piece also has the first stop of the next one, where its last line ends.
        let count = moves.stops.len() / STOP_BYTES;
        let pieces = (0..count).step_by(piece).map(|start| {
            let end = (start + piece + 1).min(count);
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("moves"),
                contents: &moves.stops[start * STOP_BYTES..end * STOP_BYTES],
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        let pieces = pieces.collect();
        let mut painter = Self {
            pipeline,
            settings: settings(device, &layout, 2, LOOK_BYTES),
            pieces,
            piece,
            shown: [0..0, 0..0],
            whole: false,
            look: look.clone(),
        };
        painter.set(moves, look);
        painter
    }

    /// Returns whether that changes the picture.
    pub fn set(&mut self, moves: &Moves, look: Look) -> bool {
        let shown = moves.shown(&look);
        let changed = self.look != look || self.shown != shown;
        self.whole = moves.layers.last() == Some(&shown[1].end);
        (self.look, self.shown) = (look, shown);
        changed
    }

    pub fn write_settings(&self, queue: &wgpu::Queue, camera: &Camera, aspect: f64) {
        let (view, eye) = (camera.matrix(aspect).as_mat4(), camera.eye().as_vec3());
        let below = if self.whole { 1.0 } else { BELOW };
        for (slot, bright) in (0..).zip([below, 1.0]) {
            let mut bytes = Vec::with_capacity(LOOK_BYTES as usize);
            let add = |bytes: &mut Vec<u8>, numbers: &[f32]| {
                bytes.extend(numbers.iter().flat_map(|number| number.to_le_bytes()));
            };
            add(&mut bytes, &view.to_cols_array());
            add(&mut bytes, &[eye.x, eye.y, eye.z, 1.0]);
            let part = self.look.part.map_or(0, |part| part as u32 + 1);
            bytes.extend(part.to_le_bytes());
            add(&mut bytes, &[bright, 0.0, 0.0]);
            for kind in 0..KINDS {
                let colour = self.look.colours.get(kind).copied().flatten();
                let [r, g, b] = colour
                    .unwrap_or_default()
                    .map(|part| f32::from(part) / 255.0);
                add(
                    &mut bytes,
                    &[r, g, b, f32::from(u8::from(colour.is_some()))],
                );
            }
            queue.write_buffer(&self.settings.buffer, slot * self.settings.step, &bytes);
        }
    }

    pub fn paint(&self, pass: &mut wgpu::RenderPass<'_>) {
        pass.set_pipeline(&self.pipeline);
        for (slot, lines) in (0..).zip(&self.shown) {
            let offset = (slot * self.settings.step) as u32;
            pass.set_bind_group(0, &self.settings.group, &[offset]);
            for (number, piece) in self.pieces.iter().enumerate() {
                let start = number * self.piece;
                let (from, to) = (lines.start.max(start), lines.end.min(start + self.piece));
                if from >= to {
                    continue;
                }
                let place = |stop: usize| ((stop - start) * STOP_BYTES) as u64;
                pass.set_vertex_buffer(0, piece.slice(place(from)..place(to)));
                pass.set_vertex_buffer(1, piece.slice(place(from + 1)..place(to + 1)));
                pass.draw(0..6, 0..(to - from) as u32);
            }
        }
    }
}
