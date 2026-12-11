// Draws one layer: a textured quad with colour work, in premultiplied alpha.
struct Layer {
    axes: vec4f,      // where the quad's x and y edges point, in clip space
    place: vec4f,     // centre xy, opacity, how much is revealed
    tone: vec4f,      // brightness, contrast, saturation, temperature
    fx: vec4f,        // vignette, blur, rgb split, grain
    key: vec4f,       // chroma key colour, on/off
    edge: vec4f,      // key tolerance, key softness, corner, time for the grain
    crop: vec4f,      // left, top, right, bottom
    shape: vec4f,     // flip x, flip y, width / height, 1 for NV12
    mask: vec4f,      // centre xy, size
    mask_how: vec4f,  // shape (0 for none), turn, feather, inverted
    tone2: vec4f,     // tint, hue, highlights, shadows
    tone3: vec4f,     // sharpen, fade, flash, seconds since the clip started
    how: vec4f,       // reveal shape, mosaic, glitch, canvas width / height
    filt_a: vec4f,    // filter: contrast, saturation, temperature, tint
    filt_b: vec4f,    // filter: shadow colour, fade
    filt_c: vec4f,    // filter: highlight colour, amount
    list: array<vec4f, 4>, // effects: kind (0 for none), amount, seconds. The first w is 1 when hsl has something in it, the second when the curves do, the third is which blend to do here, the fourth is how large the quad is when it smears
    hsl: array<vec4f, 8>,  // hue, saturation, brightness of one range of colours each
    curves: array<vec4f, 4>, // how far the curves for everything, red, green and blue are lifted at 0, 1/4, 1/2, 3/4
    ends: vec4f,           // and at 1
    was: vec4f,            // motion blur: turns a place on the layer into its place there a moment ago
    will: vec4f,           // and in a moment
    off: vec4f,            // and what to add to each
    wheels: array<vec4f, 3>, // what to add to the dark, middle and bright parts. The first w is how much of the colour table to use, the second how many steps it has
};
@group(0) @binding(0) var<uniform> L: Layer;
@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var samp: sampler;
@group(1) @binding(2) var tex_uv: texture_2d<f32>;
// What is behind the layer, for blending, and a colour table.
@group(2) @binding(0) var under: texture_2d<f32>;
@group(2) @binding(2) var lut: texture_2d<f32>;

struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f, @location(1) screen: vec2f };

@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let q = (vec2f(f32(i & 1u), f32(i >> 1u)) - 0.5) * max(L.list[3].w, 1.0);
    let uv = q + 0.5;
    let p = L.place.xy + L.axes.xy * q.x + L.axes.zw * q.y;
    var v: V;
    v.pos = vec4f(p, 0.0, 1.0);
    v.uv = uv;
    v.screen = vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return v;
}

const TAU = 6.2831853;

// Set by the effects before the picture is read.
var<private> split: f32;
var<private> soft: f32;
var<private> rush: f32;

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
    let c = pick(uv);
    if split == 0.0 { return c; }
    let r = pick(uv + vec2f(split, 0.0));
    let b = pick(uv - vec2f(split, 0.0));
    return vec4f(r.r, c.g, b.b, max(c.a, max(r.a, b.a)));
}

