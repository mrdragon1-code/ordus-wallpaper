// Plasma: 4 seni e una palette coseno. Nessun loop né texture, costo minimo per pixel.
// Contratto: `pixel` è la posizione in pixel dentro il monitor; `globals.resolution` e `globals.time` sono disponibili.

fn hash(p: vec2<f32>) -> f32 {
    return fract(sin(dot(p, vec2<f32>(12.9898, 78.233))) * 43758.5453);
}

fn shade(pixel: vec2<f32>) -> vec4<f32> {
    let p = (pixel - 0.5 * globals.resolution) / min(globals.resolution.x, globals.resolution.y) * 2.5;
    let t = globals.time * 0.15;

    var v = sin(p.x * 1.7 + t * 1.3);
    v += sin(p.y * 2.1 - t);
    v += sin((p.x + p.y) * 1.3 + t * 0.7);
    v += sin(length(p) * 2.5 - t * 1.1);
    v = v * 0.125 + 0.5;

    let palette = 0.5 + 0.5 * cos(6.28318 * (vec3<f32>(v) + vec3<f32>(0.0, 0.33, 0.67)));
    // Scurito per non disturbare le icone, dithering per evitare le bande.
    return vec4<f32>(palette * 0.45 + (hash(pixel) - 0.5) / 255.0, 1.0);
}
