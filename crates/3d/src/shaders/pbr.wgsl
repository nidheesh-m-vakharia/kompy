// Forward PBR (metal/roughness, Cook-Torrance GGX), linear light. Output is
// premultiplied with alpha 1 where geometry covers the pixel.

struct LightU { pos_kind: vec4<f32>, color: vec4<f32> };
struct Frame {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    ambient: vec4<f32>,
    light_count: vec4<u32>,
    lights: array<LightU, 8>,
};
struct ObjectU {
    model: mat4x4<f32>,
    normal_m: mat4x4<f32>,
    base_color: vec4<f32>,
    // metallic, roughness, has_texture, _
    params: vec4<f32>,
    emissive: vec4<f32>,
};

@group(0) @binding(0) var<uniform> F: Frame;
@group(1) @binding(0) var<uniform> O: ObjectU;
@group(1) @binding(1) var tex: texture_2d<f32>;
@group(1) @binding(2) var samp: sampler;

struct VsIn { @location(0) pos: vec3<f32>, @location(1) normal: vec3<f32>, @location(2) uv: vec2<f32> };
struct VsOut {
    @builtin(position) clip: vec4<f32>,
    @location(0) world: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs(v: VsIn) -> VsOut {
    let w = O.model * vec4<f32>(v.pos, 1.0);
    var o: VsOut;
    o.clip = F.view_proj * w;
    o.world = w.xyz;
    o.normal = (O.normal_m * vec4<f32>(v.normal, 0.0)).xyz;
    o.uv = v.uv;
    return o;
}

const PI: f32 = 3.14159265;

fn d_ggx(nh: f32, a: f32) -> f32 {
    let a2 = a * a;
    let d = nh * nh * (a2 - 1.0) + 1.0;
    return a2 / (PI * d * d);
}

fn g_smith(nv: f32, nl: f32, rough: f32) -> f32 {
    let k = (rough + 1.0) * (rough + 1.0) / 8.0;
    return (nv / (nv * (1.0 - k) + k)) * (nl / (nl * (1.0 - k) + k));
}

fn fresnel(vh: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (1.0 - f0) * pow(1.0 - vh, 5.0);
}

@fragment
fn fs(i: VsOut, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    var albedo = O.base_color.rgb;
    if (O.params.z > 0.5) {
        let t = textureSample(tex, samp, i.uv);
        albedo = albedo * select(t.rgb / t.a, vec3<f32>(0.0), t.a <= 0.0);
    }
    let metallic = clamp(O.params.x, 0.0, 1.0);
    let rough = clamp(O.params.y, 0.04, 1.0);
    var n = normalize(i.normal);
    if (!front) { n = -n; }
    let v = normalize(F.camera_pos.xyz - i.world);
    let nv = max(dot(n, v), 1e-4);
    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    var color = F.ambient.rgb * albedo * (1.0 - metallic * 0.5);
    for (var k = 0u; k < F.light_count.x; k = k + 1u) {
        let L = F.lights[k];
        var l: vec3<f32>;
        var radiance = L.color.rgb * L.color.a;
        if (L.pos_kind.w < 0.5) {
            l = normalize(L.pos_kind.xyz);
        } else {
            let d = L.pos_kind.xyz - i.world;
            let dist2 = max(dot(d, d), 1e-4);
            l = d / sqrt(dist2);
            radiance = radiance / dist2;
        }
        let nl = max(dot(n, l), 0.0);
        if (nl <= 0.0) { continue; }
        let h = normalize(l + v);
        let nh = max(dot(n, h), 0.0);
        let vh = max(dot(v, h), 0.0);
        let fr = fresnel(vh, f0);
        let spec = d_ggx(nh, rough * rough) * g_smith(nv, nl, rough) * fr / (4.0 * nv * nl + 1e-4);
        let kd = (1.0 - fr) * (1.0 - metallic);
        color = color + (kd * albedo / PI + spec) * radiance * nl;
    }
    color = color + O.emissive.rgb;
    return vec4<f32>(color, 1.0);
}

