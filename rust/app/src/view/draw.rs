//! Draws the scene with the graphics card into a picture that the window then shows.

use super::{
    Colours, Item,
    camera::{BED, Camera},
    pick::as_matrix,
};
use eframe::{
    egui::{self, TextureId},
    egui_wgpu::{
        RenderState,
        wgpu::{self, util::DeviceExt as _},
    },
};
use glam::{DMat4, DVec3, Mat4};
use std::{rc::Rc, sync::Arc};
use studio_mesh::{Bounds, Mesh};

const COLOUR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Smooths edges. Every graphics card supports four.
const SAMPLES: u32 = 4;
/// Three numbers for the place, then four bytes each for the direction and the colour.
const CORNER_BYTES: u64 = 20;
const PART_BYTES: u64 = 64 * 3 + 16 * 2;
const BACKGROUND: [u8; 3] = [0x14, 0x1B, 0x1C];
const GRID: [u8; 3] = [0x2C, 0x3B, 0x3C];
const GRID_MIDDLE: [u8; 3] = [0x46, 0x59, 0x54];
const BED_EDGE: [u8; 3] = [0x80, 0xA2, 0x98];
const SELECTED: [u8; 3] = [0xA4, 0xED, 0xCD];

pub struct Painter {
    state: RenderState,
    surfaces: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    bed: Corners,
    parts: Vec<Part>,
    /// One slot for each part, plus the last for lines.
    settings: Settings,
    outlines: Vec<Corners>,
    picture: Option<Picture>,
    drawn: Option<Drawn>,
}

/// Corners in the graphics card's memory.
struct Corners {
    buffer: wgpu::Buffer,
    count: u32,
}

struct Part {
    id: u32,
    mesh: Arc<Mesh>,
    colours: Colours,
    corners: Rc<Corners>,
    world: DMat4,
    bounds: Bounds,
}

struct Settings {
    buffer: wgpu::Buffer,
    group: wgpu::BindGroup,
    /// Bytes from one slot to the next.
    step: u64,
}

struct Picture {
    size: [u32; 2],
    id: TextureId,
    #[cfg(test)]
    texture: wgpu::Texture,
    result: wgpu::TextureView,
    smooth: wgpu::TextureView,
    depth: wgpu::TextureView,
}

/// What the picture shows, so it's only drawn again when that changes.
#[derive(Clone, PartialEq)]
struct Drawn {
    camera: Camera,
    size: [u32; 2],
    selected: Vec<u32>,
}

fn add_corner(bytes: &mut Vec<u8>, place: [f32; 3], normal: [i8; 3], colour: [u8; 3]) {
    bytes.extend(place.iter().flat_map(|number| number.to_le_bytes()));
    bytes.extend(normal.map(|number| number as u8));
    bytes.push(0);
    bytes.extend(colour);
    bytes.push(255);
}

/// Pairs of corners for the edges of a box.
fn box_edges(bounds: &Bounds, colour: [u8; 3]) -> Vec<u8> {
    let corner = |number: usize| {
        std::array::from_fn(|axis| {
            let side = if number >> axis & 1 == 0 {
                bounds.min
            } else {
                bounds.max
            };
            side[axis] as f32
        })
    };
    let mut bytes = Vec::new();
    for from in 0..8usize {
        for axis in 0..3 {
            let to = from | 1 << axis;
            if to != from {
                add_corner(&mut bytes, corner(from), [0; 3], colour);
                add_corner(&mut bytes, corner(to), [0; 3], colour);
            }
        }
    }
    bytes
}

fn bed_lines() -> Vec<u8> {
    let (mut bytes, size) = (Vec::new(), BED as f32);
    let mut line = |from: [f32; 2], to: [f32; 2], colour| {
        for [x, y] in [from, to] {
            add_corner(&mut bytes, [x, y, 0.0], [0; 3], colour);
        }
    };
    for step in 1..32 {
        let at = size * step as f32 / 32.0;
        let colour = if step == 16 { GRID_MIDDLE } else { GRID };
        line([at, 0.0], [at, size], colour);
        line([0.0, at], [size, at], colour);
    }
    let corners = [[0.0, 0.0], [size, 0.0], [size, size], [0.0, size]];
    for side in 0..4 {
        line(corners[side], corners[(side + 1) % 4], BED_EDGE);
    }
    bytes
}

