//! Puts the layers of one moment together on the GPU.
use crate::ffmpeg::{DecodeSpec, Decoder};
use crate::model::*;
use crate::presets;
use crate::text::{self, Fonts};
use eframe::wgpu;
use std::collections::HashMap;
use std::path::PathBuf;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
/// Not OpenGL: only having its driver loaded made about one exit in thirty crash.
pub const BACKENDS: wgpu::Backends = wgpu::Backends::PRIMARY;
/// How many numbers the shader gets for each layer.
const UNIFORMS: usize = 156;
/// How far apart they are kept for neighbouring layers. Graphics cards want a multiple of 256.
const STRIDE: u64 = 768;
/// How long before a cut the next clip starts loading.
const PREROLL: f64 = 0.8;

struct Picture {
    tex: wgpu::Texture,
    /// The colour half of an NV12 picture.
    uv: Option<wgpu::Texture>,
    w: u32,
    h: u32,
    bind: wgpu::BindGroup,
}

#[derive(Default)]
struct Slot {
    dec: Option<Decoder>,
    pic: Option<Picture>,
    /// What the picture was drawn from, when that was not a file.
    drawn: Option<(Source, u32, usize, (usize, usize))>,
    /// How many times its normal size it was drawn at.
    big: f64,
    used: bool,
}

impl Slot {
    /// How big the picture is at its normal size.
    fn size(&self) -> Option<(f64, f64)> {
        let big = if self.big > 0.0 { self.big } else { 1.0 };
        self.pic.as_ref().map(|p| (p.w as f64 / big, p.h as f64 / big))
    }
}

pub struct Compositor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// For the numbers, and for the pictures.
    numbers: wgpu::BindGroupLayout,
    layout: wgpu::BindGroupLayout,
    uniforms: Option<(wgpu::Buffer, wgpu::BindGroup)>,
    sampler: wgpu::Sampler,
    pipelines: Vec<wgpu::RenderPipeline>,
    slots: HashMap<u64, Slot>,
    fonts: Fonts,
    target: Option<wgpu::Texture>,
    /// A copy of what is drawn so far, for adjustment layers.
    behind: Option<Picture>,
    /// A tiny copy of the picture, for the blurred background.
    small: Option<Picture>,
    nv12: Option<Nv12>,
    /// Colour tables by file, with how many steps each has. Nothing for those that cannot be read.
    luts: HashMap<PathBuf, Option<(wgpu::Texture, usize)>>,
}

/// Part of the target to draw one moment of one project in, in pixels.
pub struct Cell<'a> {
    pub p: &'a Project,
    pub t: f64,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}
