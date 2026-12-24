struct Part {
    screen: mat4x4<f32>,
    world: mat4x4<f32>,
    // Turns directions the right way even when the object is stretched or mirrored.
    facing: mat4x4<f32>,
    eye: vec4<f32>,
    // How much of this colour to mix in is in the last number.
    tint: vec4<f32>,
};
@group(0) @binding(0) var<uniform> part: Part;

struct Corner {
    @builtin(position) screen: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) colour: vec4<f32>,
};

@vertex
fn surface_corner(@location(0) place: vec3<f32>, @location(1) normal: vec4<f32>, @location(2) colour: vec4<f32>) -> Corner {
    var out: Corner;
    out.screen = part.screen * vec4(place, 1.0);
    out.world = (part.world * vec4(place, 1.0)).xyz;
    out.normal = (part.facing * vec4(normal.xyz, 0.0)).xyz;
    out.colour = colour;
    return out;
}

fn lit(world: vec3<f32>, facing: vec3<f32>, colour: vec3<f32>) -> vec4<f32> {
    return shade(part.eye.xyz, world, facing, mix(to_light(colour), to_light(part.tint.rgb), part.tint.a));
}

@fragment
fn surface(in: Corner) -> @location(0) vec4<f32> {
    return lit(in.world, in.normal, in.colour.rgb);
}

@group(1) @binding(0) var picture: texture_2d<f32>;
@group(1) @binding(1) var look: sampler;

struct Pictured {
    @builtin(position) screen: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) colour: vec4<f32>,
    @location(3) at: vec2<f32>,
};

@vertex
fn pictured_corner(@location(0) place: vec3<f32>, @location(1) normal: vec4<f32>, @location(2) colour: vec4<f32>, @location(3) at: vec2<f32>) -> Pictured {
    var out: Pictured;
    out.screen = part.screen * vec4(place, 1.0);
    out.world = (part.world * vec4(place, 1.0)).xyz;
    out.normal = (part.facing * vec4(normal.xyz, 0.0)).xyz;
    out.colour = colour;
    out.at = at;
    return out;
}

@fragment
fn pictured(in: Pictured) -> @location(0) vec4<f32> {
    let seen = textureSample(picture, look, in.at).rgb;
    return lit(in.world, in.normal, mix(seen, in.colour.rgb, in.colour.a));
}

@vertex
fn line_corner(@location(0) place: vec3<f32>, @location(1) normal: vec4<f32>, @location(2) colour: vec4<f32>) -> Corner {
    var out: Corner;
    out.screen = part.screen * vec4(place, 1.0);
    out.colour = colour;
    return out;
}

@fragment
fn line(in: Corner) -> @location(0) vec4<f32> {
    return in.colour;
}
