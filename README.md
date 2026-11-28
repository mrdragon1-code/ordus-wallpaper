# Ordus Wallpaper

Sfondi animati per Windows 11, scritti in Rust: foto, GIF, video e shader WGSL leggeri, mostrati dietro le icone del desktop con wgpu (DirectX 12). Ha una libreria con miniature e una finestra di impostazioni. Ispirato per l'esperienza d'uso a [Lively Wallpaper](https://github.com/rocksdanister/lively): le idee sono quelle, il codice è scritto da zero (Lively è GPL-3.0, questo progetto è MIT).

> **Stato: sviluppo iniziale.** L'aggancio dietro le icone è stato provato su Windows 11 24H2 (build 26300) con due monitor. DPI diversi tra i monitor e riavvio di Explorer sono implementati ma non verificati. Tray, pausa su schermo intero e batteria non sono stati provati in condizioni reali.

## Funzioni

- **Libreria**: aggiungi foto, GIF e video dal selettore di file o trascinandoli nella finestra; ricerca, filtri, miniature, rinomina, rimozione. I file originali non vengono copiati né toccati.
- **Adattamento** per ogni sfondo: riempi, adatta, estendi, centra, affianca.
- **Shader** inclusi (Plasma, Onde, Brace) e personalizzati in WGSL.
- **Pausa automatica** con app o giochi a schermo intero, finestre che coprono il desktop (monitor per monitor), sessione bloccata, schermo spento; a batteria dimezza i fotogrammi o ferma lo sfondo. In pausa anche il decoder di GIF e video si ferma.
- Fotogrammi al secondo e risoluzione di render configurabili, tray, avvio con Windows.
- Si riaggancia da solo se Explorer viene riavviato.

### Formati

| Tipo | Formati | Note |
|---|---|---|
| Foto | PNG, JPEG, BMP, WebP | Ridotte alla risoluzione del monitor più grande, mai ingrandite |
| GIF e WebP animati | GIF, WebP | Decodificati un fotogramma alla volta, in loop |
| Video | MP4, M4V, MOV, WMV, AVI, MKV, WebM | Senza audio. Decodifica di Windows (Media Foundation): H.264 funziona sempre; HEVC, AV1 e VP9 richiedono le estensioni video dello Store e, se mancano, l'app mostra un errore chiaro |

I video girati in verticale con il telefono vengono ruotati in base all'etichetta di rotazione del file (la direzione è ricavata dalla documentazione Microsoft, ma non è stata provata con un file reale). Pixel non quadrati e video interlacciati non sono gestiti. Se il file di uno sfondo non è raggiungibile (disco esterno o di rete), l'app mostra uno shader e riprova a caricarlo ogni 15 secondi.

### Consumo

Foto e shader pesano pochissimo (CPU vicina a 0). Il video è la parte costosa: su un video di prova a 1080p/30 fps il processo usa circa 0,3-0,5 core e 500 MB di RAM, perché Windows decodifica e converte ogni fotogramma anche quando se ne mostrano meno. Abbassare i fotogrammi al secondo alleggerisce poco; ottimizzarlo (decodifica NV12 senza conversione) è in programma.

## Compilare

Servono Rust (edizione 2024) e, con la toolchain GNU, un `windres` nel `PATH` (per incorporare l'icona).

```powershell
cargo build --release
cargo test --workspace
```

Gli eseguibili sono in `target/release`: `ordus-wallpaper.exe` (lo sfondo, con tray) e `ordus-config.exe` (libreria e impostazioni, si apre dalla tray). Per provare uno sfondo in una finestra normale: `ordus-wallpaper.exe --windowed`.

L'installer si crea con [Inno Setup](https://jrsoftware.org/isinfo.php): `iscc installer\ordus.iss`.

## Shader personalizzati

Metti un file `.wgsl` in `%APPDATA%\Ordus\shaders` (il pulsante «Apri cartella» nelle impostazioni la apre) e sceglilo dalla libreria. Il file deve definire:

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
| `ordus-core` | Configurazione TOML, formato della libreria, percorsi e shader inclusi |
| `ordus-media` | Decodifica di foto, GIF e video (Media Foundation) su thread dedicati, miniature |
| `ordus-render` | Rendering con wgpu: un viewport per monitor, texture dei frame, scala di render, cambio sorgente a caldo |
| `ordus-desktop` | Win32: aggancio a Progman/WorkerW, monitor, stato del sistema, avvio automatico |
| `ordus-wallpaper` | Processo residente con tray e politiche di pausa |
| `ordus-config-ui` | Libreria e impostazioni (egui) |

I dati sono in `%APPDATA%\Ordus`: `config.toml`, `library\<id>\ordus.json` con la miniatura, `shaders\` e il registro `ordus.log`.
