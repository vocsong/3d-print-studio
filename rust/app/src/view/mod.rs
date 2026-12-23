//! The 3D view of one plate.

mod camera;
mod draw;
mod pick;

use camera::Camera;
use draw::{Painter, pixels};
use eframe::{
    egui::{Color32, CursorIcon, Image, PointerButton, Sense, Ui, Vec2},
    egui_wgpu::RenderState,
};
use glam::DVec2;
pub use pick::Hit;
use std::{collections::BTreeMap, sync::Arc};
use studio_mesh::{Bounds, Colour, Mesh, Transform};
use studio_scene::{Object, Scene};

/// An object with its mesh, ready to draw.
pub struct Item {
    pub id: u32,
    pub mesh: Arc<Mesh>,
    pub transform: Transform,
    /// After the transform.
    pub bounds: Bounds,
    pub colours: Colours,
}

/// What colour each triangle is. Filaments win over colours that are only for show.
pub struct Colours {
    base: [u8; 3],
    corners: BTreeMap<u32, [[u8; 3]; 3]>,
}

const PLAIN: [u8; 3] = [0xC9, 0xCD, 0xD6];
/// Parts that don't print, such as another slicer's cut-outs.
const NOT_PRINTED: [u8; 3] = [0x7A, 0x6E, 0x58];

fn opaque([r, g, b, _]: Colour) -> [u8; 3] {
    [r, g, b]
}

impl Colours {
    pub fn new<F>(object: &Object<F>, scene: &Scene<F>) -> Self {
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
        Self { base, corners }
    }

    fn of(&self, triangle: u32) -> [[u8; 3]; 3] {
        *self.corners.get(&triangle).unwrap_or(&[self.base; 3])
    }
}

pub struct View {
    painter: Painter,
    items: Vec<Item>,
    camera: Camera,
    /// Look at everything the next time it's drawn, when the size is known.
    fitting: bool,
}

impl View {
    pub fn new(state: RenderState) -> Self {
        Self {
            painter: Painter::new(state),
            items: Vec::new(),
            camera: Camera::bed(),
            fitting: true,
        }
    }

    /// Replaces what's on the bed and looks at all of it.
    pub fn show_items(&mut self, items: Vec<Item>) {
        self.painter.show(&items);
        self.items = items;
        self.fitting = true;
    }

    fn fit(&mut self, aspect: f64) {
        self.fitting = false;
        let boxes = self.items.iter().map(|item| item.bounds);
        let all = boxes.reduce(|a, b| Bounds {
            min: std::array::from_fn(|axis| a.min[axis].min(b.min[axis])),
            max: std::array::from_fn(|axis| a.max[axis].max(b.max[axis])),
        });
        self.camera = all.map_or_else(Camera::bed, |bounds| Camera::around(&bounds, aspect));
    }

    /// The buttons that go above the view.
    pub fn show_tools(&mut self, ui: &mut Ui) {
        if ui
            .button("Fit")
            .on_hover_text("Show everything on this plate")
            .clicked()
        {
            self.fitting = true;
        }
        if ui.button("From above").clicked() {
            self.camera = self.camera.looking_down();
        }
        if ui.button("Whole bed").clicked() {
            self.camera = Camera::bed();
        }
    }

    /// Draws the view and handles the pointer. Returns what was clicked: a surface, or nothing.
    pub fn show(&mut self, ui: &mut Ui, size: Vec2, selected: Option<u32>) -> Option<Option<Hit>> {
        let size = size.max(Vec2::splat(40.0)).round();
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
        let response = ui.add(image).on_hover_cursor(CursorIcon::Grab);
        let height = f64::from(size.y);
        let part = |moved: Vec2| DVec2::new(f64::from(moved.x), f64::from(moved.y)) / height;

        let before = self.camera;
        let slide = ui.input(|input| input.modifiers.shift);
        let moved = part(response.drag_delta());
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
        if !response.clicked() {
            return None;
        }
        let at = response.interact_pointer_pos()? - response.rect.min;
        Some(self.hit(
            DVec2::new(f64::from(at.x / size.x), f64::from(at.y / size.y)),
            size,
        ))
    }

    fn hit(&self, at: DVec2, size: Vec2) -> Option<Hit> {
        let ray = self.camera.ray(at, f64::from(size.x / size.y));
        pick::pick(&self.items, ray)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew, wgpu};
    use egui_kittest::Harness;
    use std::{
        ops::{Deref, DerefMut},
        sync::{Mutex, MutexGuard, PoisonError},
    };
    use studio_mesh::Unit;
    use studio_reference::repository;

    const RED: [u8; 3] = [230, 30, 30];
    const GREEN: [u8; 3] = [30, 200, 30];
    const SIZE: Vec2 = Vec2::new(600.0, 400.0);

    struct App {
        view: View,
        selected: Option<u32>,
        clicked: Option<Option<Hit>>,
        state: RenderState,
    }

