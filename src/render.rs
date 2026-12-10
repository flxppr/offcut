//! Puts the layers of one moment together on the GPU.
use crate::ffmpeg::{DecodeSpec, Decoder};
use crate::model::*;
use crate::text::Fonts;
use eframe::wgpu::{self, util::DeviceExt};
use std::collections::HashMap;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Not OpenGL: only having its driver loaded made about one exit in thirty crash.
pub const BACKENDS: wgpu::Backends = wgpu::Backends::PRIMARY;
/// How many numbers the shader gets for each layer.
const UNIFORMS: usize = 40;
/// How long before a cut the next clip starts loading.
const PREROLL: f64 = 0.8;

struct Picture {
    tex: wgpu::Texture,
    /// The colour half of an NV12 picture.
    uv: Option<wgpu::Texture>,
    w: u32,
    h: u32,
    uniforms: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

#[derive(Default)]
struct Slot {
    dec: Option<Decoder>,
    pic: Option<Picture>,
    /// The text and size the picture was drawn from.
    text: Option<(Text, u32)>,
    used: bool,
}

pub struct Compositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pipelines: Vec<wgpu::RenderPipeline>,
    slots: HashMap<u64, Slot>,
    fonts: Fonts,
    target: Option<wgpu::Texture>,
    nv12: Option<Nv12>,
}