fn blurred(uv: vec2f) -> vec4f {
    if soft <= 0.0 && rush <= 0.0 { return grab(uv); }
    // Points on a sunflower spiral cover a disc evenly. A rush goes towards the middle instead.
    var sum = vec4f(0.0);
    let n = 48;
    for (var i = 0; i < n; i++) {
        let k = (f32(i) + 0.5) / f32(n);
        let r = sqrt(k) * soft * 0.05;
        let a = f32(i) * 2.399963;
        let at = uv + vec2f(cos(a), sin(a) * L.shape.z) * r;
        let c = grab(at - (at - 0.5) * k * rush * 0.35);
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
fn chance(x: f32, y: f32) -> f32 {
    return noise(vec2u(vec2i(i32(floor(x)) + 4096, i32(floor(y)) + 4096)), 7u);
}
// Changes smoothly from one random value to the next, from -1 to 1.
fn wander(x: f32) -> f32 {
    let f = fract(x);
    return mix(chance(x, 3.0), chance(x + 1.0, 3.0), f * f * (3.0 - 2.0 * f)) * 2.0 - 1.0;
}

// Soft random patches.
fn cloud(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let top = mix(chance(i.x, i.y), chance(i.x + 1.0, i.y), u.x);
    return mix(top, mix(chance(i.x, i.y + 1.0), chance(i.x + 1.0, i.y + 1.0), u.x), u.y);
}

fn turned(d: vec2f, a: f32) -> vec2f {
    return vec2f(d.x * cos(a) - d.y * sin(a), d.x * sin(a) + d.y * cos(a));
}

// Pushes whole strips of the picture sideways.
fn torn(uv: vec2f, a: f32, t: f32) -> vec2f {
    let beat = floor(t * 14.0);
    let strip = floor(uv.y * (6.0 + 18.0 * chance(beat, 9.0)));
    let hit = step(1.0 - 0.45 * a, chance(strip, beat));
    return vec2f(uv.x + (chance(strip + 31.0, beat) - 0.5) * 0.35 * a * hit, uv.y);
}

fn squares(uv: vec2f, a: f32) -> vec2f {
    let across = mix(160.0, 14.0, sqrt(clamp(a, 0.0, 1.0)));
    let grid = vec2f(across, max(across / L.shape.z, 1.0));
    return (floor(uv * grid) + 0.5) / grid;
}

// How far outside a heart that is one high, and a star with points that are one long. Less than zero inside.
fn heart(at: vec2f) -> f32 {
    let p = vec2f(abs(at.x), at.y);
    if p.x + p.y > 1.0 { return length(p - vec2f(0.25, 0.75)) - 0.35355; }
    let a = p - vec2f(0.0, 1.0);
    let b = p - 0.5 * max(p.x + p.y, 0.0);
    return sqrt(min(dot(a, a), dot(b, b))) * sign(p.x - p.y);
}
fn star(at: vec2f) -> f32 {
    let one = vec2f(0.809017, -0.587785);
    let two = vec2f(-one.x, one.y);
    var p = vec2f(abs(at.x), at.y);
    p -= 2.0 * max(dot(one, p), 0.0) * one;
    p -= 2.0 * max(dot(two, p), 0.0) * two;
    p = vec2f(abs(p.x), p.y - 1.0);
    let ba = 0.45 * vec2f(-one.y, one.x) - vec2f(0.0, 1.0);
    let h = clamp(dot(p, ba) / dot(ba, ba), 0.0, 1.0);
    return length(p - ba * h) * sign(p.y * ba.x - p.x * ba.y);
}

// How much of the picture the mask leaves at `uv`.
fn masked(uv: vec2f) -> f32 {
    let shape = L.mask_how.x;
    if shape < 0.5 { return 1.0; }
    let wide = vec2f(L.shape.z, 1.0);
    let d = turned((uv - 0.5 - L.mask.xy) * wide, -L.mask_how.y);
    let half = max(L.mask.zw * wide * 0.5, vec2f(0.0001));
    var dist = d.y;
    if shape < 1.5 {
        dist = (length(d / half) - 1.0) * min(half.x, half.y);
    } else if shape < 2.5 {
        let e = abs(d) - half;
        dist = max(e.x, e.y);
    } else if shape > 5.5 {
        dist = star(vec2f(d.x, -d.y) / half) * min(half.x, half.y);
    } else if shape > 4.5 {
        dist = heart(vec2f(d.x * 0.6, -d.y * 0.58) / half + vec2f(0.0, 0.52)) * min(half.x, half.y);
    } else if shape > 3.5 {
        dist = abs(d.y) - half.y;
    }
    let edge = L.mask_how.z * 0.5 + 0.001;
    let shown = 1.0 - smoothstep(-edge, edge, dist);
    return mix(shown, 1.0 - shown, L.mask_how.w);
}

// How much of the canvas has been uncovered at `s`.
fn revealed(s: vec2f) -> f32 {
    let a = L.place.w;
    if a >= 1.0 { return 1.0; }
    let d = s - 0.5;
    var x = s.x;
    switch u32(L.how.x) {
        case 1u: { x = 1.0 - s.y; }
        case 2u: { x = (s.x + s.y) * 0.5; }
        case 3u: { let wide = vec2f(L.how.w, 1.0); x = length(d * wide) / (0.5 * length(wide)); }
        case 4u: { x = fract(atan2(d.x, -d.y) / TAU + 1.0); }
        case 5u: { x = fract(s.x * 8.0); }
        case 6u: { x = abs(d.x) * 2.0; }
        case 7u: { x = 1.0 - s.x; }
        case 8u: { x = s.y; }
        case 9u: { x = abs(d.x) + abs(d.y); }
        case 10u: { x = fract(s.y * 6.0); }
        case 11u: {
            let at = s * vec2f(8.0, 8.0 / L.how.w);
            let odd = (i32(floor(at.x)) + i32(floor(at.y))) & 1;
            x = (fract(at.x) + f32(odd)) * 0.5;
        }
        case 12u: {
            let at = s * vec2f(L.how.w, 1.0);
            x = 0.04 + 0.92 * clamp(cloud(at * 7.0) * 0.6 + cloud(at * 19.0) * 0.4, 0.0, 1.0);
        }
        case 13u: { x = (heart(vec2f(d.x * L.how.w, 0.5 - d.y)) + 0.4) / 1.5; }
        case 14u: { x = (star(vec2f(d.x * L.how.w, -d.y) * 2.5) + 0.5) / 2.8; }
        case 15u: { x = abs(atan2(d.x, -d.y)) / TAU * 2.0; }
        case 16u: { x = (s.x + 0.08 * abs(fract(s.y * 6.0) * 2.0 - 1.0)) / 1.08; }
        default: {}
    }
    return 1.0 - smoothstep(a - 0.004, a + 0.004, x);
}

// Where to read the picture, after everything that bends it.
fn bent(start: vec2f) -> vec2f {
    var uv = start;
    let wide = vec2f(L.shape.z, 1.0);
    split = L.fx.z * 0.02;
    soft = L.fx.y;
    rush = 0.0;
    if L.how.y > 0.0 { uv = squares(uv, L.how.y); }
    if L.how.z > 0.0 {
        uv = torn(uv, L.how.z, L.tone3.w);
        split += 0.02 * L.how.z;
    }
    for (var i = 0; i < 4; i++) {
        let a = L.list[i].y;
        let t = L.list[i].z;
        let d = (uv - 0.5) * wide;
        let r = length(d);
        switch u32(L.list[i].x) {
            case 1u: {
                uv = (uv - 0.5) / (1.0 + a * 0.1) + 0.5 + vec2f(wander(t * 9.0), wander(t * 9.0 + 50.0)) * a * 0.04;
            }
            case 2u: { uv = (uv - 0.5) / (1.0 + a * 0.35 * exp(-4.0 * fract(t * 2.0))) + 0.5; }
            case 3u: { uv.x += sin(uv.y * 18.0 + t * 4.0) * a * 0.03; }
            case 4u: { uv += d / max(r, 0.001) * sin(r * 40.0 - t * 8.0) * a * 0.02; }
            case 5u: { uv = turned(d, a * 4.0 * sin(t) * smoothstep(0.7, 0.0, r)) / wide + 0.5; }
            case 6u: { uv = d * mix(1.0, 0.45 + r * r * 0.9, a) / wide + 0.5; }
            case 7u: { uv.x = min(uv.x, 1.0 - uv.x) + 0.25 * (1.0 - a); }
            case 8u: {
                let part = TAU / 6.0;
                let angle = abs(fract(atan2(d.y, d.x) / part + 0.5) - 0.5) * part + t * 0.4;
                let at = vec2f(cos(angle), sin(angle)) * r / wide * (0.6 + a * 0.8) + 0.5;
                uv = 1.0 - abs(fract(at * 0.5) * 2.0 - 1.0);
            }
            case 9u: { uv = fract(uv * (1.0 + round(a * 2.0))); }
            case 10u: { uv = squares(uv, a); }
            case 11u: {
                let on = a * step(0.35, chance(t * 5.0, 2.0));
                uv = torn(uv, on, t);
                split += on * 0.015;
            }
            case 12u: {
                let line = floor(uv.y * 240.0);
                uv.x += (chance(line, t * 24.0) - 0.5) * 0.008 * a;
                let band = smoothstep(0.06, 0.0, abs(uv.y - fract(t * 0.23)));
                uv.x += band * (chance(line, t * 30.0 + 5.0) - 0.5) * 0.12 * a;
                split += 0.006 * a;
            }
            case 13u: { uv.y = fract(uv.y + t * a); }
            case 14u: { split += a * 0.03 * (0.6 + 0.4 * sin(t * 5.0)); }
            case 15u: { rush += a * (0.6 + 0.4 * sin(t * 3.0)); }
            case 34u: { soft += a * 1.4 * smoothstep(0.1, 0.5, abs(uv.y - 0.5)); }
            case 35u: { soft += a * 1.4 * smoothstep(0.15, 0.75, r); }
            case 36u: { soft += a * 1.4 * (0.5 + 0.5 * cos(t * 2.0)); }
            case 37u: { uv = turned(d / (1.0 + a * 0.3), a * 0.14 * sin(t * 3.0)) / wide + 0.5; }
            case 38u: { uv.y = fract(uv.y * 3.0) / 3.0 + 0.333; }
            default: {}
        }
    }
    return uv;
}

// How different the picture is from its neighbours.
fn outline(uv: vec2f) -> f32 {
    let o = vec2f(1.0 / L.shape.z, 1.0) * 0.003;
    let x = luma(pick(uv + vec2f(o.x, 0.0)).rgb) - luma(pick(uv - vec2f(o.x, 0.0)).rgb);
    let y = luma(pick(uv + vec2f(0.0, o.y)).rgb) - luma(pick(uv - vec2f(0.0, o.y)).rgb);
    return length(vec2f(x, y));
}

fn bloom(uv: vec2f) -> vec3f {
    var sum = vec3f(0.0);
    for (var i = 0; i < 32; i++) {
        let a = f32(i) * 2.399963;
        let r = sqrt((f32(i) + 0.5) / 32.0) * 0.06;
        sum += max(pick(uv + vec2f(cos(a) / L.shape.z, sin(a)) * r).rgb - 0.35, vec3f(0.0));
    }
    return sum / 32.0;
}

fn flakes(uv: vec2f, t: f32, fall: f32, sway: f32, size: f32) -> f32 {
    var sum = 0.0;
    for (var k = 0; k < 3; k++) {
        let z = 7.0 + f32(k) * 6.0;
        var p = uv * vec2f(L.shape.z, 1.0) * z;
        p.y -= t * fall * (2.0 + f32(k));
        p.x += sin(t + p.y * 0.6) * sway + f32(k) * 17.0;
        let cell = floor(p);
        let spot = vec2f(chance(cell.x, cell.y), chance(cell.x + 91.0, cell.y));
        sum += smoothstep(size, size * 0.3, length(fract(p) - 0.2 - spot * 0.6));
    }
    return sum;
}

// Little things that rise. Gives which one is at `uv`, and where in it that is, from -1 to 1.
struct Bit { seed: f32, at: vec2f };
fn rising(uv: vec2f, t: f32, across: f32, k: f32) -> Bit {
    var p = uv * vec2f(L.shape.z, 1.0) * across;
    p.y += t * (0.8 + 0.5 * k) + chance(floor(p.x), 70.0 + k) * 9.0;
    let cell = floor(p) + vec2f(k * 37.0, 0.0);
    let seed = chance(cell.x, cell.y);
    let spot = vec2f(0.3 + 0.4 * chance(cell.x, cell.y + 40.0) + 0.08 * sin(t * 3.0 + seed * 20.0), 0.3 + 0.4 * chance(cell.x + 55.0, cell.y));
    return Bit(seed, (fract(p) - spot) / (0.1 + 0.16 * chance(cell.x, cell.y + 80.0)));
}

fn hue_turned(c: vec3f, a: f32) -> vec3f {
    // Around the grey axis.
    let k = vec3f(0.57735);
    return c * cos(a) + cross(k, c) * sin(a) + k * dot(k, c) * (1.0 - cos(a));
}
fn rainbow(x: f32) -> vec3f { return 0.5 + 0.5 * cos(TAU * (x + vec3f(0.0, 0.33, 0.67))); }

// What the effects do to the colours. `uv` is on the layer, `at` is where the picture was read.
fn touched(start: vec3f, uv: vec2f, at: vec2f) -> vec3f {
    var c = start;
    let wide = vec2f(L.shape.z, 1.0);
    for (var i = 0; i < 4; i++) {
        let a = L.list[i].y;
        let t = L.list[i].z;
        switch u32(L.list[i].x) {
            case 12u: {
                c = mix(vec3f(luma(c)), c, 1.0 - 0.3 * a);
                c += (chance(uv.x * 400.0, uv.y * 240.0 + floor(t * 24.0) * 17.0) - 0.5) * 0.18 * a;
                c *= 1.0 - 0.18 * a * step(0.5, fract(uv.y * 240.0));
            }
            case 16u: { c += bloom(at) * a * 2.2; }
            case 17u: { c = mix(c, rainbow(uv.x * 0.6 + uv.y * 0.4 + t * 0.3) * min(outline(at) * 5.0, 1.5), a); }
            case 18u: { c = mix(c, vec3f(1.0 - smoothstep(0.04, 0.3, outline(at))) * (0.85 + 0.15 * luma(c)), a); }
            case 19u: { c = mix(c, 1.0 - c, a); }
            case 20u: { let n = mix(12.0, 2.5, a); c = floor(c * n + 0.5) / n; }
            case 21u: {
                let g = turned(uv * wide, 0.5) * 70.0;
                let ink = step(length(fract(g) - 0.5), sqrt(1.0 - clamp(luma(c), 0.0, 1.0)) * 0.68);
                c = mix(c, mix(c * 0.4 + 0.6, c * 0.55, ink), a);
            }
            case 22u: {
                c *= 1.0 - 0.4 * a * (0.5 + 0.5 * sin(uv.y * 1300.0));
                c *= 1.0 + 0.25 * a * cos(TAU * (uv.x * 320.0 + vec3f(0.0, 0.33, 0.67)));
                c *= 1.0 - 0.06 * a * sin(t * 50.0);
            }
            case 23u: {
                let beat = floor(t * 14.0);
                c = mix(c, luma(c) * vec3f(1.08, 0.98, 0.8), 0.7 * a);
                c *= 1.0 - 0.18 * a * chance(beat, 1.0);
                c += 0.3 * a * step(abs(uv.x - chance(beat, 4.0)), 0.0012) * step(0.4, chance(beat, 5.0));
                c -= 0.6 * a * step(0.9975, chance(uv.x * 130.0 * L.shape.z, uv.y * 130.0 + beat * 13.0));
            }
            case 24u: {
                let one = vec2f(0.5 + 0.6 * sin(t * 0.7), 0.1 + 0.2 * cos(t * 0.9));
                let two = vec2f(0.9 + 0.2 * cos(t * 0.5), 0.6 + 0.4 * sin(t * 0.6));
                let light = vec3f(1.0, 0.45, 0.12) * smoothstep(0.75, 0.0, distance(uv, one))
                    + vec3f(1.0, 0.15, 0.35) * smoothstep(0.6, 0.0, distance(uv, two)) * 0.8;
                c = 1.0 - (1.0 - c) * (1.0 - clamp(light * a, vec3f(0.0), vec3f(1.0)));
            }
            case 25u: { c = mix(c, vec3f(1.0), a * exp(-6.0 * fract(t * 2.0))); }
            case 26u: { c = mix(c, hue_turned(c, t * 2.0), a); }
            case 27u: {
                let grain = chance(uv.x * 500.0, uv.y * 300.0 + floor(t * 24.0) * 11.0) * 0.2;
                let ring = smoothstep(0.75, 0.35, length((uv - 0.5) * wide * 0.8));
                c = mix(c, vec3f(0.1, 1.0, 0.2) * (luma(c) * 1.3 + grain) * ring, a);
            }
            case 28u: {
                let l = clamp(luma(c), 0.0, 1.0);
                let hot = clamp(vec3f(l * 3.0 - 0.8, abs(l - 0.5) * -2.4 + 1.2, 0.9 - l * 2.0 + max(l - 0.8, 0.0) * 6.0), vec3f(0.0), vec3f(1.0));
                c = mix(c, hot, a);
            }
            case 29u: { c += min(flakes(uv, t, 1.0, 0.4, 0.16), 1.0) * a; }
            case 30u: {
                var p = vec2f(uv.x * L.shape.z * 45.0 + uv.y * 5.0, uv.y * 3.0);
                p.y -= t * 5.0 + chance(p.x, 8.0) * 40.0;
                c = mix(c, vec3f(0.8, 0.88, 1.0), step(0.75, chance(p.x, p.y)) * smoothstep(0.35, 0.0, abs(fract(p.x) - 0.5)) * 0.5 * a);
                c *= 1.0 - 0.15 * a;
            }
            case 31u: {
                let g = uv * wide * 9.0;
                let cell = floor(g);
                let spot = fract(g) - vec2f(0.25 + 0.5 * chance(cell.x, cell.y), 0.25 + 0.5 * chance(cell.x, cell.y + 60.0));
                let blink = pow(max(sin(t * 4.0 + chance(cell.x + 9.0, cell.y) * 40.0), 0.0), 4.0);
                let star = 0.012 / (abs(spot.x * spot.y) * 40.0 + 0.012) * smoothstep(0.3, 0.0, length(spot));
                c += vec3f(1.0, 0.95, 0.8) * star * blink * a * 1.5 * step(0.4, chance(cell.x, cell.y + 30.0));
            }
            case 32u: { c *= step(abs(uv.y - 0.5), 0.5 - 0.16 * a); }
            case 33u: {
                let middle = vec2f(0.5 + 0.25 * sin(t), 0.5 + 0.12 * cos(t * 1.3));
                c *= mix(1.0, smoothstep(0.5, 0.2, length((uv - middle) * wide)), a);
            }
            case 39u: { c *= 1.0 - a * step(fract(t * 4.0), 0.5); }
            case 40u: { c = mix(c, mix(vec3f(0.12, 0.04, 0.42), vec3f(1.0, 0.76, 0.35), clamp(luma(c), 0.0, 1.0)), a); }
            case 41u: {
                let haze = clamp(bloom(at) * 2.0, vec3f(0.0), vec3f(1.0));
                c = mix(c, 1.0 - (1.0 - c) * (1.0 - haze), a) + vec3f(0.07, 0.02, 0.06) * a;
            }
            case 42u: {
                let p = uv * wide;
                let mist = cloud(p * 3.0 + vec2f(t * 0.25, 0.0)) * 0.6 + cloud(p * 7.0 - vec2f(t * 0.4, t * 0.1)) * 0.4;
                c = mix(c, vec3f(0.85, 0.88, 0.92), clamp(mist * 1.3 - 0.2 + uv.y * 0.2, 0.0, 1.0) * a * 0.85);
            }
            case 43u: {
                for (var k = 0; k < 3; k++) {
                    let b = rising(uv, t * 1.6, 9.0 + f32(k) * 6.0, f32(k));
                    let glint = 0.6 + 0.4 * sin(t * 9.0 + b.seed * 60.0);
                    c += vec3f(1.0, 0.5, 0.12) * smoothstep(0.6, 0.0, length(b.at)) * step(0.45, b.seed) * glint * a * 1.6;
                }
            }
            case 44u: {
                for (var k = 0; k < 2; k++) {
                    let b = rising(uv, t * 0.35, 3.0 + f32(k) * 2.5, f32(k) + 5.0);
                    let disc = smoothstep(1.05, 0.9, length(b.at)) * (0.5 + 0.5 * length(b.at));
                    c += mix(vec3f(1.0, 0.8, 0.5), vec3f(0.6, 0.8, 1.0), b.seed) * disc * (0.6 + 0.4 * sin(t * 2.0 + b.seed * 30.0)) * 0.4 * a;
                }
            }
            case 45u: {
                for (var k = 0; k < 3; k++) {
                    let b = rising(vec2f(uv.x, 1.0 - uv.y), t * 1.4, 7.0 + f32(k) * 4.0, f32(k) + 9.0);
                    let q = abs(turned(b.at, t * 4.0 * (b.seed - 0.5) + b.seed * 40.0));
                    // Narrower and wider as it tumbles.
                    let hit = step(q.x, 0.5) * step(q.y, 0.3 * abs(sin(t * 5.0 + b.seed * 50.0)) + 0.05) * step(0.4, b.seed);
                    c = mix(c, rainbow(b.seed * 7.0), hit * a);
                }
            }
            case 46u: {
                for (var k = 0; k < 2; k++) {
                    let b = rising(uv, t, 5.0 + f32(k) * 4.0, f32(k) + 13.0);
                    let hit = smoothstep(0.04, -0.04, heart(vec2f(b.at.x, -b.at.y) * 0.6 + vec2f(0.0, 0.5))) * step(0.4, b.seed);
                    c = mix(c, mix(vec3f(1.0, 0.25, 0.4), vec3f(1.0, 0.6, 0.75), b.seed), hit * a);
                }
            }
            case 47u: {
                // How far from the edges of the picture.
                let q = wide * 0.5 - abs((uv - 0.5) * wide) - 0.06;
                let on = (abs(q.x) < 0.004 && q.y > -0.004 && q.y < 0.1) || (abs(q.y) < 0.004 && q.x > -0.004 && q.x < 0.1);
                c = mix(c, vec3f(1.0), select(0.0, a, on));
                let light = smoothstep(0.016, 0.013, distance(uv * wide, vec2f(0.11, 0.11))) * step(0.5, fract(t));
                c = mix(c, vec3f(1.0, 0.1, 0.1), light * a);
                c *= 1.0 - 0.12 * a * step(0.5, fract(uv.y * 180.0));
            }
            default: {}
        }
    }
    return c;
}

fn to_hsv(c: vec3f) -> vec3f {
    let hi = max(c.r, max(c.g, c.b));
    let d = hi - min(c.r, min(c.g, c.b));
    if d < 1e-5 { return vec3f(0.0, 0.0, hi); }
    var h = (c.r - c.g) / d + 4.0;
    if hi == c.r { h = (c.g - c.b) / d; } else if hi == c.g { h = (c.b - c.r) / d + 2.0; }
    return vec3f(fract(h / 6.0 + 1.0), d / max(hi, 1e-5), hi);
}
fn from_hsv(c: vec3f) -> vec3f {
    let k = clamp(abs(fract(c.x + vec3f(0.0, 2.0, 1.0) / 3.0) * 6.0 - 3.0) - 1.0, vec3f(0.0), vec3f(1.0));
    return c.z * mix(vec3f(1.0), k, c.y);
}
// Each colour belongs to the two ranges it lies between.
fn recoloured(start: vec3f) -> vec3f {
    var at = array<f32, 9>(0.0, 30.0, 60.0, 120.0, 180.0, 240.0, 280.0, 320.0, 360.0);
    let c = to_hsv(clamp(start, vec3f(0.0), vec3f(1.0)));
    let h = c.x * 360.0;
    var by = vec3f(0.0);
    for (var i = 0; i < 8; i++) {
        if h >= at[i] && h <= at[i + 1] {
            by = mix(L.hsl[i].xyz, L.hsl[(i + 1) % 8].xyz, smoothstep(at[i], at[i + 1], h));
        }
    }
    // Greys have no colour to change.
    let sure = smoothstep(0.02, 0.2, c.y);
    let moved = from_hsv(vec3f(fract(c.x + by.x * sure / 12.0 + 1.0), clamp(c.y * (1.0 + by.y * sure), 0.0, 1.0), c.z));
    return clamp(moved * (1.0 + by.z * 0.6 * sure * sqrt(c.y)), vec3f(0.0), vec3f(1.0));
}

// A smooth line through the five points of a curve.
fn curved(v: f32, which: i32) -> f32 {
    let x = clamp(v, 0.0, 1.0) * 4.0;
    let i = min(i32(x), 3);
    let f = x - f32(i);
    var at = array<f32, 5>(0.0, 0.0, 0.0, 0.0, L.ends[which]);
    for (var k = 0; k < 4; k++) { at[k] = L.curves[which][k]; }
    let a = at[i];
    let b = at[i + 1];
    // As steep at each point as the line between its neighbours.
    let leaves = (b - at[max(i - 1, 0)]) * select(0.5, 1.0, i == 0);
    let lands = (at[min(i + 2, 4)] - a) * select(0.5, 1.0, i == 3);
    let up = ((2.0 * f - 3.0) * f * f + 1.0) * a + ((f - 2.0) * f + 1.0) * f * leaves + (3.0 - 2.0 * f) * f * f * b + (f - 1.0) * f * f * lands;
    return clamp(v, 0.0, 1.0) + up;
}

// The ready-made filter.
fn graded(c: vec3f) -> vec3f {
    if L.filt_c.w <= 0.0 { return c; }
    var x = (c - 0.5) * (1.0 + L.filt_a.x) + 0.5;
    x = mix(vec3f(luma(x)), x, 1.0 + L.filt_a.y);
    x += vec3f(0.12, 0.0, -0.12) * L.filt_a.z + vec3f(0.05, -0.07, 0.05) * L.filt_a.w;
    let l = clamp(luma(x), 0.0, 1.0);
    x += L.filt_b.rgb * (1.0 - l) + L.filt_c.rgb * l;
    x = x * (1.0 - 0.22 * L.filt_b.w) + 0.14 * L.filt_b.w;
    return mix(c, x, L.filt_c.w);
}

fn looked_up(c: vec3f) -> vec3f {
    if L.wheels[0].w <= 0.0 { return c; }
    let n = L.wheels[1].w;
    let x = clamp(c, vec3f(0.0), vec3f(1.0)) * (n - 1.0);
    let low = floor(x.b);
    let at = (x.rg + 0.5) / vec2f(n * n, n);
    let a = textureSampleLevel(lut, samp, at + vec2f(low / n, 0.0), 0.0).rgb;
    let b = textureSampleLevel(lut, samp, at + vec2f(min(low + 1.0, n - 1.0) / n, 0.0), 0.0).rgb;
    return mix(c, mix(a, b, x.b - low), L.wheels[0].w);
}

// What `c` does to the colour behind it.
fn blended(c: vec3f, back: vec3f) -> vec3f {
    let light = 1.0 - 2.0 * (1.0 - c) * (1.0 - back);
    let dark = 2.0 * c * back;
    switch u32(L.list[2].w) {
        case 7u: { return select(light, dark, back < vec3f(0.5)); }
        case 8u: { return (1.0 - 2.0 * c) * back * back + 2.0 * c * back; }
        case 9u: { return select(light, dark, c < vec3f(0.5)); }
        case 10u: { return min(back / max(1.0 - c, vec3f(0.001)), vec3f(1.0)); }
        case 11u: { return 1.0 - min((1.0 - back) / max(c, vec3f(0.001)), vec3f(1.0)); }
        case 12u: { return max(c + back - 1.0, vec3f(0.0)); }
        case 13u: { return abs(c - back); }
        default: { return c; }
    }
}

// How much of the layer there is at `uv`.
fn covered(uv: vec2f) -> f32 {
    var alpha = 1.0;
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
    return alpha * masked(uv);
}
fn flipped(uv: vec2f) -> vec2f { return mix(uv, 1.0 - uv, L.shape.xy); }
fn seen(uv: vec2f) -> vec4f {
    let alpha = covered(uv);
    if alpha <= 0.0 { return vec4f(0.0); }
    let c = blurred(bent(flipped(uv)));
    return vec4f(c.rgb, c.a * alpha);
}
// Everything that passes over `uv` while the layer moves.
fn smeared(uv: vec2f, px: vec2f) -> vec4f {
    let q = uv - 0.5;
    let a = L.was.xy * q.x + L.was.zw * q.y + L.off.xy + 0.5;
    let b = L.will.xy * q.x + L.will.zw * q.y + L.off.zw + 0.5;
    if distance(a, b) < 0.0005 { return seen(uv); }
    var sum = vec4f(0.0);
    let shift = noise(vec2u(px), 3u);
    for (var i = 0; i < 24; i++) {
        let c = seen(mix(a, b, (f32(i) + shift) / 24.0));
        sum += vec4f(c.rgb * c.a, c.a);
    }
    return vec4f(sum.rgb / max(sum.a, 1e-4), sum.a / 24.0);
}

fn shade(v: V) -> vec4f {
    var alpha = revealed(v.screen);
    var c: vec4f;
    if L.list[3].w > 0.0 { c = smeared(v.uv, v.pos.xy); } else { c = seen(v.uv); }
    let at = bent(flipped(v.uv));
    var rgb = c.rgb;
    alpha *= c.a;
    if L.tone3.x > 0.0 {
        let o = 1.2 / vec2f(textureDimensions(tex));
        let around = pick(at + vec2f(o.x, 0.0)).rgb + pick(at - vec2f(o.x, 0.0)).rgb + pick(at + vec2f(0.0, o.y)).rgb + pick(at - vec2f(0.0, o.y)).rgb;
        rgb += (rgb - around * 0.25) * L.tone3.x * 3.0;
    }
    if L.key.w > 0.5 {
        let d = distance(chroma(rgb), chroma(L.key.rgb));
        alpha *= smoothstep(L.edge.x, L.edge.x + L.edge.y + 0.001, d);
    }
    rgb = (rgb - 0.5) * (1.0 + L.tone.y) + 0.5 + L.tone.x * 0.5;
    rgb += vec3f(0.12, 0.0, -0.12) * L.tone.w + vec3f(0.05, -0.07, 0.05) * L.tone2.x;
    let l = clamp(luma(rgb), 0.0, 1.0);
    rgb += 0.35 * (L.tone2.z * l * l + L.tone2.w * (1.0 - l) * (1.0 - l));
    rgb = mix(vec3f(luma(rgb)), rgb, 1.0 + L.tone.z);
    if L.tone2.y != 0.0 { rgb = hue_turned(rgb, L.tone2.y * 0.5 * TAU); }
    let w = clamp(luma(rgb), 0.0, 1.0);
    rgb += L.wheels[0].rgb * (1.0 - w) * (1.0 - w) + L.wheels[1].rgb * 2.5 * w * (1.0 - w) + L.wheels[2].rgb * w * w;
    if L.list[0].w > 0.5 { rgb = recoloured(rgb); }
    if L.list[1].w > 0.5 {
        for (var k = 0; k < 3; k++) { rgb[k] = curved(curved(rgb[k], 0), k + 1); }
    }
    rgb = rgb * (1.0 - 0.22 * L.tone3.y) + 0.14 * L.tone3.y;
    rgb = touched(looked_up(graded(rgb)), v.uv, at);
    let q = v.uv - 0.5;
    rgb *= 1.0 - L.fx.x * smoothstep(0.25, 0.75, length(q));
    if L.fx.w > 0.0 {
        let n = noise(vec2u(v.pos.xy), u32(L.edge.w * 1000.0));
        rgb += (n - 0.5) * L.fx.w * 0.4;
    }
    rgb = mix(rgb, vec3f(1.0), L.tone3.z);
    if L.list[2].w > 0.5 { rgb = blended(clamp(rgb, vec3f(0.0), vec3f(1.0)), textureLoad(under, vec2i(v.pos.xy), 0).rgb); }
    alpha *= L.place.z;
    return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)) * alpha, alpha);
}

@fragment fn fs(v: V) -> @location(0) vec4f { return shade(v); }

// Some blends need the paper to be white where the layer is clear.
@fragment fn fs_white(v: V) -> @location(0) vec4f {
    let c = shade(v);
    return vec4f(c.rgb + 1.0 - c.a, c.a);
}
