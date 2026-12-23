// What the other shaders share.

fn to_light(colour: vec3<f32>) -> vec3<f32> {
    return select(pow((colour + 0.055) / 1.055, vec3(2.4)), colour / 12.92, colour <= vec3(0.04045));
}

fn to_screen(light: vec3<f32>) -> vec3<f32> {
    let bright = clamp(light, vec3(0.0), vec3(1.0));
    return select(1.055 * pow(bright, vec3(1.0 / 2.4)) - 0.055, bright * 12.92, bright <= vec3(0.0031308));
}

// How a surface looks from the eye. `base` is its colour as light.
fn shade(eye: vec3<f32>, world: vec3<f32>, facing: vec3<f32>, base: vec3<f32>) -> vec4<f32> {
    let view = normalize(eye - world);
    var normal = normalize(facing);
    // Light both sides, so models with holes or reversed faces can still be seen.
    if dot(normal, view) < 0.0 {
        normal = -normal;
    }
    let sky = mix(vec3(0.20, 0.19, 0.20), vec3(0.46, 0.50, 0.49), normal.z * 0.5 + 0.5);
    let lamp = vec3(0.62, 0.62, 0.57) * max(dot(normal, normalize(vec3(0.36, -0.59, 0.72))), 0.0);
    return vec4(to_screen(base * (sky + lamp)), 1.0);
}
