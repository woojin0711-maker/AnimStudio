struct SceneUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    flags: vec4<f32>,      // x = silhouette_mode, y = ghost_tint_mix
    tint_color: vec4<f32>, // rgb = tint color, a = output alpha
};

struct MaterialUniforms {
    base_color: vec4<f32>,
    flags: vec4<f32>, // x = has_texture
};

@group(0) @binding(0) var<uniform> u: SceneUniforms;
@group(0) @binding(1) var<storage, read> skin_mats: array<mat4x4<f32>>;
@group(1) @binding(0) var base_tex: texture_2d<f32>;
@group(1) @binding(1) var base_sampler: sampler;
@group(1) @binding(2) var<uniform> mat_u: MaterialUniforms;

struct VsIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) joints: vec4<u32>,
    @location(4) weights: vec4<f32>,
};

struct VsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_main(v: VsIn) -> VsOut {
    let w = v.weights;
    let j = v.joints;
    let skin_mat =
        skin_mats[j.x] * w.x +
        skin_mats[j.y] * w.y +
        skin_mats[j.z] * w.z +
        skin_mats[j.w] * w.w;

    let world_p4 = skin_mat * vec4<f32>(v.position, 1.0);
    let n_mat = mat3x3<f32>(
        skin_mat[0].xyz,
        skin_mat[1].xyz,
        skin_mat[2].xyz
    );
    let n_raw = n_mat * v.normal;
    let world_n = select(vec3<f32>(0.0, 1.0, 0.0), normalize(n_raw), dot(n_raw, n_raw) > 1e-10);

    var out: VsOut;
    out.clip_pos = u.view_proj * world_p4;
    out.world_pos = world_p4.xyz;
    out.world_normal = world_n;
    out.uv = v.uv;
    return out;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return pow(clamped, vec3<f32>(1.0 / 2.2));
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    if (u.flags.x > 0.5) {
        return vec4<f32>(0.10, 0.11, 0.14, u.tint_color.a);
    }

    var albedo = mat_u.base_color.rgb;
    if (mat_u.flags.x > 0.5) {
        let tex = textureSample(base_tex, base_sampler, in.uv);
        albedo = albedo * tex.rgb;
    }

    let n_len_sq = dot(in.world_normal, in.world_normal);
    let n_raw = select(vec3<f32>(0.0, 1.0, 0.0), normalize(in.world_normal), n_len_sq > 1e-10);
    let n = select(-n_raw, n_raw, is_front);
    let v = normalize(u.camera_pos.xyz - in.world_pos);

    // 3-point studio lighting (key + fill + rim + ambient)
    let key_dir = normalize(vec3<f32>(0.55, 0.80, 0.65));
    let fill_dir = normalize(vec3<f32>(-0.75, 0.35, 0.25));
    let rim_dir = normalize(vec3<f32>(-0.20, 0.45, -0.85));

    let key_diff = max(dot(n, key_dir), 0.0) * 0.92;
    let fill_diff = max(dot(n, fill_dir), 0.0) * 0.36;
    let rim_diff = max(dot(n, rim_dir), 0.0) * 0.28;
    let fresnel = pow(1.0 - max(dot(n, v), 0.0), 3.0) * 0.18;
    let ambient = 0.22;

    let half_vec = normalize(key_dir + v);
    let spec = pow(max(dot(n, half_vec), 0.0), 28.0) * 0.12;

    let lit = albedo * (ambient + key_diff + fill_diff + rim_diff) + vec3<f32>(spec + fresnel);
    let srgb = linear_to_srgb(lit);
    let final_rgb = mix(srgb, u.tint_color.rgb, clamp(u.flags.y, 0.0, 1.0));
    return vec4<f32>(final_rgb, u.tint_color.a);
}