fn surface(item: &Item) -> Vec<u8> {
    let triangles = item.mesh.triangles().len();
    let mut bytes = Vec::with_capacity(triangles * 3 * CORNER_BYTES as usize);
    for (triangle, corners) in item.mesh.corners().enumerate() {
        let [a, b, c] = corners.map(|corner| DVec3::from(corner.map(f64::from)));
        let normal = (b - a).cross(c - a).normalize_or_zero();
        let normal = (normal * 127.0)
            .round()
            .to_array()
            .map(|number| number as i8);
        let colours = item.colours.of(triangle as u32);
        for (corner, colour) in corners.into_iter().zip(colours) {
            add_corner(&mut bytes, corner, normal, colour);
        }
    }
    bytes
}

impl Painter {
    pub fn new(state: RenderState) -> Self {
        let device = &state.device;
        let shader = device.create_shader_module(wgpu::include_wgsl!("scene.wgsl"));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("part"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(PART_BYTES),
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("scene"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |vertex, fragment, topology| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: CORNER_BYTES,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Snorm8x4, 2 => Unorm8x4],
                    })],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(COLOUR.into())],
                }),
                primitive: wgpu::PrimitiveState {
                    topology,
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
            })
        };
        let surfaces = pipeline(
            "surface_corner",
            "surface",
            wgpu::PrimitiveTopology::TriangleList,
        );
        let lines = pipeline("line_corner", "line", wgpu::PrimitiveTopology::LineList);
        let bed = upload(device, &bed_lines());
        let settings = settings(device, &layout, 1);
        Self {
            surfaces,
            lines,
            layout,
            bed,
            parts: Vec::new(),
            settings,
            outlines: Vec::new(),
            picture: None,
            drawn: None,
            state,
        }
    }

    /// Replaces everything on the bed.
    pub fn show(&mut self, items: &[Item]) {
        let device = &self.state.device;
        let old = std::mem::take(&mut self.parts);
        let parts = items.iter().map(|item| {
            // Moving something doesn't change its shape, so the card already has it.
            let known = old
                .iter()
                .find(|part| Arc::ptr_eq(&part.mesh, &item.mesh) && part.colours == item.colours);
            Part {
                id: item.id,
                mesh: item.mesh.clone(),
                colours: item.colours.clone(),
                corners: known.map_or_else(
                    || Rc::new(upload(device, &surface(item))),
                    |part| part.corners.clone(),
                ),
                world: as_matrix(&item.transform),
                bounds: item.bounds,
            }
        });
        self.parts = parts.collect();
        if self.parts.len() != old.len() {
            self.settings = settings(device, &self.layout, self.parts.len() as u64 + 1);
        }
        self.drawn = None;
    }

    /// Draws if anything changed, and returns the picture.
    pub fn draw(&mut self, camera: Camera, size: [u32; 2], selected: &[u32]) -> TextureId {
        let limit = self.state.device.limits().max_texture_dimension_2d;
        let size = size.map(|pixels| pixels.clamp(1, limit));
        let picture = match self.picture.take() {
            Some(picture) if picture.size == size => picture,
            old => self.new_picture(old, size),
        };
        let id = picture.id;
        let wanted = Drawn {
            camera,
            size,
            selected: selected.to_vec(),
        };
        if self.drawn.as_ref() != Some(&wanted) {
            self.outline(selected);
            self.write_settings(&camera, size, selected);
            self.paint(&picture);
            self.drawn = Some(wanted);
        }
        self.picture = Some(picture);
        id
    }

    #[cfg(test)]
    pub fn texture(&self) -> &wgpu::Texture {
        &self.picture.as_ref().expect("something was drawn").texture
    }

    fn outline(&mut self, selected: &[u32]) {
        let device = &self.state.device;
        let chosen = self.parts.iter().filter(|part| selected.contains(&part.id));
        let outline = |part: &Part| upload(device, &box_edges(&part.bounds, SELECTED));
        self.outlines = chosen.map(outline).collect();
    }

    fn new_picture(&mut self, old: Option<Picture>, size: [u32; 2]) -> Picture {
        let device = &self.state.device;
        let texture = |format, sample_count, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("3D view"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: usage | wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        };
        let view =
            |texture: &wgpu::Texture| texture.create_view(&wgpu::TextureViewDescriptor::default());
        let none = wgpu::TextureUsages::empty();
        // The tests also copy it.
        let used = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC;
        let picture = texture(COLOUR, 1, used);
        let result = view(&picture);
        let mut renderer = self.state.renderer.write();
        if let Some(old) = old {
            renderer.free_texture(&old.id);
        }
        Picture {
            size,
            id: renderer.register_native_texture(device, &result, wgpu::FilterMode::Nearest),
            #[cfg(test)]
            texture: picture,
            result,
            smooth: view(&texture(COLOUR, SAMPLES, none)),
            depth: view(&texture(DEPTH, SAMPLES, none)),
        }
    }

    fn write_settings(&self, camera: &Camera, size: [u32; 2], selected: &[u32]) {
        let view = camera.matrix(f64::from(size[0]) / f64::from(size[1]));
        let eye = camera.eye().as_vec3();
        let write = |slot: usize, world: DMat4, tint: f32| {
            let matrices = [view * world, world, world.inverse().transpose()];
            let tint_colour = SELECTED.map(|part| f32::from(part) / 255.0);
            let numbers = matrices
                .iter()
                .flat_map(|matrix| Mat4::to_cols_array(&matrix.as_mat4()))
                .chain([eye.x, eye.y, eye.z, 1.0])
                .chain(tint_colour)
                .chain([tint]);
            let bytes: Vec<u8> = numbers.flat_map(f32::to_le_bytes).collect();
            let offset = slot as u64 * self.settings.step;
            self.state
                .queue
                .write_buffer(&self.settings.buffer, offset, &bytes);
        };
        for (slot, part) in self.parts.iter().enumerate() {
            let chosen = selected.contains(&part.id);
            write(slot, part.world, if chosen { 0.22 } else { 0.0 });
        }
        write(self.parts.len(), DMat4::IDENTITY, 0.0);
    }

    fn paint(&self, picture: &Picture) {
        let mut encoder = self
            .state
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let [r, g, b] = BACKGROUND.map(|part| f64::from(part) / 255.0);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("3D view"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &picture.smooth,
                    depth_slice: None,
                    resolve_target: Some(&picture.result),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &picture.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..wgpu::RenderPassDescriptor::default()
            });
            pass.set_pipeline(&self.lines);
            let lines = self.parts.len();
            for corners in std::iter::once(&self.bed).chain(&self.outlines) {
                set(&mut pass, &self.settings, lines, corners);
            }
            pass.set_pipeline(&self.surfaces);
            for (slot, part) in self.parts.iter().enumerate() {
                set(&mut pass, &self.settings, slot, &part.corners);
            }
        }
        self.state.queue.submit([encoder.finish()]);
    }
}