    impl eframe::App for App {
        fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
            let clicked = self.view.show(ui, SIZE, self.selected);
            self.clicked = clicked.or(self.clicked);
        }
    }

    fn item(id: u32, file: &str, rows: [[f64; 4]; 3], base: [u8; 3]) -> Item {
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
                corners: BTreeMap::new(),
            },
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
                view.show_items(items);
                view.fit(f64::from(SIZE.x / SIZE.y));
                App {
                    view,
                    selected: None,
                    clicked: None,
                    state,
                }
            });
        Window {
            harness,
            _turn: turn,
        }
    }

    /// Reads the picture back from the graphics card.
    fn picture(app: &mut App, camera: Camera, selected: Option<u32>) -> Vec<[u8; 4]> {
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
            let picture = picture(window.state_mut(), camera, None);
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

    /// Parts right in front of the eye aren't drawn, so a click must go through them.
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

    #[test]
    fn a_selected_object_stands_out_and_nothing_else_changes() {
        let mut window = window();
        let camera = window.state().view.camera;
        let plain = picture(window.state_mut(), camera, None);
        let chosen = picture(window.state_mut(), camera, Some(3));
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
        assert_eq!(picture(window.state_mut(), camera, None), plain);
    }

    #[test]
    fn the_pointer_selects_turns_slides_and_zooms() {
        let mut window = window();
        window.run_steps(2);
        let find = |window: &Window, object: Option<u32>| {
            let mut spots =
                (10..60).flat_map(|x| (4..40).map(move |y| Vec2::new(x as f32, y as f32) * 10.0));
            let hit = |spot: &Vec2| {
                let at = DVec2::new(f64::from(spot.x / SIZE.x), f64::from(spot.y / SIZE.y));
                window.state().view.hit(at, SIZE).map(|hit| hit.object) == object
            };
            spots.find(hit).unwrap()
        };
        let corner = {
            use egui_kittest::kittest::Queryable as _;
            window.get_by_label("3D view").rect().min
        };
        for object in [Some(7), Some(3), None] {
            let spot = corner + find(&window, object);
            window.drag_at(spot);
            window.run_steps(1);
            window.drop_at(spot);
            window.run_steps(2);
            let clicked = window.state_mut().clicked.take().expect("a click");
            assert_eq!(clicked.map(|hit| hit.object), object);
        }

        let start = window.state().view.camera;
        let drag = |window: &mut Window, modifiers| {
            let from = corner + Vec2::new(300.0, 200.0);
            window.event(eframe::egui::Event::PointerMoved(from));
            window.run_steps(1);
            window.event_modifiers(
                eframe::egui::Event::PointerButton {
                    pos: from,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers,
                },
                modifiers,
            );
            window.run_steps(1);
            window.event_modifiers(
                eframe::egui::Event::PointerMoved(from + Vec2::new(80.0, 40.0)),
                modifiers,
            );
            window.run_steps(1);
            window.event_modifiers(
                eframe::egui::Event::PointerButton {
                    pos: from + Vec2::new(80.0, 40.0),
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                },
                modifiers,
            );
            window.run_steps(1);
        };
        drag(&mut window, eframe::egui::Modifiers::NONE);
        let turned = window.state().view.camera;
        let mut expected = start;
        expected.orbit(DVec2::new(0.2, 0.1));
        assert!((turned.eye() - expected.eye()).length() < 1e-3);
        assert_eq!(window.state().clicked, None);
        drag(&mut window, eframe::egui::Modifiers::SHIFT);
        let mut expected = turned;
        expected.pan(DVec2::new(0.2, 0.1));
        let slid = window.state().view.camera;
        assert!((slid.eye() - expected.eye()).length() < 1e-3);
        window.event(eframe::egui::Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, 100.0),
            phase: eframe::egui::TouchPhase::Move,
            source: eframe::egui::MouseWheelSource::Wheel,
            modifiers: eframe::egui::Modifiers::NONE,
        });
        window.run_steps(30);
        assert_ne!(window.state().view.camera, slid);
    }

    /// A ring with as many triangles as the spec's test model.
    fn ring() -> Item {
        const AROUND: usize = 402;
        const ACROSS: usize = 201;
        let place = |i: usize, j: usize| {
            let turn =
                |step: usize, steps: usize| std::f64::consts::TAU * step as f64 / steps as f64;
            let (a, b) = (turn(i, AROUND), turn(j, ACROSS));
            let out = 60.0 + 20.0 * b.cos();
            [
                128.0 + out * a.cos(),
                128.0 + out * a.sin(),
                20.0 + 20.0 * b.sin(),
            ]
        };
        let corners = (0..AROUND * ACROSS).map(|n| place(n / ACROSS, n % ACROSS));
        let at = |i: usize, j: usize| (i % AROUND * ACROSS + j % ACROSS) as u32;
        let triangles = (0..AROUND * ACROSS).flat_map(|n| {
            let (i, j) = (n / ACROSS, n % ACROSS);
            let [a, b, c, d] = [at(i, j), at(i + 1, j), at(i + 1, j + 1), at(i, j + 1)];
            [[a, b, c], [a, c, d]]
        });
        let mesh = Mesh::new(&corners.collect::<Vec<_>>(), &triangles.collect::<Vec<_>>());
        let mesh = mesh.unwrap();
        assert_eq!(mesh.triangles().len(), 161_604);
        Item {
            id: 1,
            bounds: mesh.bounds(),
            mesh: Arc::new(mesh),
            transform: Transform::IDENTITY,
            colours: Colours {
                base: PLAIN,
                corners: BTreeMap::new(),
            },
        }
    }

    #[test]
    #[ignore = "measures speed, so run it on its own"]
    fn turning_a_large_model_is_smooth() {
        // The graphics card the app itself would pick. Other tests draw without one.
        let mut window = window_with(WgpuSetupCreateNew::without_display_handle().into());
        let app = window.state_mut();
        println!("graphics: {}", app.state.adapter.get_info().name);
        let started = std::time::Instant::now();
        app.view.show_items(vec![ring()]);
        app.view.fit(4.0 / 3.0);
        println!("prepared in {:.0?}", started.elapsed());
        let mut camera = app.view.camera;
        let mut times: Vec<f64> = (0..240)
            .map(|_| {
                camera.orbit(DVec2::new(0.01, 0.001));
                let started = std::time::Instant::now();
                app.view.painter.draw(camera, [1600, 1200], Some(1));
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
