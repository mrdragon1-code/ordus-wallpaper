// Parte fissa aggiunta dal motore dopo il codice dello shader: uniform, vertex shader e fragment shader.
// Lo shader deve definire `fn shade(pixel: vec2<f32>) -> vec4<f32>`.

struct Globals {
    resolution: vec2<f32>, // dimensione del monitor in pixel
    origin: vec2<f32>,     // angolo in alto a sinistra del monitor nella surface
    time: f32,             // secondi, si azzera ogni 24 ore
    _pad: f32,
};

@group(0) @binding(0) var<uniform> globals: Globals;

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    // Triangolo a schermo intero senza vertex buffer.
    let uv = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) frag: vec4<f32>) -> @location(0) vec4<f32> {
    return shade(frag.xy - globals.origin);
}
