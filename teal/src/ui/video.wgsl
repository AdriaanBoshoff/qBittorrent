@group(0) @binding(0) var luma: texture_2d<f32>;
@group(0) @binding(1) var blue: texture_2d<f32>;
@group(0) @binding(2) var red: texture_2d<f32>;
@group(0) @binding(3) var smooth_sampler: sampler;

struct Corner {
    @builtin(position) position: vec4f,
    @location(0) at: vec2f,
}

// One triangle that covers the whole area.
@vertex
fn corner(@builtin(vertex_index) i: u32) -> Corner {
    let at = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Corner(vec4f(at.x * 2.0 - 1.0, 1.0 - at.y * 2.0, 0.0, 1.0), at);
}

fn color(at: vec2f) -> vec3f {
    let y = (textureSample(luma, smooth_sampler, at).r * 255.0 - 16.0) / 219.0;
    let b = (textureSample(blue, smooth_sampler, at).r * 255.0 - 128.0) / 224.0;
    let r = (textureSample(red, smooth_sampler, at).r * 255.0 - 128.0) / 224.0;
    // HD films use other colour weights than older ones.
    let size = textureDimensions(luma);
    let hd = size.x >= 1280u || size.y >= 720u;
    let kr = select(0.299, 0.2126, hd);
    let kb = select(0.114, 0.0722, hd);
    let full_r = y + 2.0 * (1.0 - kr) * r;
    let full_b = y + 2.0 * (1.0 - kb) * b;
    let full_g = (y - kr * full_r - kb * full_b) / (1.0 - kr - kb);
    return clamp(vec3f(full_r, full_g, full_b), vec3f(0.0), vec3f(1.0));
}

@fragment
fn plain(in: Corner) -> @location(0) vec4f {
    return vec4f(color(in.at), 1.0);
}

@fragment
fn linear(in: Corner) -> @location(0) vec4f {
    return vec4f(pow(color(in.at), vec3f(2.2)), 1.0);
}
