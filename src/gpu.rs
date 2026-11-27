//! The GPU, with wgpu (Vulkan; Direct3D 12 on Windows, Metal on macOS): one
//! device for every window; each window's frame put together from layers, each
//! a texture drawn at a place: its embeds, under the page, then the page, then
//! the page's popup (a <select>'s list).

use std::sync::Arc;
use winit::window::Window;

// A layer: its texture (the part `uv` of it: left, top, right, bottom, 0–1) at `rect`; where it's
// keyed (`keys`, in its texture's coordinates: a web page's videos, videolayer.rs), its pixels of
// the key colour, magenta, drawn clear (the video under it shows), and its grey ones over that
// colour (an overlay's shadow, white icons, text: c·a + magenta·(1−a)) as that grey, see-through
// as much, the video under it showing as it would; another colour's, as it is.
const SHADER: &str = r#"
struct Place { rect: vec4f, uv: vec4f, flip: f32, nkeys: f32, pad: vec2f, keys: array<vec4f, 4> };
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var<uniform> place: Place;
struct Out { @builtin(position) pos: vec4f, @location(0) uv: vec2f };
@vertex fn vs(@builtin(vertex_index) v: u32) -> Out {
  let c = vec2f(f32(v & 1u), f32(v >> 1u)); // (a strip of 4)
  var out: Out;
  out.pos = vec4f(mix(place.rect.x, place.rect.z, c.x), mix(place.rect.y, place.rect.w, c.y), 0.0, 1.0);
  let t = vec2f(mix(place.uv.x, place.uv.z, c.x), mix(place.uv.y, place.uv.w, c.y));
  out.uv = vec2f(t.x, select(t.y, 1.0 - t.y, place.flip > 0.5));
  return out;
}
@fragment fn fs(in: Out) -> @location(0) vec4f {
  let c = textureSample(tex, samp, in.uv);
  for (var i = 0; i < i32(place.nkeys); i++) {
    let k = place.keys[i];
    if (in.uv.x >= k.x && in.uv.x <= k.z && in.uv.y >= k.y && in.uv.y <= k.w) {
      // Grey over magenta: r = b = g + (1 − a). (Premultiplied: its colour g, its alpha a.)
      let d = c.r - c.g;
      if (c.a > 0.98 && abs(c.r - c.b) < 0.04 && d > -0.02) {
        let a = clamp(1.0 - d, 0.0, 1.0);
        let g = min(c.g, a);
        return vec4f(g, g, g, a);
      }
      return c;
    }
  }
  // (A page with videos: its key colour anywhere drawn clear, not shown, where it's got ahead of
  // where its videos are known to be: scrolled in a box, moved, as the page's script measures it.)
  if (place.pad.x > 0.5 && c.a > 0.98 && c.r > 0.96 && c.b > 0.96 && c.g < 0.04) {
    return vec4f(0.0);
  }
  return c;
}
"#;

/// The format of the textures pages are copied into (CEF's: BGRA, premultiplied).
pub const PAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    sampler: wgpu::Sampler,
    layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    blit: wgpu::RenderPipeline,
    compose: std::cell::RefCell<Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>>,
}