impl Compositor {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let module = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::VERTEX_FRAGMENT, ty, count: None };
        let picture = wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                entry(0, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
                entry(1, picture),
                entry(2, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
                entry(3, picture),
            ],
        });
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        use wgpu::BlendFactor as F;
        let part = |src_factor, dst_factor| wgpu::BlendComponent { src_factor, dst_factor, operation: wgpu::BlendOperation::Add };
        let pipelines = Blend::ALL
            .iter()
            .map(|b| {
                let color = match b {
                    Blend::Normal => part(F::One, F::OneMinusSrcAlpha),
                    Blend::Add => part(F::One, F::One),
                    Blend::Screen => part(F::One, F::OneMinusSrc),
                    Blend::Multiply => part(F::Dst, F::Zero),
                };
                device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: None,
                    layout: Some(&pl),
                    vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                    primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
                    depth_stencil: None,
                    multisample: Default::default(),
                    fragment: Some(wgpu::FragmentState {
                        module: &module,
                        entry_point: Some(if *b == Blend::Multiply { "fs_multiply" } else { "fs" }),
                        targets: &[Some(wgpu::ColorTargetState {
                            format: FORMAT,
                            blend: Some(wgpu::BlendState { color, alpha: part(F::One, F::OneMinusSrcAlpha) }),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                        compilation_options: Default::default(),
                    }),
                    multiview_mask: None,
                    cache: None,
                })
            })
            .collect();
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, ..Default::default() });
        Self { device, queue, layout, sampler, pipelines, slots: HashMap::new(), fonts: Fonts::default(), target: None, nv12: None }
    }

    /// A compositor of its own, for exporting without a window.
    pub fn headless() -> Result<Self, String> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor { backends: BACKENDS, ..wgpu::InstanceDescriptor::new_without_display_handle() });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).map_err(|e| e.to_string())?;
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).map_err(|e| e.to_string())?;
        Ok(Self::new(device, queue))
    }

    /// Drops everything that was loaded, after files on disk changed.
    pub fn reset(&mut self) {
        self.slots.clear();
    }

    /// How big a clip's picture is, on a canvas `h` high.
    pub fn picture_size(&self, id: u64, h: f64) -> (f64, f64) {
        let pic = self.slots.get(&id).and_then(|s| s.pic.as_ref());
        let k = h / self.target.as_ref().map_or(1080, |t| t.height()) as f64;
        pic.map_or((1.0, 1.0), |p| (p.w as f64 * k, p.h as f64 * k))
    }

    /// Draws the project at `t`. `wait` holds out for exact frames instead of showing what is there.
    /// Also says whether some picture is still on its way.
    pub fn render(&mut self, p: &Project, t: f64, w: u32, h: u32, wait: bool) -> (&wgpu::Texture, bool) {
        let mut loading = false;
        self.slots.values_mut().for_each(|s| s.used = false);
        // Half a frame of slack, so rounding never lands on the frame before.
        let layers = p.layers(t + 1e-6);
        for l in &layers {
            loading |= self.load(p, l.clip, l.local, w, h, wait);
        }
        if !wait {
            let soon = p.tracks.iter().filter(|tr| tr.kind == TrackKind::Video && !tr.hidden).flat_map(|tr| &tr.clips);
            for c in soon.filter(|c| c.start > t && c.start < t + PREROLL) {
                self.load(p, c, 0.0, w, h, false);
            }
        }
        self.slots.retain(|_, s| s.used);

        if self.target.as_ref().is_none_or(|x| x.width() != w || x.height() != h) {
            self.target = Some(self.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            }));
        }
        let target = self.target.as_ref().unwrap();
        for l in &layers {
            if let Some(pic) = self.slots.get(&l.clip.id).and_then(|s| s.pic.as_ref()) {
                let media = p.media_of(l.clip);
                let data: Vec<u8> = uniforms(l, media, pic, w, h, t).iter().flat_map(|f| f.to_le_bytes()).collect();
                self.queue.write_buffer(&pic.uniforms, 0, &data);
            }
        }
        let view = target.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            for l in &layers {
                let Some(pic) = self.slots.get(&l.clip.id).and_then(|s| s.pic.as_ref()) else { continue };
                pass.set_pipeline(&self.pipelines[l.clip.look.blend as usize]);
                pass.set_bind_group(0, &pic.bind, &[]);
                pass.draw(0..4, 0..1);
            }
        }
        self.queue.submit([enc.finish()]);
        (self.target.as_ref().unwrap(), loading)
    }

    /// Gets a clip's picture for `local` seconds in onto the GPU. True while it is not there yet.
    fn load(&mut self, p: &Project, clip: &Clip, local: f64, w: u32, h: u32, wait: bool) -> bool {
        let slot = self.slots.entry(clip.id).or_default();
        slot.used = true;
        match &clip.source {
            Source::Text(text) => {
                let biggest = clip.scale.keys.iter().map(|k| k.v).fold(clip.scale.base, f64::max).clamp(0.1, 4.0);
                let px = h as f32 / 1080.0 * biggest as f32;
                let key = (text.clone(), (px * 1000.0) as u32);
                if slot.text.as_ref() != Some(&key) {
                    if let Some((tw, th, data)) = self.fonts.draw(text, px) {
                        slot.pic = Some(upload(&self.device, &self.queue, &self.layout, &self.sampler, slot.pic.take(), tw, th, false, &data));
                    }
                    slot.text = Some(key);
                }
                false
            }
            Source::Media(id) => {
                let Some(m) = p.media(*id).filter(|m| m.kind != MediaKind::Audio) else { return false };
                // Decode no larger than it will be seen, and never larger than the file.
                let zoom = clip.scale.keys.iter().map(|k| k.v).fold(clip.scale.base, f64::max).max(0.1);
                let fit = (w as f64 / m.width as f64).min(h as f64 / m.height as f64) * if wait { zoom } else { 1.0 };
                let dim = |n: u32| ((n as f64 * fit.min(1.0)).round() as u32).clamp(2, 8192) & !1;
                let spec = DecodeSpec { media: m.clone(), src_in: clip.src_in, speed: clip.speed.clone(), fps: p.fps, w: dim(m.width), h: dim(m.height) };
                let k = if m.kind == MediaKind::Image { 0 } else { (local * p.fps as f64 + 1e-4).floor().max(0.0) as i64 };
                let reopen = match &slot.dec {
                    None => true,
                    Some(d) if d.spec != spec => wait || !d.is_warming_up(),
                    Some(d) => !d.can_reach(k) && (wait || !d.is_warming_up()),
                };
                if reopen {
                    slot.dec = Some(Decoder::open(spec, k));
                }
                let d = slot.dec.as_mut().unwrap();
                if let Some(frame) = d.advance(k, wait) {
                    let (fw, fh, nv12) = (d.spec.w, d.spec.h, d.spec.nv12());
                    slot.pic = Some(upload(&self.device, &self.queue, &self.layout, &self.sampler, slot.pic.take(), fw, fh, nv12, &frame));
                }
                !d.can_reach(k) || d.is_behind(k)
            }
        }
    }

    /// Starts fetching the last rendered picture from the graphics card, as NV12.
    pub fn snapshot(&mut self) -> Result<Snapshot, String> {
        let target = self.target.as_ref().ok_or("nothing rendered yet")?;
        let (w, h) = (target.width(), target.height());
        let stride = w.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let y_size = (stride * h) as u64;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: y_size + y_size / 2,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let nv12 = self.nv12.get_or_insert_with(|| Nv12::new(&self.device));
        if nv12.planes.as_ref().is_none_or(|p| p.0.size() != target.size()) {
            let plane = |w, h, format| {
                self.device.create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                })
            };
            nv12.planes = Some((plane(w, h, wgpu::TextureFormat::R8Unorm), plane(w / 2, h / 2, wgpu::TextureFormat::Rg8Unorm)));
        }
        let (y, uv) = nv12.planes.as_ref().unwrap();
        let source = target.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        for (tex, pipeline, offset) in [(y, &nv12.y, 0), (uv, &nv12.uv, y_size)] {
            let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&source) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                ],
            });
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &tex.create_view(&Default::default()),
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
            drop(pass);
            let layout = wgpu::TexelCopyBufferLayout { offset, bytes_per_row: Some(stride), rows_per_image: None };
            enc.copy_texture_to_buffer(tex.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &buffer, layout }, tex.size());
        }
        let submitted = self.queue.submit([enc.finish()]);
        let (tx, ready) = std::sync::mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| drop(tx.send(r)));
        Ok(Snapshot { device: self.device.clone(), buffer, submitted, ready, row: w as usize, stride: stride as usize })
    }
}

