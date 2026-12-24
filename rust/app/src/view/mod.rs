//! The 3D view of one plate.

mod camera;
mod draw;
mod marks;
mod moves;
mod pick;
mod skins;
mod still;

pub use camera::Camera;
use camera::Ray;
use draw::{Painter, pixels};
use eframe::{
    egui::{Color32, CursorIcon, Image, Key, PointerButton, Pos2, Response, Sense, Ui, Vec2},
    egui_wgpu::RenderState,
};
use glam::{DVec2, DVec3};
pub use marks::Mark;
use marks::Screen;
pub use moves::{Look, Moves};
pub use pick::{Dab, Hit};
pub use skins::Skin;
use std::{collections::BTreeMap, sync::Arc};
pub use still::{Still, draw_still};
use studio_mesh::{Bounds, Colour, Mesh, Transform};
use studio_scene::{Force, Object, Scene};

/// An object with its mesh, ready to draw.
pub struct Item {
    pub id: u32,
    pub mesh: Arc<Mesh>,
    pub transform: Transform,
    /// After the transform.
    pub bounds: Bounds,
    pub colours: Colours,
    pub skin: Option<Skin>,
}

/// What colour each triangle is. Filaments win over colours and pictures that are only for show.
#[derive(Clone, PartialEq)]
pub struct Colours {
    base: [u8; 3],
    /// Triangles without paint show the picture.
    pictured: bool,
    corners: BTreeMap<u32, [[u8; 3]; 3]>,
}

/// Which paint to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum Layer {
    /// How it's going to look.
    #[default]
    Filaments,
    Supports,
    Seams,
}

const PLAIN: [u8; 3] = [0xC9, 0xCD, 0xD6];
/// Parts that don't print, such as another slicer's cut-outs.
const NOT_PRINTED: [u8; 3] = [0x7A, 0x6E, 0x58];
pub const ENFORCED: [u8; 3] = [0x3D, 0x9B, 0xE8];
pub const BLOCKED: [u8; 3] = [0xE0, 0x55, 0x50];

fn opaque([r, g, b, _]: Colour) -> [u8; 3] {
    [r, g, b]
}

impl Colours {
    pub fn new<F>(object: &Object<F>, scene: &Scene<F>, layer: Layer) -> Self {
        let guides = match layer {
            Layer::Filaments => None,
            Layer::Supports => Some(&object.support_paint),
            Layer::Seams => Some(&object.seam_paint),
        };
        if let Some(guides) = guides {
            let colour = |force: &Force| match force {
                Force::Enforce => ENFORCED,
                Force::Block => BLOCKED,
            };
            let corners = guides
                .iter()
                .map(|(face, force)| (*face, [colour(force); 3]));
            return Self {
                base: PLAIN,
                pictured: false,
                corners: corners.collect(),
            };
        }
        let filament = |id: u32| {
            let found = scene.filaments.iter().find(|filament| filament.id == id);
            found.map_or(PLAIN, |filament| opaque(filament.colour))
        };
        let base = match (object.filament, object.colour) {
            _ if !object.printable => NOT_PRINTED,
            (Some(id), _) => filament(id),
            (None, Some(colour)) => opaque(colour),
            (None, None) => PLAIN,
        };
        let mut corners: BTreeMap<_, _> = object
            .corner_colours
            .iter()
            .map(|(face, colours)| (*face, colours.map(opaque)))
            .collect();
        for (face, id) in &object.face_filaments {
            corners.insert(*face, [filament(*id); 3]);
        }
        Self {
            base,
            pictured: object.texture.is_some() && object.filament.is_none() && object.printable,
            corners,
        }
    }

    /// Four bytes for each corner of this many triangles. The last is 0 where a picture shows.
    fn write(&self, triangles: usize, bytes: &mut Vec<u8>) {
        let [red, green, blue] = self.base;
        let plain = [[red, green, blue, if self.pictured { 0 } else { 255 }]; 3];
        let mut painted = self.corners.iter().peekable();
        for triangle in 0..triangles as u32 {
            match painted.next_if(|(face, _)| **face == triangle) {
                None => bytes.extend(plain.as_flattened()),
                Some((_, corners)) => {
                    for [red, green, blue] in corners {
                        bytes.extend([*red, *green, *blue, 255]);
                    }
                }
            }
        }
    }
}

/// Where to look from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LookFrom {
    /// So that everything on the plate is in the picture.
    Fit,
    Above,
    Bed,
}

pub struct View {
    painter: Painter,
    items: Vec<Item>,
    /// What a click finds, if it isn't what's shown.
    targets: Option<Vec<Item>>,
    camera: Camera,
    /// A sliced plate is shown, and this is how large it is.
    sliced: Option<Bounds>,
    /// Look at everything the next time it's drawn, when the size is known.
    fitting: bool,
    dragging: Option<Dragging>,
    /// Where the brush was last while it's painting, and what was there.
    brush: Option<(Pos2, Option<Hit>)>,
    /// How high it was drawn last.
    height: f32,
}

/// What dragging does to an object. Anywhere else it turns the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drag {
    Turn,
    /// The same, but it also says what the pointer is above.
    Point,
    /// Only if it's selected.
    Move,
    Paint,
}

/// Objects that follow the pointer across the bed.
struct Dragging {
    /// Where on the object it was picked up.
    from: DVec3,
    by: DVec2,
}

/// What the user did in the view.
#[derive(Debug, Clone, PartialEq)]
pub enum Pointed {
    /// A surface, or nothing. `add` is for picking several.
    Clicked {
        hit: Option<Hit>,
        add: bool,
    },
    /// The selected objects are being dragged. In millimetres, from where they started.
    Dragging([f64; 2]),
    Dropped([f64; 2]),
    /// The drag was cancelled.
    LetGo,
    /// The brush went over these, in this order.
    Painting(Vec<Dab>),
    /// The brush was lifted.
    Painted,
    /// The pointer is above this, or nothing. Only for painting and pointing.
    Over(Option<Hit>),
}

/// Shorter drags are probably just an unsteady click.
const SHORTEST_DRAG: f64 = 0.08;

impl View {
    pub fn new(state: RenderState) -> Self {
        Self {
            painter: Painter::new(state),
            items: Vec::new(),
            targets: None,
            camera: Camera::bed(),
            sliced: None,
            fitting: true,
            dragging: None,
            brush: None,
            height: 1.0,
        }
    }

    /// How wide a pixel is at this distance, in millimetres.
    pub fn pixel(&self, distance: f64) -> f64 {
        self.camera.pixel(distance, f64::from(self.height))
    }

