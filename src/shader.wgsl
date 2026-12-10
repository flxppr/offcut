// Draws one layer: a textured quad with colour work, in premultiplied alpha.
struct Layer {
    axes: vec4f,      // where the quad's x and y edges point, in clip space
    place: vec4f,     // centre xy, opacity, reveal
    tone: vec4f,      // brightness, contrast, saturation, temperature
    fx: vec4f,        // vignette, blur, rgb split, grain
    key: vec4f,       // chroma key colour, on/off
    edge: vec4f,      // key tolerance, key softness, corner, time
    crop: vec4f,      // left, top, right, bottom
    shape: vec4f,     // flip x, flip y, width / height, 1 for NV12
    mask: vec4f,      // centre xy, size
    mask_how: vec4f,  // shape (0 for none), turn, feather, inverted
};
@group(0) @binding(0) var<uniform> L: Layer;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(0) @binding(3) var tex_uv: texture_2d<f32>;

struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f, @location(1) screen: f32 };

@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let uv = vec2f(f32(i & 1u), f32(i >> 1u));
    let q = uv - 0.5;
    let p = L.place.xy + L.axes.xy * q.x + L.axes.zw * q.y;
    var v: V;
    v.pos = vec4f(p, 0.0, 1.0);
    v.uv = uv;
    v.screen = p.x * 0.5 + 0.5;
    return v;
}

fn pick(uv: vec2f) -> vec4f {
    let c = textureSampleLevel(tex, samp, uv, 0.0);
    if L.shape.w < 0.5 { return c; }
    // NV12, BT.709, limited range.
    let y = (c.r * 255.0 - 16.0) / 219.0;
    let d = (textureSampleLevel(tex_uv, samp, uv, 0.0).rg * 255.0 - 128.0) / 224.0;
    let rgb = y + vec3f(1.5748 * d.y, -0.1873 * d.x - 0.4681 * d.y, 1.8556 * d.x);
    return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), 1.0);
}

fn grab(uv: vec2f) -> vec4f {
    let s = L.fx.z * 0.02;
    let c = pick(uv);
    if s == 0.0 { return c; }
    let r = pick(uv + vec2f(s, 0.0));
    let b = pick(uv - vec2f(s, 0.0));
    return vec4f(r.r, c.g, b.b, max(c.a, max(r.a, b.a)));
}

fn blurred(uv: vec2f) -> vec4f {
    if L.fx.y <= 0.0 { return grab(uv); }
    // Points on a sunflower spiral cover a disc evenly.
    var sum = vec4f(0.0);
    let n = 48;
    for (var i = 0; i < n; i++) {
        let r = sqrt((f32(i) + 0.5) / f32(n)) * L.fx.y * 0.05;
        let a = f32(i) * 2.399963;
        let c = grab(uv + vec2f(cos(a), sin(a) * L.shape.z) * r);
        sum += vec4f(c.rgb * c.a, c.a);
    }
    sum /= f32(n);
    return vec4f(sum.rgb / max(sum.a, 1e-4), sum.a);
}

fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.2126, 0.7152, 0.0722)); }
fn chroma(c: vec3f) -> vec2f { let y = luma(c); return vec2f(c.b - y, c.r - y); }

// A hash of the pixel and the time (PCG), from 0 to 1.
fn noise(p: vec2u, t: u32) -> f32 {
    var h = p.x + 8192u * p.y + 67108864u * t + t * 2654435761u;
    h = h * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    return f32((h >> 22u) ^ h) / 4294967295.0;
}

// How much of the picture the mask leaves at `uv`.
fn masked(uv: vec2f) -> f32 {
    let shape = L.mask_how.x;
    if shape < 0.5 { return 1.0; }
    let wide = vec2f(L.shape.z, 1.0);
    var d = (uv - 0.5 - L.mask.xy) * wide;
    let s = sin(-L.mask_how.y);
    let c = cos(-L.mask_how.y);
    d = vec2f(d.x * c - d.y * s, d.x * s + d.y * c);
    let half = max(L.mask.zw * wide * 0.5, vec2f(0.0001));
    var dist = d.y;
    if shape < 1.5 {
        dist = (length(d / half) - 1.0) * min(half.x, half.y);
    } else if shape < 2.5 {
        let e = abs(d) - half;
        dist = max(e.x, e.y);
    }
    let soft = L.mask_how.z * 0.5 + 0.001;
    let shown = 1.0 - smoothstep(-soft, soft, dist);
    return mix(shown, 1.0 - shown, L.mask_how.w);
}

fn shade(v: V) -> vec4f {
    var uv = v.uv;
    var alpha = 1.0;
    if v.screen > L.place.w { alpha = 0.0; }
    if uv.x < L.crop.x || uv.y < L.crop.y || uv.x > 1.0 - L.crop.z || uv.y > 1.0 - L.crop.w { alpha = 0.0; }
    if L.edge.z > 0.0 {
        // Distance to a rounded rectangle around what the crop leaves.
        let lo = L.crop.xy;
        let hi = 1.0 - L.crop.zw;
        let size = (hi - lo) * vec2f(L.shape.z, 1.0);
        let r = L.edge.z * 0.5 * min(size.x, size.y);
        let d = abs((uv - (lo + hi) * 0.5) * vec2f(L.shape.z, 1.0)) - size * 0.5 + r;
        let dist = length(max(d, vec2f(0.0))) - r;
        alpha *= 1.0 - smoothstep(-0.0015, 0.0015, dist);
    }
    alpha *= masked(uv);
    if L.shape.x > 0.5 { uv.x = 1.0 - uv.x; }
    if L.shape.y > 0.5 { uv.y = 1.0 - uv.y; }
    let c = blurred(uv);
    var rgb = c.rgb;
    alpha *= c.a;
    if L.key.w > 0.5 {
        let d = distance(chroma(rgb), chroma(L.key.rgb));
        alpha *= smoothstep(L.edge.x, L.edge.x + L.edge.y + 0.001, d);
    }
    rgb = (rgb - 0.5) * (1.0 + L.tone.y) + 0.5 + L.tone.x * 0.5;
    rgb += vec3f(0.12, 0.0, -0.12) * L.tone.w;
    rgb = mix(vec3f(luma(rgb)), rgb, 1.0 + L.tone.z);
    let q = v.uv - 0.5;
    rgb *= 1.0 - L.fx.x * smoothstep(0.25, 0.75, length(q));
    if L.fx.w > 0.0 {
        let n = noise(vec2u(v.pos.xy), u32(L.edge.w * 1000.0));
        rgb += (n - 0.5) * L.fx.w * 0.4;
    }
    alpha *= L.place.z;
    return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)) * alpha, alpha);
}

@fragment fn fs(v: V) -> @location(0) vec4f { return shade(v); }

// Multiply needs the paper to be white where the layer is clear.
@fragment fn fs_multiply(v: V) -> @location(0) vec4f {
    let c = shade(v);
    return vec4f(c.rgb + 1.0 - c.a, c.a);
}
