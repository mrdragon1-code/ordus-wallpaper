// Brace: gradiente radiale caldo che respira lentamente.

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453);
}

fn shade(pixel: vec2<f32>) -> vec4<f32> {
    let aspect = globals.resolution.x / globals.resolution.y;
    var uv = pixel / globals.resolution - 0.5;
    uv.x *= aspect;

    let t = globals.time * 0.2;
    let c1 = vec2<f32>(0.35 * sin(t * 0.7), 0.20 * cos(t * 0.9));
    let c2 = vec2<f32>(0.40 * cos(t * 0.5 + 1.0), 0.25 * sin(t * 0.6 + 2.0));

    let glow = 0.06 / (0.04 + dot(uv - c1, uv - c1)) + 0.05 / (0.04 + dot(uv - c2, uv - c2));
    let heat = clamp(glow * 0.35, 0.0, 1.0);

    let cold = vec3<f32>(0.05, 0.02, 0.04);
    let warm = vec3<f32>(0.85, 0.30, 0.10);
    let color = mix(cold, warm, heat) * 0.7;
    return vec4<f32>(color + (hash(pixel) - 0.5) / 255.0, 1.0);
}