struct Nv12 {
    y: wgpu::RenderPipeline,
    uv: wgpu::RenderPipeline,
    planes: Option<(wgpu::Texture, wgpu::Texture)>,
}
impl Nv12 {
    fn new(device: &wgpu::Device) -> Self {
        let module = device.create_shader_module(wgpu::include_wgsl!("nv12.wgsl"));
        let pipeline = |entry, format: wgpu::TextureFormat| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: None,
                layout: None,
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState { module: &module, entry_point: Some(entry), targets: &[Some(format.into())], compilation_options: Default::default() }),
                multiview_mask: None,
                cache: None,
            })
        };
        Self { y: pipeline("fs_y", wgpu::TextureFormat::R8Unorm), uv: pipeline("fs_uv", wgpu::TextureFormat::Rg8Unorm), planes: None }
    }
}

/// A picture on its way back from the graphics card.
pub struct Snapshot {
    device: wgpu::Device,
    buffer: wgpu::Buffer,
    submitted: wgpu::SubmissionIndex,
    ready: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    row: usize,
    stride: usize,
}
impl Snapshot {
    /// Waits for it. Gives tightly packed NV12.
    pub fn read(self) -> Result<Vec<u8>, String> {
        self.device.poll(wgpu::PollType::Wait { submission_index: Some(self.submitted), timeout: None }).map_err(|e| e.to_string())?;
        self.ready.recv().map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
        let data = self.buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(data.len());
        for row in data.chunks_exact(self.stride) {
            out.extend_from_slice(&row[..self.row]);
        }
        Ok(out)
    }
}