/// Something to draw: where its numbers are, and which picture it is.
struct Quad {
    at: u32,
    cell: usize,
    blend: Blend,
    of: Of,
    lut: Option<PathBuf>,
}
impl Quad {
    /// Whether the shader has to know what is behind it.
    fn needs_behind(&self) -> bool {
        matches!(self.of, Of::Behind) || self.blend as usize >= Blend::SIMPLE
    }
}
enum Of {
    Clip(u64),
    Behind,
    Small,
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
        let group = |entries: &[wgpu::BindGroupLayoutEntry]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
        let numbers = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: None };
        let numbers = group(&[entry(0, numbers)]);
        let layout = group(&[entry(0, picture), entry(1, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)), entry(2, picture)]);
        let layouts = [Some(&numbers), Some(&layout), Some(&layout)];
        let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &layouts, immediate_size: 0 });
        use wgpu::BlendFactor as F;
        use wgpu::BlendOperation as Op;
        let mixed = |src_factor, dst_factor, operation| wgpu::BlendComponent { src_factor, dst_factor, operation };
        let part = |src_factor, dst_factor| mixed(src_factor, dst_factor, Op::Add);
        let pipelines = Blend::ALL[..Blend::SIMPLE]
            .iter()
            .map(|b| {
                let color = match b {
                    Blend::Add => part(F::One, F::One),
                    Blend::Screen => part(F::One, F::OneMinusSrc),
                    Blend::Multiply => part(F::Dst, F::Zero),
                    Blend::Lighten => mixed(F::One, F::One, Op::Max),
                    Blend::Darken => mixed(F::One, F::One, Op::Min),
                    Blend::Subtract => mixed(F::One, F::One, Op::ReverseSubtract),
                    _ => part(F::One, F::OneMinusSrcAlpha),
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
                        entry_point: Some(if matches!(b, Blend::Multiply | Blend::Darken) { "fs_white" } else { "fs" }),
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
        Self {
            device,
            queue,
            numbers,
            layout,
            uniforms: None,
            sampler,
            pipelines,
            slots: HashMap::new(),
            fonts: Fonts::default(),
            target: None,
            behind: None,
            small: None,
            nv12: None,
            luts: HashMap::new(),
        }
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
        let k = h / self.target.as_ref().map_or(1080, |t| t.height()) as f64;
        let size = self.slots.get(&id).and_then(Slot::size);
        size.map_or((1.0, 1.0), |s| (s.0 * k, s.1 * k))
    }

    /// Draws the project at `t`. `wait` holds out for exact frames instead of showing what is there.
    /// Also says whether some picture is still on its way.
    pub fn render(&mut self, p: &Project, t: f64, w: u32, h: u32, wait: bool) -> (&wgpu::Texture, bool) {
        self.draw(&[Cell { p, t, x: 0, y: 0, w, h }], w, h, wait)
    }
    /// Draws many little projects next to each other.
    pub fn draw(&mut self, cells: &[Cell], w: u32, h: u32, wait: bool) -> (&wgpu::Texture, bool) {
        let mut loading = false;
        self.slots.values_mut().for_each(|s| s.used = false);
        // A little slack, so rounding never lands on the frame before.
        let layers: Vec<(usize, Layer)> = cells.iter().enumerate().flat_map(|(i, c)| c.p.layers(c.t + 1e-6).into_iter().map(move |l| (i, l))).collect();
        for (i, l) in &layers {
            loading |= self.load(cells[*i].p, l.clip, l.local, (l.typed, l.lit), cells[*i].w, cells[*i].h, wait);
        }
        if let ([c], false) = (cells, wait) {
            let soon = c.p.tracks.iter().filter(|tr| tr.kind == TrackKind::Video && !tr.hidden).flat_map(|tr| &tr.clips);
            for next in soon.filter(|n| n.start > c.t && n.start < c.t + PREROLL) {
                self.load(c.p, next, 0.0, (1.0, (0, 0)), w, h, false);
            }
        }
        self.slots.retain(|_, s| s.used);

        for (_, l) in &layers {
            if let Some(lut) = &l.look.lut
                && !self.luts.contains_key(&lut.path)
            {
                let made = crate::lut::load(&lut.path).ok().map(|(n, colors)| (table(&self.device, &self.queue, n, &colors), n));
                self.luts.insert(lut.path.clone(), made);
            }
        }

        use wgpu::TextureUsages as U;
        if self.target.as_ref().is_none_or(|x| x.width() != w || x.height() != h) {
            self.target = Some(texture(&self.device, w, h, FORMAT, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING | U::COPY_SRC));
        }
        let mut numbers: Vec<u8> = vec![];
        let mut add = |n: [f32; UNIFORMS]| {
            let at = numbers.len();
            numbers.extend(n.iter().flat_map(|f| f.to_le_bytes()));
            numbers.resize(at + STRIDE as usize, 0);
            at as u32
        };
        let luts = &self.luts;
        let lut = |n: &mut [f32; UNIFORMS], l: &Layer| {
            let lut = l.look.lut.as_ref()?;
            let (_, steps) = luts.get(&lut.path)?.as_ref()?;
            (n[147], n[151]) = (lut.amount, *steps as f32);
            Some(lut.path.clone())
        };
        // Where things that smear were a moment ago, and will be in a moment.
        let around = |c: &Cell, l: &Layer| {
            let by = l.clip.motion_blur as f64 / c.p.fps as f64;
            [-by, by].map(|by| c.p.layers(c.t + 1e-6 + by).into_iter().find(|x| x.clip.id == l.clip.id).map_or((l.x, l.y, l.scale, l.stretch, l.rotation), |x| (x.x, x.y, x.scale, x.stretch, x.rotation)))
        };
        let mut quads = vec![];
        // A blurred copy of the picture at the back, made tiny first so that it blurs well.
        let mut tiny = None;
        let back = layers.iter().find(|(_, l)| matches!(l.clip.source, Source::Media(_)) && self.slots.get(&l.clip.id).is_some_and(|s| s.pic.is_some()));
        if let ([c], Some((_, l))) = (cells, back)
            && c.p.background_blur
        {
            let pic = self.slots[&l.clip.id].pic.as_ref().unwrap();
            let (sw, sh) = (128, (128 * h / w).max(2));
            if self.small.as_ref().is_none_or(|s| s.w != sw || s.h != sh) {
                let tex = texture(&self.device, sw, sh, FORMAT, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING);
                self.small = Some(picture(&self.device, &self.layout, &self.sampler, tex, None));
            }
            let still = Layer { x: 0.0, y: 0.0, rotation: 0.0, stretch: 1.0, opacity: 1.0, reveal: (1.0, Reveal::Right), blur: 0.0, mosaic: 0.0, glitch: 0.0, ..l.clone() };
            let (cw, ch) = (w as f64, h as f64);
            let cover = (cw / pic.w as f64).max(ch / pic.h as f64);
            let first = Look { blur: 0.3, ..Default::default() };
            tiny = Some((l.clip.id, add(uniforms(&still, &first, (pic.w as f64 * cover, pic.h as f64 * cover), pic.uv.is_some(), cw, ch, c.t))));
            let dim = Look { blur: 1.0, brightness: -0.2, ..Default::default() };
            quads.push(Quad { at: add(uniforms(&still, &dim, (cw * 1.1, ch * 1.1), false, cw, ch, c.t)), cell: 0, blend: Blend::Normal, of: Of::Small, lut: None });
        }
        for (i, l) in &layers {
            let c = &cells[*i];
            let (cw, ch) = (c.w as f64, c.h as f64);
            if l.clip.source == Source::Adjust {
                let flat = Layer { x: 0.0, y: 0.0, rotation: 0.0, stretch: 1.0, ..l.clone() };
                let mut n = uniforms(&flat, &l.look, (cw, ch), false, cw, ch, c.t);
                n[75] = 0.0; // it cannot blend with itself
                let lut = lut(&mut n, l);
                quads.push(Quad { at: add(n), cell: *i, blend: Blend::Normal, of: Of::Behind, lut });
            } else if let Some((slot, pic)) = self.slots.get(&l.clip.id).and_then(|s| Some((s, s.pic.as_ref()?))) {
                let size = layer_size(l, c.p.media_of(l.clip), slot.size().unwrap(), cw, ch);
                let mut n = uniforms(l, &l.look, size, pic.uv.is_some(), cw, ch, c.t);
                if l.clip.motion_blur > 0.0 {
                    let poses = around(c, l).map(|(x, y, scale, stretch, rotation)| {
                        let l = Layer { x, y, scale, stretch, rotation, ..l.clone() };
                        pose(&l, layer_size(&l, c.p.media_of(l.clip), slot.size().unwrap(), cw, ch), cw, ch)
                    });
                    smear(&mut n, pose(l, size, cw, ch), poses);
                }
                let lut = lut(&mut n, l);
                quads.push(Quad { at: add(n), cell: *i, blend: l.look.blend, of: Of::Clip(l.clip.id), lut });
            }
        }
        if quads.iter().any(Quad::needs_behind) && self.behind.as_ref().is_none_or(|b| b.w != w || b.h != h) {
            let tex = texture(&self.device, w, h, FORMAT, U::COPY_DST | U::TEXTURE_BINDING);
            self.behind = Some(picture(&self.device, &self.layout, &self.sampler, tex, None));
        }
        if self.uniforms.as_ref().is_none_or(|u| u.0.size() < numbers.len() as u64) {
            let size = (numbers.len() as u64).next_power_of_two().max(STRIDE * 16);
            let usage = wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST;
            let buffer = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
            let one = wgpu::BufferBinding { buffer: &buffer, offset: 0, size: std::num::NonZero::new(UNIFORMS as u64 * 4) };
            let entries = &[wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(one) }];
            let bind = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.numbers, entries });
            self.uniforms = Some((buffer, bind));
        }
        let (buffer, bind) = self.uniforms.as_ref().unwrap();
        self.queue.write_buffer(buffer, 0, &numbers);

        let target = self.target.as_ref().unwrap();
        let view = target.create_view(&Default::default());
        let mut enc = self.device.create_command_encoder(&Default::default());
        let begin = |enc: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, load| {
            let ops = wgpu::Operations { load, store: wgpu::StoreOp::Store };
            let onto = wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops };
            enc.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(onto)], ..Default::default() }).forget_lifetime()
        };
        if let (Some((id, at)), Some(small)) = (tiny, &self.small) {
            let mut pass = begin(&mut enc, &small.tex.create_view(&Default::default()), wgpu::LoadOp::Clear(wgpu::Color::BLACK));
            pass.set_pipeline(&self.pipelines[0]);
            pass.set_bind_group(0, bind, &[at]);
            pass.set_bind_group(1, &self.slots[&id].pic.as_ref().unwrap().bind, &[]);
            pass.set_bind_group(2, &self.slots[&id].pic.as_ref().unwrap().bind, &[]);
            pass.draw(0..4, 0..1);
        }
        let [r, g, b] = cells.first().map_or([0; 3], |c| c.p.background).map(|v| v as f64 / 255.0);
        let mut pass = Some(begin(&mut enc, &view, wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 })));
        for q in &quads {
            if q.needs_behind() {
                // A pass cannot read what it is drawing, so it gets a copy.
                drop(pass.take());
                let copy = self.behind.as_ref().unwrap();
                enc.copy_texture_to_texture(target.as_image_copy(), copy.tex.as_image_copy(), target.size());
                pass = Some(begin(&mut enc, &view, wgpu::LoadOp::Load));
            }
            let pic = match q.of {
                Of::Clip(id) => self.slots[&id].pic.as_ref(),
                Of::Small => self.small.as_ref(),
                Of::Behind => self.behind.as_ref(),
            };
            let (pass, pic, c) = (pass.as_mut().unwrap(), pic.unwrap(), &cells[q.cell]);
            pass.set_viewport(c.x as f32, c.y as f32, c.w as f32, c.h as f32, 0.0, 1.0);
            pass.set_pipeline(self.pipelines.get(q.blend as usize).unwrap_or(&self.pipelines[0]));
            pass.set_bind_group(0, bind, &[q.at]);
            pass.set_bind_group(1, &pic.bind, &[]);
            let under = if q.needs_behind() { self.behind.as_ref().unwrap() } else { pic };
            match q.lut.as_ref().and_then(|l| self.luts[l].as_ref()) {
                Some((table, _)) => pass.set_bind_group(2, &bound(&self.device, &self.layout, &self.sampler, &under.tex, table), &[]),
                None => pass.set_bind_group(2, &under.bind, &[]),
            }
            pass.draw(0..4, 0..1);
        }
        drop(pass);
        self.queue.submit([enc.finish()]);
        (self.target.as_ref().unwrap(), loading)
    }

    /// Gets a clip's picture for `local` seconds in onto the GPU. True while it is not there yet.
    #[allow(clippy::too_many_arguments)]
    fn load(&mut self, p: &Project, clip: &Clip, local: f64, (typed, lit): (f64, (usize, usize)), w: u32, h: u32, wait: bool) -> bool {
        let slot = self.slots.entry(clip.id).or_default();
        slot.used = true;
        let Source::Media(id) = &clip.source else {
            let big = biggest(clip, h as f64);
            let px = (h as f64 / 1080.0 * big) as f32;
            let letters = match &clip.source {
                Source::Adjust => return false,
                Source::Text(t) if typed < 1.0 => (t.content.chars().count() as f64 * typed) as usize,
                _ => usize::MAX,
            };
            let key = (clip.source.clone(), (px * 1000.0) as u32, letters, lit);
            if slot.drawn.as_ref() != Some(&key) {
                let pic = match &clip.source {
                    Source::Text(t) => self.fonts.draw(t, px, letters, lit),
                    Source::Sticker(s) => text::emoji(s, px * 1080.0 * STICKER as f32),
                    Source::Fill(f) => Some(shaded(f)),
                    Source::Sample(n) => Some(presets::sample(*n)),
                    Source::Media(_) | Source::Adjust => None,
                };
                let old = slot.pic.take();
                slot.pic = pic.map(|(tw, th, data)| upload(&self.device, &self.queue, &self.layout, &self.sampler, old, tw, th, false, &data));
                (slot.drawn, slot.big) = (Some(key), big);
            }
            return false;
        };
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
            let plane = |w, h, format| texture(&self.device, w, h, format, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC);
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

fn texture(device: &wgpu::Device, w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

/// A colour table as a picture: a row of squares, each with more blue than the one before.
fn table(device: &wgpu::Device, queue: &wgpu::Queue, n: usize, colors: &[[f32; 3]]) -> wgpu::Texture {
    let tex = texture(device, (n * n) as u32, n as u32, FORMAT, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
    let mut data = vec![255u8; n * n * n * 4];
    for (i, c) in colors.iter().enumerate() {
        let (r, g, b) = (i % n, i / n % n, i / n / n);
        let to = (g * n * n + b * n + r) * 4;
        data[to..to + 3].copy_from_slice(&c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
    }
    let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some((n * n * 4) as u32), rows_per_image: None };
    queue.write_texture(tex.as_image_copy(), &data, layout, tex.size());
    tex
}

fn picture(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, tex: wgpu::Texture, uv: Option<wgpu::Texture>) -> Picture {
    let bind = bound(device, layout, sampler, &tex, uv.as_ref().unwrap_or(&tex));
    Picture { w: tex.width(), h: tex.height(), tex, uv, bind }
}
fn bound(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, one: &wgpu::Texture, two: &wgpu::Texture) -> wgpu::BindGroup {
    let view = |t: &wgpu::Texture| t.create_view(&Default::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view(one)) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&view(two)) },
        ],
    })
}

