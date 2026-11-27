// Onde: tre fasce morbide su sfondo blu notte.

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453);
}

fn band(uv: vec2<f32>, speed: f32, freq: f32, offset: f32, width: f32) -> f32 {
    let y = 0.5 + 0.18 * sin(uv.x * freq + globals.time * speed + offset);
    return smoothstep(width, 0.0, abs(uv.y - y));
}

fn shade(pixel: vec2<f32>) -> vec4<f32> {
    let uv = pixel / globals.resolution;
    var color = mix(vec3<f32>(0.02, 0.04, 0.10), vec3<f32>(0.04, 0.10, 0.20), uv.y);

    color += vec3<f32>(0.05, 0.35, 0.45) * band(uv, 0.30, 5.0, 0.0, 0.22) * 0.55;
    color += vec3<f32>(0.20, 0.25, 0.60) * band(uv, 0.22, 3.5, 2.0, 0.28) * 0.50;
    color += vec3<f32>(0.10, 0.50, 0.40) * band(uv, 0.40, 7.0, 4.0, 0.16) * 0.40;

    return vec4<f32>(color + (hash(pixel) - 0.5) / 255.0, 1.0);
}
