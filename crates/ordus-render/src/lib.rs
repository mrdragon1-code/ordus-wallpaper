use anyhow::{Context, Result, bail};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};

/// Numero massimo di aree (monitor) disegnabili in un frame.
pub const MAX_VIEWS: usize = 16;
/// Il tempo passato agli shader si azzera ogni 24 ore: oltre, la precisione degli f32 degrada.
const TIME_WRAP_SECONDS: f64 = 86_400.0;
/// Passo tra le uniform dei vari monitor: allineamento minimo garantito dai dynamic offset.
const UNIFORM_STRIDE: u64 = 256;

const PRELUDE: &str = include_str!("../shaders/prelude.wgsl");
const BLIT: &str = include_str!("../shaders/blit.wgsl");
/// Shader che mostra la texture del frame corrente (foto, GIF, video) adattandola al monitor.
const MEDIA_SHADER: &str = include_str!("../shaders/media.wgsl");

/// Come l'immagine viene adattata al monitor (stessi valori usati in `media.wgsl`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum MediaFit {
    Fill = 0,
    Fit = 1,
    Stretch = 2,
    Center = 3,
    Tile = 4,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MediaParams {
    image_size: [f32; 2],
    fit: u32,
    _pad: u32,
    background: [f32; 4],
}

/// Handle nativi della finestra su cui disegnare.
pub struct Target {
    pub window: RawWindowHandle,
    pub display: RawDisplayHandle,
    pub width: u32,
    pub height: u32,
}

/// Area della surface, in pixel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Esito di un frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    Presented,
    /// Frame saltato (finestra coperta, surface da riconfigurare...): al prossimo giro si riprova.
    Skipped,
    /// Surface o device persi: il renderer va ricreato.
    Lost,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Globals {
    resolution: [f32; 2],
    origin: [f32; 2],
    time: f32,
    _pad: f32,
}

struct Offscreen {
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    globals_buffer: wgpu::Buffer,
    globals_group: wgpu::BindGroup,
    pipeline_layout: wgpu::PipelineLayout,
    pipeline: Option<wgpu::RenderPipeline>,
    blit_pipeline: wgpu::RenderPipeline,
    blit_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    scale: f32,
    offscreen: Option<Offscreen>,
    media_layout: wgpu::BindGroupLayout,
    media_sampler: wgpu::Sampler,
    media_params: wgpu::Buffer,
    media_texture: wgpu::Texture,
    media_size: (u32, u32),
    media_fit: MediaFit,
    media_group: wgpu::BindGroup,
}

fn create_media_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("media"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        // Non sRGB, come la surface: i valori passano senza conversioni di gamma.
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn create_media_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    texture: &wgpu::Texture,
    sampler: &wgpu::Sampler,
    params: &wgpu::Buffer,
) -> wgpu::BindGroup {
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("media group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 2, resource: params.as_entire_binding() },
        ],
    })
}

fn pick_format(formats: &[wgpu::TextureFormat]) -> Result<wgpu::TextureFormat> {
    [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm]
        .into_iter()
        .find(|f| formats.contains(f))
        .or_else(|| formats.iter().copied().find(|f| !f.is_srgb()))
        .or_else(|| formats.first().copied())
        .context("la surface non supporta nessun formato")
}