/// How high a sticker is, as a share of the canvas.
const STICKER: f64 = 0.25;
/// How high a shape is.
const SHAPE: f64 = 0.4;

/// The largest a drawn clip ever gets on a canvas `h` high, which is the size it is drawn at.
fn biggest(c: &Clip, h: f64) -> f64 {
    let most = c.scale.keys.iter().map(|k| k.v).fold(c.scale.base, f64::max).clamp(0.1, 4.0);
    match &c.source {
        // Huge letters are drawn smaller and blown up.
        Source::Text(t) => most.min(text::LARGEST as f64 * 1080.0 / (t.size as f64 * h)),
        _ => most,
    }
}

/// A colour patch as a picture, one pixel wide.
fn shaded(f: &Fill) -> (u32, u32, Vec<u8>) {
    let step = |i: u32| std::array::from_fn::<u8, 4, _>(|k| ((f.top[k] as u32 * (63 - i) + f.bottom[k] as u32 * i) / 63) as u8);
    (1, 64, (0..64).flat_map(step).collect())
}

/// Puts pixels on the graphics card, into the old picture when it has the right shape.
#[allow(clippy::too_many_arguments)]
fn upload(device: &wgpu::Device, queue: &wgpu::Queue, layout: &wgpu::BindGroupLayout, sampler: &wgpu::Sampler, old: Option<Picture>, w: u32, h: u32, nv12: bool, data: &[u8]) -> Picture {
    let pic = old.filter(|p| p.w == w && p.h == h && p.uv.is_some() == nv12).unwrap_or_else(|| {
        let plane = |w, h, format| texture(device, w, h, format, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        let tex = plane(w, h, if nv12 { wgpu::TextureFormat::R8Unorm } else { FORMAT });
        let uv = nv12.then(|| plane(w / 2, h / 2, wgpu::TextureFormat::Rg8Unorm));
        picture(device, layout, sampler, tex, uv)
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
    match (&l.clip.source, media) {
        (_, Some(m)) => {
            let fit = (w / m.width as f64).min(h / m.height as f64) * l.scale;
            (m.width as f64 * fit, m.height as f64 * fit)
        }
        (Source::Sticker(_), _) => (h * STICKER * l.scale * pic.0 / pic.1, h * STICKER * l.scale),
        (Source::Fill(Fill { aspect: Some(a), .. }), _) => {
            let tall = h * SHAPE * l.scale / (*a as f64).max(1.0);
            (tall * *a as f64, tall)
        }
        (Source::Text(_), _) => (pic.0 * l.scale, pic.1 * l.scale),
        _ => (w * l.scale, h * l.scale),
    }
}

/// Where a layer is, in pixels from the middle: how its sides lie, as two columns, and its middle.
type Pose = ([f64; 4], [f64; 2]);
fn pose(l: &Layer, size: (f64, f64), cw: f64, ch: f64) -> Pose {
    let (sin, cos) = l.rotation.to_radians().sin_cos();
    let (w, h) = (size.0 * l.stretch, size.1);
    ([w * cos, w * sin, -h * sin, h * cos], [l.x * cw, l.y * ch])
}

/// Tells the shader where each spot of a layer was and will be, so that it can draw everything in between.
fn smear(out: &mut [f32; UNIFORMS], now: Pose, around: [Pose; 2]) {
    let solve = |[a, b, c, d]: [f64; 4], (x, y): (f64, f64)| {
        let k = a * d - b * c;
        let k = if k.abs() < 1e-9 { 1e-9 } else { k };
        ((d * x - c * y) / k, (a * y - b * x) / k)
    };
    let mut most = 0.5f64;
    for (i, then) in around.into_iter().enumerate() {
        let one = solve(then.0, (now.0[0], now.0[1]));
        let two = solve(then.0, (now.0[2], now.0[3]));
        let off = solve(then.0, (now.1[0] - then.1[0], now.1[1] - then.1[1]));
        out[132 + i * 4..136 + i * 4].copy_from_slice(&[one.0 as f32, one.1 as f32, two.0 as f32, two.1 as f32]);
        out[140 + i * 2..142 + i * 2].copy_from_slice(&[off.0 as f32, off.1 as f32]);
        // The quad has to reach wherever the layer was.
        for (x, y) in [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)] {
            let at = |k: usize| then.0[k] * x + then.0[k + 2] * y + then.1[k] - now.1[k];
            let q = solve(now.0, (at(0), at(1)));
            most = most.max(q.0.abs()).max(q.1.abs());
        }
    }
    out[79] = (most * 2.0).min(4.0) as f32;
}

/// What a place on the colour wheel adds to red, green and blue, without making anything brighter.
pub fn wheel_color(x: f32, y: f32) -> [f32; 3] {
    let (far, turn) = (x.hypot(y).min(1.0), y.atan2(x) / std::f32::consts::TAU);
    let c = [0.0, 2.0, 1.0].map(|k: f32| (((turn + k / 3.0).rem_euclid(1.0) * 6.0 - 3.0).abs() - 1.0).clamp(0.0, 1.0));
    let grey = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    c.map(|v| (v - grey) * far)
}

/// `size` is the layer's size in pixels on a `cw` x `ch` canvas.
fn uniforms(l: &Layer, k: &Look, size: (f64, f64), nv12: bool, cw: f64, ch: f64, t: f64) -> [f32; UNIFORMS] {
    let (lw, lh) = (size.0 * l.stretch, size.1);
    let (sin, cos) = l.rotation.to_radians().sin_cos();
    // Pixels have y down, clip space has y up.
    let (sx, sy) = (2.0 / cw, -2.0 / ch);
    let mask = k.mask.unwrap_or(Mask { shape: MaskShape::Circle, x: 0.0, y: 0.0, w: 1.0, h: 1.0, turn: 0.0, feather: 0.0, invert: false });
    let f = |v: f64| v as f32;
    let flag = |b: bool| if b { 1.0 } else { 0.0 };
    let filter = k.filter.as_ref().and_then(|x| Some((presets::FILTERS.iter().find(|p| p.0 == x.name)?.1, x.amount)));
    let (g, amount) = filter.unwrap_or(([0.0; 11], 0.0));
    let mut out = [0.0; UNIFORMS];
    out[..64].copy_from_slice(&[
        f(lw * cos * sx), f(lw * sin * sy), f(-lh * sin * sx), f(lh * cos * sy),
        f(l.x * 2.0), f(-l.y * 2.0), f(l.opacity.clamp(0.0, 1.0)), f(l.reveal.0),
        k.brightness, k.contrast, k.saturation, k.temperature,
        k.vignette, k.blur + f(l.blur), k.rgb_split, k.grain,
        k.key_color[0], k.key_color[1], k.key_color[2], flag(k.key_on),
        k.key_tolerance, k.key_softness, k.corner, f(t.fract()),
        k.crop[0], k.crop[1], k.crop[2], k.crop[3],
        flag(k.flip_h), flag(k.flip_v), f(size.0 / size.1), flag(nv12),
        mask.x, mask.y, mask.w, mask.h,
        k.mask.map_or(0.0, |m| m.shape as u8 as f32 + 1.0), mask.turn.to_radians(), mask.feather, flag(mask.invert),
        k.tint, k.hue, k.highlights, k.shadows,
        k.sharpen, k.fade, f(l.flash), f(l.local),
        l.reveal.1 as u8 as f32, f(l.mosaic), f(l.glitch), f(cw / ch),
        g[0], g[1], g[2], g[3],
        g[4], g[5], g[6], g[10],
        g[7], g[8], g[9], amount,
    ]);
    for (e, to) in k.effects.iter().zip(out[64..80].as_chunks_mut::<4>().0) {
        to[..3].copy_from_slice(&[e.kind as u8 as f32 + 1.0, e.amount, f(l.local) * e.speed]);
    }
    for (hue, to) in k.hsl.iter().zip(out[80..112].as_chunks_mut::<4>().0) {
        to[..3].copy_from_slice(hue);
    }
    for (i, c) in k.curves.iter().enumerate() {
        out[112 + i * 4..116 + i * 4].copy_from_slice(&c[..4]);
        out[128 + i] = c[4];
    }
    out[75] = if k.blend as usize >= Blend::SIMPLE { k.blend as u8 as f32 } else { 0.0 };
    for (i, [x, y, light]) in k.wheels.into_iter().enumerate() {
        out[144 + i * 4..147 + i * 4].copy_from_slice(&wheel_color(x, y).map(|v| (v + light) * 0.4));
    }
    out[71] = flag(k.curves.as_flattened().iter().any(|v| *v != 0.0));
    out[67] = flag(k.hsl.as_flattened().iter().any(|v| *v != 0.0));
    out
}