/// Puts pixels on the graphics card, into the old picture when it has the right shape.
#[allow(clippy::too_many_arguments)]
fn upload(device: &wgpu::Device, queue: &wgpu::Queue, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, old: Option<Picture>, w: u32, h: u32, nv12: bool, data: &[u8]) -> Picture {
    let pic = old.filter(|p| p.w == w && p.h == h && p.uv.is_some() == nv12).unwrap_or_else(|| {
        let plane = |w, h, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let tex = plane(w, h, if nv12 { wgpu::TextureFormat::R8Unorm } else { FORMAT });
        let uv = nv12.then(|| plane(w / 2, h / 2, wgpu::TextureFormat::Rg8Unorm));
        let uniforms = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: &[0; UNIFORMS * 4],
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let view = |t: &wgpu::Texture| t.create_view(&Default::default());
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view(&tex)) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&view(uv.as_ref().unwrap_or(&tex))) },
            ],
        });
        Picture { tex, uv, w, h, uniforms, bind }
    });
    let put = |t: &wgpu::Texture, data: &[u8], stride| {
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: None };
        queue.write_texture(t.as_image_copy(), data, layout, t.size());
    };
    match &pic.uv {
        Some(uv) => {
            let (y, c) = data.split_at((w * h) as usize);
            put(&pic.tex, y, w);
            put(uv, c, w);
        }
        None => put(&pic.tex, data, w * 4),
    }
    pic
}

/// The size a layer has on a `w` x `h` canvas before rotation, in pixels.
pub fn layer_size(l: &Layer, media: Option<&Media>, pic: (f64, f64), w: f64, h: f64) -> (f64, f64) {
    match media {
        Some(m) => {
            let fit = (w / m.width as f64).min(h / m.height as f64) * l.scale;
            (m.width as f64 * fit, m.height as f64 * fit)
        }
        None => {
            // Text is drawn at its biggest size, so shrink it to the size it has now.
            let biggest = l.clip.scale.keys.iter().map(|k| k.v).fold(l.clip.scale.base, f64::max).clamp(0.1, 4.0);
            (pic.0 * l.scale / biggest, pic.1 * l.scale / biggest)
        }
    }
}

fn uniforms(l: &Layer, media: Option<&Media>, pic: &Picture, w: u32, h: u32, t: f64) -> [f32; UNIFORMS] {
    let (cw, ch) = (w as f64, h as f64);
    let (lw, lh) = layer_size(l, media, (pic.w as f64, pic.h as f64), cw, ch);
    let (sin, cos) = l.rotation.to_radians().sin_cos();
    // Pixels have y down, clip space has y up.
    let (sx, sy) = (2.0 / cw, -2.0 / ch);
    let k = &l.clip.look;
    let mask = k.mask.unwrap_or(Mask { shape: MaskShape::Circle, x: 0.0, y: 0.0, w: 1.0, h: 1.0, turn: 0.0, feather: 0.0, invert: false });
    let f = |v: f64| v as f32;
    let flag = |b: bool| if b { 1.0 } else { 0.0 };
    [
        f(lw * cos * sx), f(lw * sin * sy), f(-lh * sin * sx), f(lh * cos * sy),
        f(l.x * 2.0), f(-l.y * 2.0), f(l.opacity.clamp(0.0, 1.0)), f(l.reveal),
        k.brightness, k.contrast, k.saturation, k.temperature,
        k.vignette, k.blur, k.rgb_split, k.grain,
        k.key_color[0], k.key_color[1], k.key_color[2], flag(k.key_on),
        k.key_tolerance, k.key_softness, k.corner, f(t.fract()),
        k.crop[0], k.crop[1], k.crop[2], k.crop[3],
        flag(k.flip_h), flag(k.flip_v), f(lw / lh), flag(pic.uv.is_some()),
        mask.x, mask.y, mask.w, mask.h,
        k.mask.map_or(0.0, |m| m.shape as u8 as f32 + 1.0), mask.turn.to_radians(), mask.feather, flag(mask.invert),
    ]
}