    /// Replaces what's on the bed. Looks at all of it if `fit` is true, or if it would all be out
    /// of sight otherwise.
    pub fn show_items(&mut self, items: Vec<Item>, fit: bool) {
        self.painter.show(&items);
        self.items = items;
        self.targets = None;
        self.fitting |= fit || !self.sees_something();
    }

    /// Shows a sliced plate instead of parts, and only that from now on. Later calls change what of it
    /// is shown, and have to come with the same moves.
    pub fn show_moves(&mut self, moves: &Moves, look: Look) {
        self.painter.show_moves(moves, look);
        self.sliced = Some(moves.bounds);
    }

    /// Makes clicks find these from now on, until something else is shown. They're what a tool
    /// works on, while the view shows what it would make of them.
    pub fn pick_from(&mut self, targets: Vec<Item>) {
        self.targets = Some(targets);
    }

    pub fn camera(&self) -> Camera {
        self.camera
    }

    /// Looks from here from now on.
    pub fn set_camera(&mut self, camera: Camera) {
        (self.camera, self.fitting) = (camera, false);
    }

    /// Turns to a place on the plate and gets close to it.
    pub fn look_at(&mut self, place: &Bounds) {
        self.fitting = false;
        self.camera = self.camera.close_to(place);
    }

    fn sees_something(&self) -> bool {
        // Roughly is enough, so this pretends the view is square.
        let screen = self.camera.matrix(1.0);
        self.items.is_empty()
            || self.items.iter().any(|item| {
                let middle = DVec3::from(item.bounds.min).midpoint(item.bounds.max.into());
                let place = screen * middle.extend(1.0);
                place.w > 0.0 && place.x.abs().max(place.y.abs()) < place.w
            })
    }

    fn fit(&mut self, aspect: f64) {
        self.fitting = false;
        let boxes = self.items.iter().map(|item| item.bounds).chain(self.sliced);
        let all = boxes.reduce(|a, b| a.with(&b));
        self.camera = all.map_or_else(Camera::bed, |bounds| Camera::around(&bounds, aspect));
    }

    /// The buttons that go above the view.
    pub fn show_tools(&mut self, ui: &mut Ui) {
        if ui
            .button("Fit")
            .on_hover_text("Show everything on this plate")
            .clicked()
        {
            self.look_from(LookFrom::Fit);
        }
        if ui.button("From above").clicked() {
            self.look_from(LookFrom::Above);
        }
        if ui.button("Whole bed").clicked() {
            self.look_from(LookFrom::Bed);
        }
    }

    pub fn look_from(&mut self, place: LookFrom) {
        match place {
            LookFrom::Fit => self.fitting = true,
            LookFrom::Above => self.camera = self.camera.looking_down(),
            LookFrom::Bed => self.camera = Camera::bed(),
        }
    }

