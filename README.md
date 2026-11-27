# Ordus Wallpaper

Sfondi animati per Windows 11, scritti in Rust. Disegna shader WGSL leggeri con wgpu (DirectX 12) dietro le icone del desktop, con un consumo di CPU e GPU ridotto al minimo. Ispirato a [Lively Wallpaper](https://github.com/rocksdanister/lively).

> **Stato: sviluppo iniziale.** L'aggancio dietro le icone è stato provato su Windows 11 24H2 (build 26300) con un monitor. Multi-monitor, monitor con DPI diversi e riavvio di Explorer sono implementati ma non ancora verificati.

## Funzioni

- Shader inclusi (Plasma, Onde, Brace) e shader personalizzati in WGSL.
- Pausa automatica con app o giochi a schermo intero, finestre che coprono il desktop, sessione bloccata, schermo spento; a batteria dimezza i fotogrammi o ferma lo sfondo.
- Fotogrammi al secondo e risoluzione di render configurabili.
- Icona nell'area di notifica, finestra di impostazioni, avvio con Windows.
- Si riaggancia da solo se Explorer viene riavviato.

## Compilare

Servono Rust (edizione 2024) e, con la toolchain GNU, un `windres` nel `PATH` (per incorporare l'icona).

```powershell
cargo build --release
```

Gli eseguibili sono in `target/release`: `ordus-wallpaper.exe` (lo sfondo, con tray) e `ordus-config.exe` (impostazioni, si apre dalla tray). Per provare uno shader in una finestra normale: `ordus-wallpaper.exe --windowed`.

L'installer si crea con [Inno Setup](https://jrsoftware.org/isinfo.php): `iscc installer\ordus.iss`.

## Shader personalizzati

Metti un file `.wgsl` in `%APPDATA%\Ordus\shaders` (il pulsante «Apri cartella» nelle impostazioni la apre) e sceglilo dall'elenco. Il file deve definire:

```wgsl
fn shade(pixel: vec2<f32>) -> vec4<f32> {
    // pixel: posizione in pixel dentro il monitor
    let uv = pixel / globals.resolution;
    return vec4<f32>(uv, 0.5 + 0.5 * sin(globals.time), 1.0);
}
```

`globals.resolution` è la dimensione del monitor, `globals.time` i secondi dall'avvio (si azzera ogni 24 ore). Gli errori di compilazione compaiono nelle impostazioni e nel tooltip della tray, senza fermare lo sfondo.

## Struttura

| Crate | Ruolo |
|---|---|
| `ordus-core` | Configurazione TOML, percorsi e shader inclusi |
| `ordus-render` | Rendering con wgpu: un viewport per monitor, scala di render, cambio shader a caldo |
| `ordus-desktop` | Win32: aggancio a Progman/WorkerW, monitor, stato del sistema, avvio automatico |
| `ordus-wallpaper` | Processo residente con tray e politiche di pausa |
| `ordus-config-ui` | Finestra di impostazioni (egui) |

La configurazione è in `%APPDATA%\Ordus\config.toml` e il log in `%APPDATA%\Ordus\ordus.log`.