impl Renderer {
    /// Crea il renderer. Finché non si chiama `set_shader` non disegna nulla.
    ///
    /// # Safety
    /// `target` deve riferirsi a una finestra valida che resta viva più a lungo del `Renderer`.
    pub unsafe fn new(target: &Target) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(target.display),
                raw_window_handle: target.window,
            })
        }
        .context("creazione della surface")?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .context("nessun adapter GPU compatibile")?;
        log::info!("GPU: {}", adapter.get_info().name);

        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .context("creazione del device")?;

        let caps = surface.get_capabilities(&adapter);
        let format = pick_format(&caps.formats)?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width: target.width.max(1),
            height: target.height.max(1),
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 1,
            alpha_mode: *caps.alpha_modes.first().context("la surface non supporta nessuna modalità alpha")?,
            view_formats: vec![],
        };
        surface.configure(&device, &config);

        let globals_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: UNIFORM_STRIDE * MAX_VIEWS as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(size_of::<Globals>() as u64),
                },
                count: None,
            }],
        });
        let globals_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals group"),
            layout: &globals_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &globals_buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(size_of::<Globals>() as u64),
                }),
            }],
        });
        // Gruppo 1: texture del frame corrente. È sempre collegato (all'inizio a una texture 1x1),
        // ma gli shader che non lo dichiarano lo ignorano.
        let media_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("media layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(size_of::<MediaParams>() as u64),
                    },
                    count: None,
                },
            ],
        });
        let media_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let media_params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("media params"),
            size: size_of::<MediaParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let media_texture = create_media_texture(&device, 1, 1);
        let media_group = create_media_group(&device, &media_layout, &media_texture, &media_sampler, &media_params);

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("wallpaper layout"),
            bind_group_layouts: &[Some(&globals_layout), Some(&media_layout)],
            immediate_size: 0,
        });

        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let blit_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit"),
            source: wgpu::ShaderSource::Wgsl(BLIT.into()),
        });
        let blit_pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit pipeline layout"),
            bind_group_layouts: &[Some(&blit_layout)],
            immediate_size: 0,
        });
        let blit_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("blit"),
            layout: Some(&blit_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &blit_module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &blit_module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(format.into())],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let renderer = Self {
            surface,
            device,
            queue,
            config,
            globals_buffer,
            globals_group,
            pipeline_layout,
            pipeline: None,
            blit_pipeline,
            blit_layout,
            sampler,
            scale: 1.0,
            offscreen: None,
            media_layout,
            media_sampler,
            media_params,
            media_texture,
            media_size: (1, 1),
            media_fit: MediaFit::Fill,
            media_group,
        };
        renderer.write_media_params();
        Ok(renderer)
    }

    fn write_media_params(&self) {
        let params = MediaParams {
            image_size: [self.media_size.0 as f32, self.media_size.1 as f32],
            fit: self.media_fit as u32,
            _pad: 0,
            background: [0.0, 0.0, 0.0, 1.0],
        };
        self.queue.write_buffer(&self.media_params, 0, bytemuck::bytes_of(&params));
    }

    /// Usa lo shader che mostra il frame caricato con `set_media`.
    pub fn use_media_shader(&mut self) -> Result<()> {
        self.set_shader(MEDIA_SHADER)
    }

    pub fn set_media_fit(&mut self, fit: MediaFit) {
        if fit != self.media_fit {
            self.media_fit = fit;
            self.write_media_params();
        }
    }

    /// Carica un frame RGBA (non premoltiplicato) come immagine corrente dello sfondo.
    pub fn set_media(&mut self, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
        let max = self.device.limits().max_texture_dimension_2d;
        if width == 0 || height == 0 || width > max || height > max {
            bail!("immagine di {width}x{height} pixel non supportata (massimo {max})");
        }
        if rgba.len() != width as usize * height as usize * 4 {
            bail!("i dati dell'immagine non corrispondono a {width}x{height} pixel");
        }
        if (width, height) != self.media_size {
            self.media_texture = create_media_texture(&self.device, width, height);
            self.media_group =
                create_media_group(&self.device, &self.media_layout, &self.media_texture, &self.media_sampler, &self.media_params);
            self.media_size = (width, height);
            self.write_media_params();
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.media_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(width * 4), rows_per_image: Some(height) },
            wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        );
        Ok(())
    }

    /// Dimensione attuale della surface.
    pub fn surface_size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let (width, height) = (width.max(1), height.max(1));
        if (width, height) != self.surface_size() {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&self.device, &self.config);
        }
    }

    /// Frazione della risoluzione a cui disegnare (1.0 = piena risoluzione, senza passaggio di scala).
    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale.clamp(0.1, 1.0);
    }

    /// Compila lo shader dell'utente (che deve definire `shade`) e lo usa dal prossimo frame.
    /// In caso di errore lo shader precedente resta attivo.
    pub fn set_shader(&mut self, user_source: &str) -> Result<()> {
        // Il codice utente va prima della parte fissa, così i numeri di riga degli errori sono i suoi.
        let source = format!("{user_source}\n{PRELUDE}");
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("wallpaper shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("wallpaper"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(self.config.format.into())],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        if let Some(error) = pollster::block_on(scope.pop()) {
            bail!("{error}");
        }
        self.pipeline = Some(pipeline);
        Ok(())
    }

    fn ensure_offscreen(&mut self, width: u32, height: u32) {
        if self.offscreen.as_ref().is_some_and(|o| (o.width, o.height) == (width, height)) {
            return;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("offscreen"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("blit group"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
            ],
        });
        self.offscreen = Some(Offscreen { view, bind_group, width, height });
    }

    /// Disegna un frame in tutte le aree `views`; `elapsed` è in secondi dall'avvio.
    pub fn render(&mut self, elapsed: f64, views: &[Rect]) -> Frame {
        let Some(pipeline) = self.pipeline.clone() else { return Frame::Skipped };
        if views.is_empty() {
            return Frame::Skipped;
        }

        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.surface.configure(&self.device, &self.config);
                return Frame::Skipped;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return Frame::Skipped,
            wgpu::CurrentSurfaceTexture::Lost => {
                log::warn!("surface persa");
                return Frame::Lost;
            }
            other => {
                log::warn!("frame saltato: {other:?}");
                return Frame::Skipped;
            }
        };

        // Con scala < 1 si disegna su una texture più piccola, poi la si ingrandisce sulla surface.
        let scaled = self.scale < 0.999;
        let (target_width, target_height) = if scaled {
            (
                ((self.config.width as f32 * self.scale).round() as u32).max(1),
                ((self.config.height as f32 * self.scale).round() as u32).max(1),
            )
        } else {
            (self.config.width, self.config.height)
        };
        if scaled {
            self.ensure_offscreen(target_width, target_height);
        }

        let time = (elapsed % TIME_WRAP_SECONDS) as f32;
        let scale_rect = |rect: &Rect| -> Rect {
            if !scaled {
                return *rect;
            }
            let s = |v: u32| (v as f32 * self.scale).round() as u32;
            Rect { x: s(rect.x), y: s(rect.y), width: s(rect.width), height: s(rect.height) }
        };
        let rects: Vec<Rect> = views
            .iter()
            .take(MAX_VIEWS)
            .map(scale_rect)
            .filter_map(|r| {
                // Taglia l'area ai bordi della texture: un viewport fuori dai limiti è un errore.
                let width = r.width.min(target_width.saturating_sub(r.x));
                let height = r.height.min(target_height.saturating_sub(r.y));
                (width > 0 && height > 0).then_some(Rect { width, height, ..r })
            })
            .collect();

        for (i, rect) in rects.iter().enumerate() {
            let globals = Globals {
                resolution: [rect.width as f32, rect.height as f32],
                origin: [rect.x as f32, rect.y as f32],
                time,
                _pad: 0.0,
            };
            self.queue.write_buffer(&self.globals_buffer, i as u64 * UNIFORM_STRIDE, bytemuck::bytes_of(&globals));
        }

        let surface_view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let draw_view = match (&self.offscreen, scaled) {
                (Some(offscreen), true) => &offscreen.view,
                _ => &surface_view,
            };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("wallpaper pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: draw_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(1, &self.media_group, &[]);
            for (i, rect) in rects.iter().enumerate() {
                pass.set_viewport(rect.x as f32, rect.y as f32, rect.width as f32, rect.height as f32, 0.0, 1.0);
                pass.set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
                pass.set_bind_group(0, &self.globals_group, &[(i as u64 * UNIFORM_STRIDE) as u32]);
                pass.draw(0..3, 0..1);
            }
        }
        if let (Some(offscreen), true) = (&self.offscreen, scaled) {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blit pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &surface_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.blit_pipeline);
            pass.set_bind_group(0, &offscreen.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
        Frame::Presented
    }
}
