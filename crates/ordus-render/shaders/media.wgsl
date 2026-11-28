// Sfondo da foto, GIF o video: il frame caricato nella texture viene adattato al monitor.
// `globals` è dichiarato nella parte fissa aggiunta dal motore.

struct MediaParams {
    image_size: vec2<f32>,
    fit: u32,
    _pad: u32,
    background: vec4<f32>,
};

@group(1) @binding(0) var media_texture: texture_2d<f32>;
@group(1) @binding(1) var media_sampler: sampler;
@group(1) @binding(2) var<uniform> media: MediaParams;

fn shade(pixel: vec2<f32>) -> vec4<f32> {
    let screen = globals.resolution;
    let image = media.image_size;
    let center = screen * 0.5;
    var uv: vec2<f32>;
    switch media.fit {
        case 0u: {
            // Riempi: l'immagine copre tutto lo schermo, i bordi in eccesso vengono tagliati.
            let scale = max(screen.x / image.x, screen.y / image.y);
            uv = (pixel - center) / (image * scale) + 0.5;
        }
        case 1u: {
            // Adatta: si vede tutta l'immagine, il resto è sfondo.
            let scale = min(screen.x / image.x, screen.y / image.y);
            uv = (pixel - center) / (image * scale) + 0.5;
        }
        case 2u: {
            // Estendi.
            uv = pixel / screen;
        }
        case 3u: {
            // Centra, a dimensione originale.
            uv = (pixel - center) / image + 0.5;
        }
        default: {
            // Affianca: il sampler ripete l'immagine.
            uv = pixel / image;
        }
    }

    let inside = all(uv >= vec2<f32>(0.0)) && all(uv <= vec2<f32>(1.0));
    if media.fit != 4u && !inside {
        return media.background;
    }
    // Il livello è esplicito: il campionamento implicito richiede un flusso di controllo uniforme.
    let color = textureSampleLevel(media_texture, media_sampler, uv, 0.0);
    return vec4<f32>(color.rgb, 1.0);
}