    /// Draws the view with `marks` over it, and handles the pointer.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        size: Vec2,
        selected: &[u32],
        drag: Drag,
        marks: &[Mark],
    ) -> Option<Pointed> {
        let size = size.max(Vec2::splat(40.0)).round();
        self.height = size.y;
        if self.fitting {
            self.fit(f64::from(size.x / size.y));
        }
        let picture = self
            .painter
            .draw(self.camera, pixels(size, ui.pixels_per_point()), selected);
        let image = Image::new((picture, size))
            .alt_text("3D view")
            .bg_fill(Color32::BLACK)
            .sense(Sense::click_and_drag());
        let response = ui.add(image);
        let screen = Screen::new(&self.camera, response.rect);
        marks::draw(&ui.painter_at(response.rect), &screen, marks);
        let held = self.dragging.is_some();
        let cursor = match drag {
            Drag::Paint | Drag::Point => CursorIcon::Crosshair,
            _ if held => CursorIcon::Grabbing,
            _ => CursorIcon::Grab,
        };
        let response = response.on_hover_cursor(cursor);
        let place = |at: Pos2| {
            let at = at - response.rect.min;
            DVec2::new(f64::from(at.x / size.x), f64::from(at.y / size.y))
        };

        let modifiers = ui.input(|input| input.modifiers);
        let started = response.drag_started_by(PointerButton::Primary) && !modifiers.shift;
        let pressed = ui.input(|input| input.pointer.press_origin());
        let pressed = pressed.filter(|_| started);
        match drag {
            Drag::Turn | Drag::Point => {}
            Drag::Move => {
                let picked = pressed.and_then(|at| self.pick_up(place(at), size, selected));
                self.dragging = picked.or(self.dragging.take());
            }
            Drag::Paint => {
                let start = pressed.filter(|at| self.hit(place(*at), size).is_some());
                self.brush = start.map(|at| (at, None)).or(self.brush);
            }
        }
        if let Some((last, before)) = self.brush {
            ui.ctx().request_repaint();
            if !response.dragged() && !response.drag_stopped() {
                self.brush = None;
                return Some(Pointed::Painted);
            }
            // Every pixel, so it leaves no gaps, however fast it goes.
            let now = response.interact_pointer_pos().unwrap_or(last);
            let steps = last.distance(now).ceil().clamp(1.0, 4000.0) as u16;
            let first = u16::from(pressed.is_none());
            let places = (first..=steps)
                .map(|step| place(last.lerp(now, f32::from(step) / f32::from(steps))))
                .collect::<Vec<_>>();
            let (dabs, end) = self.stroke(&places, size, before);
            self.brush = Some((now, end));
            return Some(Pointed::Painting(dabs));
        }
        if let Some(dragging) = &self.dragging {
            let from = dragging.from;
            if ui.input(|input| input.key_pressed(Key::Escape)) {
                self.dragging = None;
                return Some(Pointed::LetGo);
            }
            let to = response
                .interact_pointer_pos()
                .and_then(|at| self.on_level(place(at), size, from.z));
            let by = to.map_or(dragging.by, |to| (to - from).truncate());
            if response.drag_stopped() {
                self.dragging = None;
                if by.length() < SHORTEST_DRAG {
                    return Some(Pointed::LetGo);
                }
                // A hundredth of a millimetre is finer than any printer.
                let rounded = (by * 100.0).round() / 100.0;
                return Some(Pointed::Dropped(rounded.to_array()));
            }
            if response.dragged() {
                self.dragging = Some(Dragging { from, by });
                return Some(Pointed::Dragging(by.to_array()));
            }
            // The button came up somewhere this window couldn't see.
            self.dragging = None;
            return Some(Pointed::LetGo);
        }

        self.turn(ui, &response, size);
        if !response.clicked() {
            let hovering = matches!(drag, Drag::Paint | Drag::Point) && !response.dragged();
            let over = response.hover_pos().filter(|_| hovering);
            let over = over.and_then(|at| self.hit(place(at), size));
            return hovering.then_some(Pointed::Over(over));
        }
        let at = place(response.interact_pointer_pos()?);
        Some(Pointed::Clicked {
            hit: self.hit(at, size),
            add: modifiers.shift || modifiers.command,
        })
    }

    /// Moves the camera.
    fn turn(&mut self, ui: &Ui, response: &Response, size: Vec2) {
        let before = self.camera;
        let slide = ui.input(|input| input.modifiers.shift);
        let moved = response.drag_delta();
        let moved = DVec2::new(f64::from(moved.x), f64::from(moved.y)) / f64::from(size.y);
        if response.dragged_by(PointerButton::Primary) && !slide {
            self.camera.orbit(moved);
        } else if response.dragged() {
            self.camera.pan(moved);
        }
        if response.contains_pointer() {
            // Two fingers on a trackpad scroll or pinch.
            let (scroll, pinch) =
                ui.input(|input| (input.smooth_scroll_delta().y, input.zoom_delta()));
            let factor = f64::from(scroll * 0.004).exp() * f64::from(pinch);
            if factor != 1.0 {
                self.camera.zoom(factor);
            }
        }
        if self.camera != before {
            ui.ctx().request_repaint();
        }
    }

    fn pick_up(&self, at: DVec2, size: Vec2, selected: &[u32]) -> Option<Dragging> {
        let hit = self.hit(at, size)?;
        let ray = self.camera.ray(at, f64::from(size.x / size.y));
        // Seen from the side, a small movement on the screen would be a huge one on the bed.
        let steep = ray.direction.z.abs() > 0.1;
        (steep && selected.contains(&hit.object)).then(|| Dragging {
            from: ray.from + ray.direction * hit.distance,
            by: DVec2::ZERO,
        })
    }

    /// The point under the pointer at this height.
    fn on_level(&self, at: DVec2, size: Vec2, height: f64) -> Option<DVec3> {
        let ray = self.camera.ray(at, f64::from(size.x / size.y));
        let away = (height - ray.from.z) / ray.direction.z;
        // Above the horizon there's no such point.
        (away > 0.0 && away.is_finite()).then(|| ray.from + ray.direction * away)
    }

    fn hit(&self, at: DVec2, size: Vec2) -> Option<Hit> {
        let ray = self.camera.ray(at, f64::from(size.x / size.y));
        pick::pick(self.targets.as_ref().unwrap_or(&self.items), ray)
    }

    /// What's at each of these places, which must be on a straight line, and what's at the last
    /// one. `before` is what was at the place before the first.
    fn stroke(
        &self,
        places: &[DVec2],
        size: Vec2,
        mut before: Option<Hit>,
    ) -> (Vec<Dab>, Option<Hit>) {
        let aspect = f64::from(size.x / size.y);
        let rays: Vec<Ray> = places
            .iter()
            .map(|at| self.camera.ray(*at, aspect))
            .collect();
        let hits = pick::pick_row(self.targets.as_ref().unwrap_or(&self.items), &rays);
        let mut dabs = Vec::new();
        for ((hit, ray), at) in hits.into_iter().zip(rays).zip(places) {
            // Beside the view there may be more of the part, but nobody can see that.
            let in_view = at.cmpge(DVec2::ZERO).all() && at.cmple(DVec2::ONE).all();
            let hit = hit.filter(|_| in_view);
            dabs.extend(hit.map(|hit| Dab::new(hit, before, ray)));
            before = hit;
        }
        (dabs, before)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::{
        egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase},
        egui_wgpu::{WgpuSetup, WgpuSetupCreateNew, wgpu},
    };
    use egui_kittest::Harness;
    use std::{
        ops::{Deref, DerefMut},
        sync::{Mutex, MutexGuard, PoisonError},
    };
    use studio_mesh::{Image, Sampler, Unit};
    use studio_reference::repository;
    use studio_slicer::toolpath::{Kind, Segment, Toolpath};

    const RED: [u8; 3] = [230, 30, 30];
    const GREEN: [u8; 3] = [30, 200, 30];
    const SIZE: Vec2 = Vec2::new(600.0, 400.0);

    struct App {
        view: View,
        selected: Vec<u32>,
        drag: Drag,
        marks: Vec<Mark>,
        pointed: Vec<Pointed>,
        state: RenderState,
    }

    impl eframe::App for App {
        fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
            let pointed = self
                .view
                .show(ui, SIZE, &self.selected, self.drag, &self.marks);
            self.pointed.extend(pointed);
        }
    }

    pub fn item(id: u32, file: &str, rows: [[f64; 4]; 3], base: [u8; 3]) -> Item {
        let bytes = std::fs::read(repository().join("rust/reference/inputs").join(file));
        let mesh = Mesh::from_stl(&bytes.unwrap(), Unit::Millimetre).unwrap();
        let transform = Transform::new(rows).unwrap();
        Item {
            id,
            bounds: mesh.placed_bounds(&transform).unwrap(),
            mesh: Arc::new(mesh),
            transform,
            colours: Colours {
                base,
                pictured: false,
                corners: BTreeMap::new(),
            },
            skin: None,
        }
    }

    /// Windows' own software renderer crashes when several windows draw at once, so the tests take
    /// turns.
    static TURN: Mutex<()> = Mutex::new(());

    struct Window {
        harness: Harness<'static, App>,
        // Last, so the window is gone before the next one opens.
        _turn: MutexGuard<'static, ()>,
    }

    impl Deref for Window {
        type Target = Harness<'static, App>;

        fn deref(&self) -> &Self::Target {
            &self.harness
        }
    }

    impl DerefMut for Window {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.harness
        }
    }

    /// A turned red cube, and a stretched and mirrored green ball partly behind it.
    fn window() -> Window {
        window_with(egui_kittest::wgpu::default_wgpu_setup())
    }

    fn window_with(graphics: WgpuSetup) -> Window {
        let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
        let items = vec![
            item(
                7,
                "cube-binary.stl",
                [
                    [24.0, -18.0, 0.0, 100.0],
                    [18.0, 24.0, 0.0, 90.0],
                    [0.0, 0.0, 30.0, 0.0],
                ],
                RED,
            ),
            item(
                3,
                "ball-damaged.stl",
                [
                    [-2.0, 0.0, 0.0, 120.0],
                    [0.0, 1.5, 0.0, 135.0],
                    [0.0, 0.0, 1.0, 20.0],
                ],
                GREEN,
            ),
        ];
        let harness = Harness::builder()
            .with_size([620.0, 420.0])
            .wgpu_setup(graphics)
            .build_eframe(|context| {
                let state = context.wgpu_render_state.clone().unwrap();
                let mut view = View::new(state.clone());
                view.show_items(items, true);
                view.fit(f64::from(SIZE.x / SIZE.y));
                App {
                    view,
                    selected: Vec::new(),
                    drag: Drag::Move,
                    marks: Vec::new(),
                    pointed: Vec::new(),
                    state,
                }
            });
        Window {
            harness,
            _turn: turn,
        }
    }

    /// Reads the picture back from the graphics card.
    fn picture(app: &mut App, camera: Camera, selected: &[u32]) -> Vec<[u8; 4]> {
        let size = [SIZE.x as u32, SIZE.y as u32];
        app.view.painter.draw(camera, size, selected);
        let (device, queue) = (&app.state.device, &app.state.queue);
        let row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * size[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        let texture = app.view.painter.texture();
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            texture.size(),
        );
        queue.submit([encoder.finish()]);
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, Result::unwrap);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let bytes = buffer.slice(..).get_mapped_range().unwrap();
        let rows = bytes.chunks_exact(row as usize);
        rows.flat_map(|row| row[..size[0] as usize * 4].as_chunks().0.to_vec())
            .collect()
    }

    fn drawn_object([r, g, b, _]: [u8; 4]) -> Option<u32> {
        match (i32::from(r), i32::from(g), i32::from(b)) {
            (r, g, b) if r > g + 40 && r > b + 40 => Some(7),
            (r, g, b) if g > r + 40 && g > b + 40 => Some(3),
            _ => None,
        }
    }

    /// If these disagree, clicking would pick something other than what's shown.
    #[test]
    fn what_is_drawn_is_what_a_click_finds() {
        let mut window = window();
        let mut below = window.state().view.camera;
        below.orbit(DVec2::new(0.4, -0.5));
        let mut close = window.state().view.camera;
        close.zoom(3.0);
        close.pan(DVec2::new(0.1, 0.05));
        let usual = window.state().view.camera;
        for camera in [usual, usual.looking_down(), below, close] {
            let picture = picture(window.state_mut(), camera, &[]);
            window.state_mut().view.camera = camera;
            let (mut seen, mut differ) = ([0; 3], 0);
            for y in (2..SIZE.y as usize).step_by(9) {
                for x in (2..SIZE.x as usize).step_by(9) {
                    let at = DVec2::new(x as f64 + 0.5, y as f64 + 0.5)
                        / DVec2::new(f64::from(SIZE.x), f64::from(SIZE.y));
                    let found = window.state().view.hit(at, SIZE).map(|hit| hit.object);
                    let drawn = drawn_object(picture[y * SIZE.x as usize + x]);
                    seen[found.map_or(0, |id| if id == 7 { 1 } else { 2 })] += 1;
                    differ += usize::from(found != drawn);
                }
            }
            // Pixels on an edge are a mix of both sides.
            let all: usize = seen.iter().sum();
            assert!(differ * 50 < all, "{differ} of {all} differ, seen {seen:?}");
            assert!(seen.iter().all(|count| *count > 30), "{seen:?}");
        }
    }

    #[test]
    fn a_click_says_where_it_landed_and_which_way_the_surface_faces() {
        let mut window = window();
        let view = &mut window.state_mut().view;
        // It looks straight at one side of the cube otherwise.
        view.camera.orbit(DVec2::new(0.15, 0.0));
        let place = pick::as_matrix(&view.items[0].transform);
        let mut sides = std::collections::HashSet::new();
        for (x, y) in (0..60).flat_map(|x| (0..40).map(move |y| (x, y))) {
            let at = DVec2::new((f64::from(x) + 0.5) / 60.0, (f64::from(y) + 0.5) / 40.0);
            let Some(hit) = view.hit(at, SIZE).filter(|hit| hit.object == 7) else {
                continue;
            };
            let ray = view.camera.ray(at, f64::from(SIZE.x / SIZE.y));
            let point = DVec3::from(hit.point);
            assert!((point - ray.from).cross(ray.direction).length() < 1e-9);
            // On the cube itself, that's where one side is 0 or 1.
            let there = place.inverse().transform_point3(point);
            let out = |axis: usize| [0.0, 1.0].map(|side| (there[axis] - side).abs() < 1e-6);
            let axis = (0..3).find(|axis| out(*axis).contains(&true)).unwrap();
            let way = DVec3::AXES[axis] * if out(axis)[1] { 1.0 } else { -1.0 };
            let expected = place.transform_vector3(way).normalize();
            assert!(DVec3::from(hit.facing).distance(expected) < 1e-9, "{hit:?}");
            sides.insert((axis, out(axis)[1]));
        }
        assert_eq!(sides.len(), 3, "a cube shows three sides");

        // A tool can have clicks find something else than what's shown.
        let middle = DVec2::splat(0.5);
        let aim = view.camera.ray(middle, 1.5);
        let front = |away: f64| {
            let [x, y, z] = (aim.from + aim.direction * away).to_array();
            let rows = [
                [9.0, 0.0, 0.0, x - 4.5],
                [0.0, 9.0, 0.0, y - 4.5],
                [0.0, 0.0, 9.0, z - 4.5],
            ];
            item(5, "cube-binary.stl", rows, RED)
        };
        view.pick_from(vec![front(40.0)]);
        assert_eq!(view.hit(middle, SIZE).map(|hit| hit.object), Some(5));
        view.show_items(Vec::new(), false);
        assert_eq!(view.hit(middle, SIZE), None);
    }

    /// Parts right in front of the eye aren't drawn, so a click must go through them.
    #[test]
    fn a_stroke_finds_the_same_as_a_click_at_each_place() {
        let mut window = window();
        let view = &mut window.state_mut().view;
        let (mut jumps, mut hits, mut nothing) = (0, 0, 0);
        for tilt in [0.0, 0.3, -0.5] {
            view.camera.orbit(DVec2::new(0.3, tilt));
            for (from, to) in [
                ([0.0, 0.5], [1.0, 0.5]),
                ([0.3, 0.1], [0.7, 0.9]),
                ([0.6, 1.0], [0.6, 0.0]),
                ([0.5, 0.5], [0.5, 0.5]),
            ] {
                let places: Vec<DVec2> = (0..=300)
                    .map(|step| DVec2::from(from).lerp(to.into(), f64::from(step) / 300.0))
                    .collect();
                let clicks: Vec<_> = places.iter().map(|at| view.hit(*at, SIZE)).collect();
                let (dabs, end) = view.stroke(&places, SIZE, None);
                assert_eq!(end, clicks[300]);
                let found: Vec<Hit> = dabs.iter().map(|dab| dab.hit).collect();
                let expected: Vec<Hit> = clicks.iter().copied().flatten().collect();
                assert_eq!(found, expected);
                // Each knows what came before, unless that was another object or nothing.
                for pair in dabs.windows(2) {
                    let Some((before, wide)) = pair[1].before else {
                        jumps += 1;
                        continue;
                    };
                    assert_eq!(before, pair[0].hit);
                    assert_eq!(before.object, pair[1].hit.object);
                    assert!((0.0..1.0).contains(&wide), "{wide}");
                }
                hits += found.len();
                nothing += clicks.len() - found.len();
            }
        }
        assert!(hits > 500 && nothing > 100, "{hits} {nothing}");
        // Onto the other object, or back after a gap.
        assert!((1..40).contains(&jumps), "{jumps}");

        // Close up, the cube goes on beside the view. A stroke doesn't.
        view.camera = Camera::around(&view.items[0].bounds, 1.5);
        view.camera.zoom(5.0);
        let across = |from: f64, to: f64| -> Vec<DVec2> {
            let step = |step: i32| from + (to - from) * f64::from(step) / 100.0;
            (0..=100).map(|n| DVec2::new(step(n), 0.5)).collect()
        };
        let (inside, _) = view.stroke(&across(0.5, 1.0), SIZE, None);
        assert_eq!(inside.len(), 101);
        let (outside, end) = view.stroke(&across(1.01, 1.2), SIZE, None);
        assert!(outside.is_empty() && end.is_none());
        assert!(view.hit(DVec2::new(1.1, 0.5), SIZE).is_some());
    }

    #[test]
    fn a_click_finds_nothing_that_is_too_close_to_be_drawn() {
        let window = window();
        let view = &window.state().view;
        let aspect = f64::from(SIZE.x / SIZE.y);
        let ray = view.camera.ray(DVec2::splat(0.5), aspect);
        let wall = |id: u32, away: f64| {
            let [x, y, z] = (view.camera.eye() + ray.direction * away).to_array();
            let size = 0.2 * away;
            let rows = [
                [size, 0.0, 0.0, x - size / 2.0],
                [0.0, size, 0.0, y - size / 2.0],
                [0.0, 0.0, size, z - size / 2.0],
            ];
            item(id, "cube-binary.stl", rows, RED)
        };
        let front = (ray.from - view.camera.eye()).length();
        let items = [wall(1, front * 0.4), wall(2, front * 5.0)];
        assert_eq!(pick::pick(&items, ray).unwrap().object, 2);
    }

    /// A sheet with a picture of four colours on it. One of its two triangles gets painted.
    #[test]
    fn a_picture_shows_where_it_belongs_and_paint_covers_it() {
        let mut window = window();
        let corners = [
            [0.0, 0.0, 0.0],
            [80.0, 0.0, 0.0],
            [80.0, 80.0, 0.0],
            [0.0, 80.0, 0.0],
        ];
        let mesh = Arc::new(Mesh::new(&corners, &[[0, 1, 2], [0, 2, 3]]).unwrap());
        // Pictures start at the top left. Red and green on top, blue and white below.
        let image = Image {
            width: 2,
            height: 2,
            rgb: vec![220, 0, 0, 0, 200, 0, 0, 0, 230, 240, 240, 240],
        };
        let places = [0, 1, 2, 0, 2, 3].map(|n: usize| {
            let [x, y, _] = corners[n].map(|part| part as f32 / 80.0);
            [x, 1.0 - y]
        });
        let bytes = places.iter().flatten().flat_map(|part| part.to_le_bytes());
        let skin = Skin {
            image: Arc::new(image),
            places: Arc::new(bytes.collect()),
            sampler: Sampler {
                magnify: Some(9728),
                ..Sampler::default()
            },
        };
        let sheet = |painted: &[(u32, [u8; 3])]| Item {
            id: 1,
            bounds: mesh.bounds(),
            mesh: mesh.clone(),
            transform: Transform::IDENTITY,
            colours: Colours {
                base: PLAIN,
                pictured: true,
                corners: painted.iter().map(|(n, c)| (*n, [*c; 3])).collect(),
            },
            skin: Some(skin.clone()),
        };
        let bounds = mesh.bounds();
        let camera = Camera::around(&bounds, f64::from(SIZE.x / SIZE.y)).looking_down();
        let screen = camera.matrix(f64::from(SIZE.x / SIZE.y));
        let mut look = |items: Vec<Item>| {
            window.state_mut().view.show_items(items, false);
            let picture = picture(window.state_mut(), camera, &[]);
            [(20.0, 60.0), (60.0, 60.0), (20.0, 20.0), (60.0, 20.0)].map(|(x, y)| {
                let at = screen.project_point3(DVec3::new(x, y, 0.0));
                let across = ((at.x + 1.0) / 2.0 * f64::from(SIZE.x)) as usize;
                let down = ((1.0 - at.y) / 2.0 * f64::from(SIZE.y)) as usize;
                let [red, green, blue, _] = picture[down * SIZE.x as usize + across];
                let top = red.max(green).max(blue);
                [red, green, blue].map(|part| part > top / 2)
            })
        };
        let (red, green, blue) = (
            [true, false, false],
            [false, true, false],
            [false, false, true],
        );
        let white = [true; 3];
        assert_eq!(look(vec![sheet(&[])]), [red, green, blue, white]);
        // The lower right triangle is painted green now, the picture stays on the other.
        let painted = look(vec![sheet(&[(0, [0, 200, 0])])]);
        assert_eq!((painted[0], painted[3]), (red, green));
        // Without its picture it's plain.
        let mut plain = sheet(&[]);
        plain.skin = None;
        assert_eq!(look(vec![plain]), [white; 4]);
    }

    #[test]
    fn a_selected_object_stands_out_and_nothing_else_changes() {
        let mut window = window();
        let camera = window.state().view.camera;
        let plain = picture(window.state_mut(), camera, &[]);
        let chosen = picture(window.state_mut(), camera, &[3]);
        let mut changed = [0; 3];
        for (before, after) in plain.iter().zip(&chosen) {
            if before != after {
                changed[drawn_object(*before).map_or(0, |id| if id == 7 { 1 } else { 2 })] += 1;
            }
        }
        // The outline crosses the background, and maybe the cube.
        assert!(
            changed[2] > 1000 && changed[0] > 50 && changed[1] < 400,
            "{changed:?}"
        );
        assert_eq!(picture(window.state_mut(), camera, &[]), plain);
    }

    /// Somewhere the pointer finds this object, or nothing.
    fn spot(window: &Window, object: Option<u32>) -> Pos2 {
        use egui_kittest::kittest::Queryable as _;
        let corner = window.get_by_label("3D view").rect().min;
        let mut spots =
            (4..58).flat_map(|x| (4..38).map(move |y| Vec2::new(x as f32, y as f32) * 10.0));
        let found = spots.find(|spot| {
            // Away from edges, so rounding doesn't matter.
            [(-6.0, -6.0), (6.0, 6.0), (0.0, 0.0)].iter().all(|(x, y)| {
                let at = (*spot + Vec2::new(*x, *y)) / SIZE;
                let at = DVec2::new(f64::from(at.x), f64::from(at.y));
                window.state().view.hit(at, SIZE).map(|hit| hit.object) == object
            })
        });
        corner + found.unwrap()
    }

    fn button(window: &mut Window, pos: Pos2, pressed: bool, modifiers: Modifiers) {
        let event = Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        window.event_modifiers(event, modifiers);
        window.run_steps(1);
    }

    fn drag(window: &mut Window, from: Pos2, by: Vec2, modifiers: Modifiers) {
        window.event(Event::PointerMoved(from));
        window.run_steps(1);
        button(window, from, true, modifiers);
        for part in 1..=4 {
            let at = from + by * part as f32 / 4.0;
            window.event_modifiers(Event::PointerMoved(at), modifiers);
            window.run_steps(1);
        }
        button(window, from + by, false, modifiers);
    }

    #[test]
    fn the_pointer_selects_turns_slides_and_zooms() {
        let mut window = window();
        window.run_steps(2);
        for (object, modifiers, more) in [
            (Some(7), Modifiers::NONE, false),
            (Some(3), Modifiers::COMMAND, true),
            (None, Modifiers::NONE, false),
        ] {
            let spot = spot(&window, object);
            // A click has to be quick, so nothing happens in between.
            window.event(Event::PointerMoved(spot));
            button(&mut window, spot, true, modifiers);
            button(&mut window, spot, false, modifiers);
            let pointed = std::mem::take(&mut window.state_mut().pointed);
            let [Pointed::Clicked { hit, add }] = pointed[..] else {
                panic!("{pointed:?}");
            };
            assert_eq!((hit.map(|hit| hit.object), add), (object, more));
        }

        let start = window.state().view.camera;
        // Dragging an object that isn't selected turns the view too.
        let from = spot(&window, Some(7));
        drag(&mut window, from, Vec2::new(80.0, 40.0), Modifiers::NONE);
        let turned = window.state().view.camera;
        let mut expected = start;
        expected.orbit(DVec2::new(0.2, 0.1));
        assert!((turned.eye() - expected.eye()).length() < 1e-3);
        drag(&mut window, from, Vec2::new(80.0, 40.0), Modifiers::SHIFT);
        let mut expected = turned;
        expected.pan(DVec2::new(0.2, 0.1));
        let slid = window.state().view.camera;
        assert!((slid.eye() - expected.eye()).length() < 1e-3);
        assert_eq!(window.state().pointed, []);
        window.event(Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 100.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        window.run_steps(30);
        assert_ne!(window.state().view.camera, slid);
    }

    #[test]
    fn a_selected_object_follows_the_pointer_across_the_bed() {
        let mut window = window();
        window.run_steps(2);
        window.state_mut().selected = vec![7];
        let from = spot(&window, Some(7));
        let camera = window.state().view.camera;
        drag(&mut window, from, Vec2::new(60.0, -20.0), Modifiers::NONE);
        assert_eq!(window.state().view.camera, camera);
        let pointed = std::mem::take(&mut window.state_mut().pointed);
        let Some(Pointed::Dropped(by)) = pointed.last() else {
            panic!("{pointed:?}");
        };
        assert!(matches!(pointed[0], Pointed::Dragging(_)));

        // Put where it was dropped, the same point of the object is under the pointer again.
        let view = &window.state().view;
        let corner = {
            use egui_kittest::kittest::Queryable as _;
            window.get_by_label("3D view").rect().min
        };
        let at = |pos: Pos2| {
            let at = (pos - corner) / SIZE;
            DVec2::new(f64::from(at.x), f64::from(at.y))
        };
        let picked_up = view.pick_up(at(from), SIZE, &[7]).unwrap().from;
        let now = view.on_level(at(from + Vec2::new(60.0, -20.0)), SIZE, picked_up.z);
        let moved = now.unwrap() - picked_up;
        assert!((moved.x - by[0]).abs() < 0.006 && (moved.y - by[1]).abs() < 0.006);

        // Escape lets go without moving anything.
        window.event(Event::PointerMoved(from));
        window.run_steps(1);
        button(&mut window, from, true, Modifiers::NONE);
        window.event(Event::PointerMoved(from + Vec2::new(50.0, 0.0)));
        window.run_steps(1);
        window.key_press(Key::Escape);
        window.run_steps(1);
        button(
            &mut window,
            from + Vec2::new(50.0, 0.0),
            false,
            Modifiers::NONE,
        );
        window.run_steps(1);
        let pointed = &window.state().pointed;
        assert!(pointed.contains(&Pointed::LetGo), "{pointed:?}");
        assert!(!pointed.iter().any(|p| matches!(p, Pointed::Dropped(_))));
    }

    /// How many sides the ring has around and across, for as many triangles as the spec's test model.
    const USUAL: [usize; 2] = [402, 201];
    /// The same for nearly as many as there can be.
    const LARGEST: [usize; 2] = [1396, 710];

    fn ring([around, across]: [usize; 2]) -> Item {
        let place = |i: usize, j: usize| {
            let turn =
                |step: usize, steps: usize| std::f64::consts::TAU * step as f64 / steps as f64;
            let (a, b) = (turn(i, around), turn(j, across));
            let out = 60.0 + 20.0 * b.cos();
            [
                128.0 + out * a.cos(),
                128.0 + out * a.sin(),
                20.0 + 20.0 * b.sin(),
            ]
        };
        let corners = (0..around * across).map(|n| place(n / across, n % across));
        let at = |i: usize, j: usize| (i % around * across + j % across) as u32;
        let triangles = (0..around * across).flat_map(|n| {
            let (i, j) = (n / across, n % across);
            let [a, b, c, d] = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
            [[a, b, c], [a, c, d]]
        });
        let mesh = Mesh::new(&corners.collect::<Vec<_>>(), &triangles.collect::<Vec<_>>());
        let mesh = mesh.unwrap();
        println!("{} triangles", mesh.triangles().len());
        Item {
            id: 1,
            bounds: mesh.bounds(),
            mesh: Arc::new(mesh),
            transform: Transform::IDENTITY,
            colours: Colours {
                base: PLAIN,
                pictured: false,
                corners: BTreeMap::new(),
            },
            skin: None,
        }
    }

    const TRAVEL: [u8; 3] = [40, 60, 230];

    fn kind(feature: u8, object: u32, [width, height]: [f32; 2]) -> Kind {
        Kind {
            feature,
            filament: (feature > 0).then_some(1),
            object: Some(object),
            width,
            height,
        }
    }

    fn colours(count: usize) -> Vec<Option<[u8; 3]>> {
        let all = [Some(TRAVEL), Some(RED), Some(GREEN)];
        all.into_iter().cycle().take(count).collect()
    }

    /// Two layers, each with a red line, and a green one 20 mm behind it. They're far wider than any
    /// printer's, to see them well. In between the nozzle travels, and once it's just somewhere else.
    fn wide_lines() -> Toolpath {
        let line = |from: [f32; 2], to: [f32; 2], z: f32, kind: u32| Segment {
            from: [from[0], from[1], z],
            to: [to[0], to[1], z],
            kind,
        };
        let layer = |x: f32, z: f32| studio_slicer::toolpath::Layer {
            z: f64::from(z),
            height: 2.0,
            segments: vec![
                line([x, 100.0], [x + 30.0, 100.0], z, 1),
                line([x + 30.0, 100.0], [x + 30.0, 120.0], z, 0),
                line([x + 30.0, 120.0], [x, 120.0], z, 2),
            ],
        };
        Toolpath {
            features: ["Travel", "Outer wall", "Infill"].map(str::to_owned).into(),
            kinds: vec![
                kind(0, 8, [0.0; 2]),
                kind(1, 8, [2.5, 1.2]),
                kind(2, 9, [2.5, 1.2]),
            ],
            layers: vec![layer(80.0, 2.0), layer(130.0, 4.0)],
            objects: [8, 9].into(),
            segments: 6,
            deposits: 4,
        }
    }

    /// The colours at the middle of the red and the green line of the first layer, then of the second,
    /// then where it travels on the second.
    fn seen(window: &mut Window, look: Look, piece: usize) -> [&'static str; 5] {
        let moves = Moves::new(&wide_lines());
        let app = window.state_mut();
        app.view.show_items(Vec::new(), false);
        app.view.painter.show_moves_in_pieces(&moves, look, piece);
        let camera = Camera::around(&moves.bounds, 1.5).looking_down();
        let picture = picture(app, camera, &[]);
        let at = |x: f64, y: f64, z: f64| {
            let place = camera.matrix(1.5).project_point3(DVec3::new(x, y, z));
            let [x, y] = [(place.x + 1.0) / 2.0 * 600.0, (1.0 - place.y) / 2.0 * 400.0];
            match picture[y as usize * 600 + x as usize].map(i32::from) {
                [r, g, b, _] if r > g + 40 && r > b + 40 => "red",
                [r, g, b, _] if g > r + 40 && g > b + 40 => "green",
                [r, g, b, _] if b > r + 40 && b > g + 25 => "travel",
                _ => "nothing",
            }
        };
        [
            at(95.0, 100.0, 1.0),
            at(95.0, 120.0, 1.0),
            at(145.0, 100.0, 3.0),
            at(145.0, 120.0, 3.0),
            at(160.0, 110.0, 4.0),
        ]
    }

    #[test]
    fn lines_show_where_they_are_and_only_the_ones_that_were_asked_for() {
        let mut window = window();
        let all = Look {
            layer: 1,
            alone: false,
            part: None,
            colours: colours(3),
        };
        let nothing = "nothing";
        // However few of them fit in one piece.
        for piece in [1, 2, 3, 1000] {
            let seen = seen(&mut window, all.clone(), piece);
            assert_eq!(seen, ["red", "green", "red", "green", "travel"], "{piece}");
        }
        let first = Look {
            layer: 0,
            ..all.clone()
        };
        let one = seen(&mut window, first, 2);
        assert_eq!(one, ["red", "green", nothing, nothing, nothing]);
        let alone = Look {
            alone: true,
            ..all.clone()
        };
        // Everything comes with the layer, the way there too.
        let one = seen(&mut window, alone, 2);
        assert_eq!(one, [nothing, nothing, "red", "green", "travel"]);
        let part = Look {
            part: Some(1),
            ..all.clone()
        };
        // Travelling belongs to no part.
        let one = seen(&mut window, part, 1000);
        assert_eq!(one, [nothing, "green", nothing, "green", nothing]);
        let mut hidden = all.clone();
        (hidden.colours[0], hidden.colours[1]) = (None, None);
        let one = seen(&mut window, hidden, 1000);
        assert_eq!(one, [nothing, "green", nothing, "green", nothing]);
        let far = Look { layer: 9, ..all };
        assert_eq!(seen(&mut window, far, 1000)[2..4], ["red", "green"]);
    }

    #[test]
    fn a_line_covers_its_width_and_its_height() {
        let mut window = window();
        let moves = Moves::new(&wide_lines());
        assert_eq!(moves.bounds.min, [80.0, 100.0, 0.0]);
        assert_eq!(moves.bounds.max, [160.0, 120.0, 4.0]);
        let look = Look {
            layer: 1,
            alone: true,
            part: Some(0),
            colours: colours(3),
        };
        let app = window.state_mut();
        app.view.show_items(Vec::new(), false);
        app.view.painter.show_moves(&moves, look);
        let place = Bounds {
            min: [142.0, 98.0, 2.0],
            max: [148.0, 102.0, 4.0],
        };
        let above = Camera::around(&place, 1.5).looking_down();
        let mut level = Camera::around(&place, 1.5);
        level.orbit(DVec2::new(-0.21, -0.19));
        // As wide as it is from above, and as thick as it is from the side.
        for (camera, size) in [(above, 2.5), (level, 1.2)] {
            let picture = picture(app, camera, &[]);
            let column = (0..400).filter(|y| {
                let [r, g, ..] = picture[y * 600 + 300].map(i32::from);
                r > g + 40
            });
            let pixels = column.count() as f64;
            let away = (camera.eye() - DVec3::new(145.0, 100.0, 3.4)).length();
            let seen = pixels * camera.pixel(away, 400.0);
            assert!((seen - size).abs() < 0.12, "{seen} instead of {size}");
        }
    }

    #[test]
    #[ignore = "measures speed, so run it on its own, with --release"]
    fn turning_a_large_slice_is_smooth() {
        let mut window = window_with(WgpuSetupCreateNew::without_display_handle().into());
        let app = window.state_mut();
        println!("graphics: {}", app.state.adapter.get_info().name);
        // A tower of 3,000,000 short lines. A full plate of small parts has about as many.
        let layers = (1..=1000).map(|layer| {
            let z = layer as f32 * 0.2;
            let place = |step: usize| {
                let (turn, out) = (step as f32 * 0.021, 4.0 + (step / 300) as f32 * 9.0);
                [128.0 + out * turn.cos(), 128.0 + out * turn.sin(), z]
            };
            studio_slicer::toolpath::Layer {
                z: f64::from(z),
                height: 0.2,
                segments: (0..3000)
                    .map(|step| Segment {
                        from: place(step),
                        to: place(step + 1),
                        kind: if step % 300 == 299 {
                            0
                        } else {
                            1 + (step / 300 % 2) as u32
                        },
                    })
                    .collect(),
            }
        });
        let path = Toolpath {
            features: ["Travel", "Outer wall", "Infill"].map(str::to_owned).into(),
            kinds: vec![
                kind(0, 8, [0.0; 2]),
                kind(1, 8, [0.42, 0.2]),
                kind(2, 8, [0.45, 0.2]),
            ],
            layers: layers.collect(),
            objects: [8].into(),
            segments: 3_000_000,
            deposits: 3_000_000,
        };
        let started = std::time::Instant::now();
        let moves = Moves::new(&path);
        println!("moves are ready after {:.0?}", started.elapsed());
        let look = |layer: usize| Look {
            layer,
            alone: false,
            part: None,
            colours: colours(3),
        };
        app.view.show_items(Vec::new(), false);
        let started = std::time::Instant::now();
        app.view.show_moves(&moves, look(999));
        println!("on the card after {:.0?}", started.elapsed());
        app.view.fit(4.0 / 3.0);
        let mut camera = app.view.camera;
        for sliding in [false, true] {
            let mut times: Vec<f64> = (0..240)
                .map(|step| {
                    let started = std::time::Instant::now();
                    if sliding {
                        app.view.show_moves(&moves, look(999 - step));
                    } else {
                        camera.orbit(DVec2::new(0.01, 0.001));
                    }
                    app.view.painter.draw(camera, [1600, 1200], &[]);
                    let wait = wgpu::PollType::wait_indefinitely();
                    app.state.device.poll(wait).unwrap();
                    started.elapsed().as_secs_f64() * 1000.0
                })
                .skip(40)
                .collect();
            times.sort_by(f64::total_cmp);
            let (middle, slow) = (times[times.len() / 2], times[times.len() * 95 / 100]);
            let what = if sliding { "going down" } else { "turning" };
            println!("{what}: {middle:.1} ms, or {slow:.1} ms at the 95th percentile");
            assert!(slow <= 33.0);
        }
    }

    #[test]
    #[ignore = "measures speed, so run it on its own, with --release"]
    fn painting_a_large_model_keeps_up() {
        let mut window = window_with(WgpuSetupCreateNew::without_display_handle().into());
        let app = window.state_mut();
        println!("graphics: {}", app.state.adapter.get_info().name);
        let item = ring(USUAL);
        let started = std::time::Instant::now();
        let surface = studio_mesh::Surface::new(item.mesh.clone());
        println!("which triangles touch: {:.0?}", started.elapsed());
        let (mesh, bounds) = (item.mesh.clone(), item.bounds);
        app.view.show_items(vec![item], true);
        app.view.fit(4.0 / 3.0);
        let mut corners = BTreeMap::new();
        let mut times: Vec<f64> = (0..120)
            .map(|step| {
                let started = std::time::Instant::now();
                // What one frame of a quick stroke does: 25 pixels, new colours, and a picture.
                let places: Vec<DVec2> = (0..=25)
                    .map(|pixel| DVec2::new(0.2 + f64::from(step * 8 + pixel) / 1600.0, 0.42))
                    .collect();
                let (dabs, _) = app.view.stroke(&places, Vec2::new(1600.0, 1200.0), None);
                for dab in dabs.iter().step_by(6) {
                    let from = dab.before.map_or(dab.hit.point, |(before, _)| before.point);
                    let line = [from, dab.hit.point];
                    let covered = surface.swept(dab.hit.triangle, line, 3.0, &Transform::IDENTITY);
                    corners.extend(covered.into_iter().map(|triangle| (triangle, [RED; 3])));
                }
                let painted = Item {
                    id: 1,
                    bounds,
                    mesh: mesh.clone(),
                    transform: Transform::IDENTITY,
                    colours: Colours {
                        base: PLAIN,
                        pictured: false,
                        corners: corners.clone(),
                    },
                    skin: None,
                };
                app.view.show_items(vec![painted], false);
                app.view.painter.draw(app.view.camera, [1600, 1200], &[]);
                let wait = wgpu::PollType::wait_indefinitely();
                app.state.device.poll(wait).unwrap();
                started.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let (middle, slow) = (times[times.len() / 2], times[times.len() * 95 / 100]);
        println!("{} triangles painted", corners.len());
        println!(
            "a frame while painting takes {middle:.1} ms, or {slow:.1} ms at the 95th percentile"
        );
        assert!(corners.len() > 1000 && slow <= 33.0);
    }

    #[test]
    #[ignore = "measures speed, so run it on its own"]
    fn turning_a_large_model_is_smooth() {
        turn_around(USUAL);
        turn_around(LARGEST);
    }

    fn turn_around(size: [usize; 2]) {
        // The graphics card the app itself would pick. Other tests draw without one.
        let mut window = window_with(WgpuSetupCreateNew::without_display_handle().into());
        let app = window.state_mut();
        println!("graphics: {}", app.state.adapter.get_info().name);
        let started = std::time::Instant::now();
        app.view.show_items(vec![ring(size)], true);
        app.view.fit(4.0 / 3.0);
        println!("prepared in {:.0?}", started.elapsed());
        let mut camera = app.view.camera;
        let mut times: Vec<f64> = (0..240)
            .map(|_| {
                camera.orbit(DVec2::new(0.01, 0.001));
                let started = std::time::Instant::now();
                app.view.painter.draw(camera, [1600, 1200], &[1]);
                let wait = wgpu::PollType::wait_indefinitely();
                app.state.device.poll(wait).unwrap();
                started.elapsed().as_secs_f64() * 1000.0
            })
            .skip(40)
            .collect();
        times.sort_by(f64::total_cmp);
        let (middle, slow) = (times[times.len() / 2], times[times.len() * 95 / 100]);
        println!(
            "a frame at 1600 × 1200 takes {middle:.1} ms, or {slow:.1} ms at the 95th percentile"
        );
        let centre = DVec2::new(0.5, 0.35);
        let started = std::time::Instant::now();
        app.view.hit(centre, Vec2::new(1600.0, 1200.0));
        println!("a click takes {:.1?}", started.elapsed());
        assert!(slow <= 16.7);
    }
}