impl Gpu {
    pub fn new() -> Result<Gpu, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            #[cfg(target_os = "linux")]
            backends: wgpu::Backends::VULKAN, // (pages and embeds come in as dmabufs, through Vulkan)
            #[cfg(target_os = "windows")]
            backends: wgpu::Backends::DX12,
            #[cfg(target_os = "macos")]
            backends: wgpu::Backends::METAL,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions { power_preference: wgpu::PowerPreference::HighPerformance, ..Default::default() }))
            .map_err(|e| format!("no GPU: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            // (Memory taken as it's needed: by default wgpu's allocator reserves it in blocks of
            // a hundred MB and more, a new tab's window holding 200 MB for its few textures.)
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        })).map_err(|e| format!("no device: {e}"))?;
        device.on_uncaptured_error(Arc::new(|e| eprintln!("salir: wgpu: {e}")));
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("layer"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture { multisampled: false, view_dimension: wgpu::TextureViewDimension::D2, sample_type: wgpu::TextureSampleType::Float { filterable: true } },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry { binding: 1, visibility: wgpu::ShaderStages::FRAGMENT, ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering), count: None },
                wgpu::BindGroupLayoutEntry { binding: 2, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }, count: None },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("layer"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("layer"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let blit = pipeline(&device, &pipeline_layout, &shader, PAGE_FORMAT, None);
        Ok(Gpu { instance, adapter, device, queue, sampler, layout, pipeline_layout, shader, blit, compose: Default::default() })
    }

    /// The GPU's PCI bus id (0000:01:00.0), for GL to find the same one.
    pub fn pci_bus(&self) -> String {
        self.adapter.get_info().device_pci_bus_id
    }

    /// A texture to draw a layer from, with its place.
    pub fn layer(&self, view: &wgpu::TextureView) -> Layer {
        let place = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("place"), size: PLACE_SIZE, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("layer"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 2, resource: place.as_entire_binding() },
            ],
        });
        Layer { bind, place, at: None, uv: FULL, flip: false, keys: vec![], anywhere: false }
    }

    /// A texture of the page's (or an embed's): drawn into, and from.
    pub fn target(&self, width: u32, height: u32, format: wgpu::TextureFormat) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target"),
            size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    /// `source` (a layer of a texture CEF drew into) copied into `target` (PAGE_FORMAT), and waited
    /// for: CEF may draw into the source again once we return.
    pub fn copy(&self, source: &Layer, target: &wgpu::Texture) {
        source.place(&self.queue, [-1.0, 1.0, 1.0, -1.0], false);
        let view = target.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment { view: &view, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store } })],
                ..Default::default()
            });
            pass.set_pipeline(&self.blit);
            pass.set_bind_group(0, &source.bind, &[]);
            pass.draw(0..4, 0..1);
        }
        self.queue.submit([encoder.finish()]);
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
    }

    /// Columns of `texture`'s pixels (a page's, PAGE_FORMAT: BGRA), one at each of `xs`, top to
    /// bottom; read back, waited for (a page's frame just copied: videolayer.rs finds its videos'
    /// key colour in it).
    pub fn read_columns(&self, texture: &wgpu::Texture, xs: &[u32]) -> Vec<Vec<[u8; 4]>> {
        // (Rows of 256 bytes, as copies want: 64 pixels wide, the column one of them.)
        const ROW: u32 = 256;
        let (w, h) = (texture.width(), texture.height());
        let wide = w.min(ROW / 4);
        let size = (xs.len() as u64 * h as u64 * ROW as u64).max(4);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("columns"), size, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let x0s: Vec<u32> = xs.iter().map(|&x| x.min(w - 1).saturating_sub(wide / 2).min(w - wide)).collect();
        for (i, &x0) in x0s.iter().enumerate() {
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo { texture, mip_level: 0, origin: wgpu::Origin3d { x: x0, y: 0, z: 0 }, aspect: wgpu::TextureAspect::All },
                wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: i as u64 * h as u64 * ROW as u64, bytes_per_row: Some(ROW), rows_per_image: Some(h) } },
                wgpu::Extent3d { width: wide, height: h, depth_or_array_layers: 1 },
            );
        }
        self.queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let Ok(data) = slice.get_mapped_range() else { return vec![] };
        let columns = xs
            .iter()
            .zip(&x0s)
            .enumerate()
            .map(|(i, (&x, &x0))| {
                let at = (x.min(w - 1) - x0) as usize * 4;
                (0..h as usize)
                    .map(|y| {
                        let o = (i * h as usize + y) * ROW as usize + at;
                        [data[o], data[o + 1], data[o + 2], data[o + 3]]
                    })
                    .collect()
            })
            .collect();
        drop(data);
        buffer.unmap();
        columns
    }

    /// One window's frame: `background`, then each layer at its place (in order), shown.
    pub fn compose(&self, surface: &Surface, background: wgpu::Color, layers: &[&Layer]) {
        let frame = match surface.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) => t,
            wgpu::CurrentSurfaceTexture::Suboptimal(t) => {
                surface.surface.configure(&self.device, &surface.config);
                t
            }
            _ => {
                surface.surface.configure(&self.device, &surface.config);
                return;
            }
        };
        let pipeline = self.compose_pipeline(surface.config.format);
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        Self::draw_layers(&mut encoder, &view, &pipeline, background, layers);
        self.queue.submit([encoder.finish()]);
        surface.window.pre_present_notify();
        self.queue.present(frame);
        if let Some(dir) = std::env::var_os("SALIR_RECORD") {
            self.record(std::path::Path::new(&dir), surface, &pipeline, background, layers);
        }
    }

    fn draw_layers(encoder: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, pipeline: &wgpu::RenderPipeline, background: wgpu::Color, layers: &[&Layer]) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment { view, resolve_target: None, depth_slice: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(background), store: wgpu::StoreOp::Store } })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        for layer in layers {
            if layer.at.is_some() {
                pass.set_bind_group(0, &layer.bind, &[]);
                pass.draw(0..4, 0..1);
            }
        }
    }

    // SALIR_RECORD=dir (tests: a flicker caught): each frame shown drawn again at a quarter of its
    // size, read back (not waited for), saved there as <ms since the epoch>.ppm.
    fn record(&self, dir: &std::path::Path, surface: &Surface, pipeline: &wgpu::RenderPipeline, background: wgpu::Color, layers: &[&Layer]) {
        let (w, h) = ((surface.config.width / 4).max(1), (surface.config.height / 4).max(1));
        let format = surface.config.format;
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("record"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let row = (w * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor { label: Some("record"), size: row as u64 * h as u64, usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        Self::draw_layers(&mut encoder, &texture.create_view(&Default::default()), pipeline, background, layers);
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit([encoder.finish()]);
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let path = dir.join(format!("{ms}.ppm"));
        let bgra = format == wgpu::TextureFormat::Bgra8Unorm;
        let b = buffer.clone();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            if r.is_err() {
                return;
            }
            {
                let Ok(data) = b.slice(..).get_mapped_range() else { return };
                let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
                for y in 0..h as usize {
                    for x in 0..w as usize {
                        let o = y * row as usize + x * 4;
                        let px = &data[o..o + 4];
                        out.extend_from_slice(&if bgra { [px[2], px[1], px[0]] } else { [px[0], px[1], px[2]] });
                    }
                }
                let _ = std::fs::write(&path, out);
            }
            b.unmap();
        });
        let _ = self.device.poll(wgpu::PollType::Poll);
    }

    fn compose_pipeline(&self, format: wgpu::TextureFormat) -> wgpu::RenderPipeline {
        let mut cache = self.compose.borrow_mut();
        if let Some((_, p)) = cache.iter().find(|(f, _)| *f == format) {
            return p.clone();
        }
        // (Layers' pixels are premultiplied: their colours already times their alpha.)
        let p = pipeline(&self.device, &self.pipeline_layout, &self.shader, format, Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING));
        cache.push((format, p.clone()));
        p
    }

    /// A window's surface, its size `width`×`height`.
    pub fn surface(&self, window: Arc<Window>, width: u32, height: u32) -> Result<Surface, String> {
        let surface = self.instance.create_surface(window.clone()).map_err(|e| format!("surface: {e}"))?;
        let caps = surface.get_capabilities(&self.adapter);
        // Not sRGB: pages' colours are as they are (as in a browser), not converted.
        let format = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm].into_iter().find(|f| caps.formats.contains(f)).unwrap_or(caps.formats[0]);
        let alpha_mode = [wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::Opaque].into_iter().find(|m| caps.alpha_modes.contains(m)).unwrap_or(caps.alpha_modes[0]);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: vec![],
            alpha_mode,
            width: width.max(1),
            height: height.max(1),
            desired_maximum_frame_latency: 2,
            present_mode: wgpu::PresentMode::AutoVsync,
        };
        surface.configure(&self.device, &config);
        Ok(Surface { window, surface, config })
    }
}

