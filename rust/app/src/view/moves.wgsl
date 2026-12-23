struct Look {
    screen: mat4x4<f32>,
    eye: vec4<f32>,
    // Only this part. 0 means all of them.
    part: u32,
    bright: f32,
    // For each kind of move. The last number is 0 if it's hidden.
    colours: array<vec4<f32>, 128>,
};
@group(0) @binding(0) var<uniform> look: Look;

struct Corner {
    @builtin(position) screen: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) side: vec3<f32>,
    @location(2) front: vec3<f32>,
    // From -1 to 1, across the line.
    @location(3) across: f32,
    @location(4) @interpolate(flat) colour: vec3<f32>,
};

// A line is drawn as two flat strips, like a roof. Its ridge turns towards the eye, and shading makes
// it look round. That takes far fewer triangles than a real tube.
@vertex
fn move_corner(@builtin(vertex_index) number: u32, @location(0) start: vec3<f32>, @location(1) end: vec3<f32>, @location(2) kind: vec4<u32>, @location(3) part: u32) -> Corner {
    var out: Corner;
    let feature = min(kind.x, 127u);
    let colour = look.colours[feature];
    if kind.x > 127u || colour.a == 0.0 || (look.part != 0u && part != look.part) {
        // Behind everything, where it isn't drawn.
        out.screen = vec4(0.0, 0.0, -1.0, 1.0);
        return out;
    }
    // Half of its width and height, in millimetres.
    let size = vec2(f32(kind.y) / 200.0, f32(kind.z) / 400.0);
    let way = end - start;
    let along = way / max(length(way), 1e-6);
    let last = (number & 1u) == 1u;
    // The nozzle is above the line that it leaves.
    let middle = select(start, end, last) - vec3(0.0, 0.0, size.y);
    let view = normalize(look.eye.xyz - middle);
    var side = cross(along, view);
    side = side / max(length(side), 1e-6);
    let front = cross(side, along);
    // How far a flattened tube reaches in these directions.
    let level = vec3(along.y, -along.x, 0.0) / max(length(along.xy), 1e-6);
    let reach = length(vec2(dot(side, level) * size.x, side.z * size.y));
    let height = length(vec2(dot(front, level) * size.x, front.z * size.y));
    let across = f32(number / 2u) - 1.0;
    var place = middle + side * across * reach;
    place += front * height * (1.0 - abs(across));
    // Lines that meet at a corner overlap there, so it's closed.
    place += along * select(-size.x, size.x, last) * 0.8;
    out.screen = look.screen * vec4(place, 1.0);
    out.world = place;
    out.side = side;
    out.front = front;
    out.across = across;
    out.colour = to_light(colour.rgb) * look.bright;
    return out;
}

@fragment
fn move_surface(in: Corner) -> @location(0) vec4<f32> {
    let round = in.side * in.across + in.front * sqrt(max(1.0 - in.across * in.across, 0.0));
    // From far away a line is thinner than a pixel. Shading it as round would only make it flicker.
    let far = smoothstep(0.5, 1.4, fwidth(in.across));
    return shade(look.eye.xyz, in.world, mix(round, in.front, far), in.colour);
}
