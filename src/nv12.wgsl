// Turns the finished RGB picture into what video encoders eat: BT.709, limited range, NV12.
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;

struct V { @builtin(position) pos: vec4f, @location(0) uv: vec2f };

@vertex fn vs(@builtin(vertex_index) i: u32) -> V {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    var v: V;
    v.pos = vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    v.uv = uv;
    return v;
}

const LUMA = vec3f(0.2126, 0.7152, 0.0722);

@fragment fn fs_y(v: V) -> @location(0) vec4f {
    let c = textureSampleLevel(tex, samp, v.uv, 0.0).rgb;
    return vec4f((16.0 + 219.0 * dot(c, LUMA)) / 255.0);
}

// Drawn at half size, so every sample is the average of four pixels.
@fragment fn fs_uv(v: V) -> @location(0) vec4f {
    let c = textureSampleLevel(tex, samp, v.uv, 0.0).rgb;
    let y = dot(c, LUMA);
    let uv = vec2f((c.b - y) / 1.8556, (c.r - y) / 1.5748);
    return vec4f((128.0 + 224.0 * uv) / 255.0, 0.0, 0.0);
}