fn pipeline(device: &wgpu::Device, layout: &wgpu::PipelineLayout, shader: &wgpu::ShaderModule, format: wgpu::TextureFormat, blend: Option<wgpu::BlendState>) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("layer"),
        layout: Some(layout),
        vertex: wgpu::VertexState { module: shader, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
        fragment: Some(wgpu::FragmentState { module: shader, entry_point: Some("fs"), targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })], compilation_options: Default::default() }),
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

// A layer's place's size (Place in SHADER: rect, uv, flip, nkeys, pad, 4 keys).
const PLACE_SIZE: u64 = 112;
const FULL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const MAX_KEYS: usize = 4;

/// A texture to draw, and where.
pub struct Layer {
    bind: wgpu::BindGroup,
    place: wgpu::Buffer,
    at: Option<[f32; 4]>,
    uv: [f32; 4],
    flip: bool,
    keys: Vec<[f32; 4]>,
    anywhere: bool,
}

impl Layer {
    // Where it goes, in clip space (left, top, right, bottom); `flip`: it's upside down (GL's).
    fn place(&self, queue: &wgpu::Queue, rect: [f32; 4], flip: bool) {
        let mut data = vec![rect[0], rect[1], rect[2], rect[3], self.uv[0], self.uv[1], self.uv[2], self.uv[3], if flip { 1.0 } else { 0.0 }, self.keys.len() as f32, if self.anywhere { 1.0 } else { 0.0 }, 0.0];
        for i in 0..MAX_KEYS {
            data.extend(self.keys.get(i).copied().unwrap_or_default());
        }
        queue.write_buffer(&self.place, 0, &data.iter().flat_map(|f| f.to_ne_bytes()).collect::<Vec<u8>>());
    }