fn set(pass: &mut wgpu::RenderPass<'_>, settings: &Settings, slot: usize, corners: &Corners) {
    if corners.count == 0 {
        return;
    }
    pass.set_bind_group(0, &settings.group, &[(slot as u64 * settings.step) as u32]);
    pass.set_vertex_buffer(0, corners.buffer.slice(..));
    pass.draw(0..corners.count, 0..1);
}

fn upload(device: &wgpu::Device, bytes: &[u8]) -> Corners {
    Corners {
        buffer: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("corners"),
            contents: bytes,
            usage: wgpu::BufferUsages::VERTEX,
        }),
        count: (bytes.len() as u64 / CORNER_BYTES) as u32,
    }
}

fn settings(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, slots: u64) -> Settings {
    let align = u64::from(device.limits().min_uniform_buffer_offset_alignment);
    let step = PART_BYTES.next_multiple_of(align);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("parts"),
        size: step * slots,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("parts"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(PART_BYTES),
            }),
        }],
    });
    Settings {
        buffer,
        group,
        step,
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        if let Some(picture) = &self.picture {
            self.state.renderer.write().free_texture(&picture.id);
        }
    }
}

/// How many pixels a part of the window covers.
pub fn pixels(size: egui::Vec2, pixels_per_point: f32) -> [u32; 2] {
    [size.x, size.y].map(|points| (points * pixels_per_point).round().max(1.0) as u32)
}