    /// At (x, y), `w`×`h` pixels, in a window `width`×`height` pixels; None: not drawn.
    pub fn put(&mut self, queue: &wgpu::Queue, at: Option<[f32; 4]>, window: (u32, u32), flip: bool) {
        self.put_cut(queue, at, FULL, window, flip);
    }

    /// As put(), the part `uv` of its texture (left, top, right, bottom, 0–1) drawn there.
    pub fn put_cut(&mut self, queue: &wgpu::Queue, at: Option<[f32; 4]>, uv: [f32; 4], window: (u32, u32), flip: bool) {
        let rect = at.map(|[x, y, w, h]| {
            let (ww, wh) = (window.0.max(1) as f32, window.1.max(1) as f32);
            [x / ww * 2.0 - 1.0, 1.0 - y / wh * 2.0, (x + w) / ww * 2.0 - 1.0, 1.0 - (y + h) / wh * 2.0]
        });
        if let Some(rect) = rect
            && (self.at != Some(rect) || self.uv != uv || self.flip != flip)
        {
            self.uv = uv;
            self.flip = flip;
            self.place(queue, rect, flip);
        }
        self.at = rect;
    }

    /// Where its key colour's drawn clear (its texture's coordinates: left, top, right, bottom,
    /// 0–1; 4 at most): a web page's, where its videos are; `anywhere`: the key colour itself,
    /// exactly, drawn clear anywhere (a page with videos).
    pub fn set_keys(&mut self, queue: &wgpu::Queue, keys: &[[f32; 4]], anywhere: bool) {
        let keys: Vec<[f32; 4]> = keys.iter().take(MAX_KEYS).copied().collect();
        if keys != self.keys || anywhere != self.anywhere {
            self.keys = keys;
            self.anywhere = anywhere;
            if let Some(rect) = self.at {
                self.place(queue, rect, self.flip);
            }
        }
    }
}

pub struct Surface {
    pub window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    pub config: wgpu::SurfaceConfiguration,
}

impl Surface {
    pub fn resize(&mut self, gpu: &Gpu, width: u32, height: u32) {
        if width > 0 && height > 0 && (width, height) != (self.config.width, self.config.height) {
            self.config.width = width;
            self.config.height = height;
            self.surface.configure(&gpu.device, &self.config);
        }
    }
}
