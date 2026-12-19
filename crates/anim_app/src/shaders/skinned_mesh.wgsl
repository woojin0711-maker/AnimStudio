struct SceneUniforms {
    view_proj: mat4x4<f32>,
    camera_pos: vec4<f32>,
    // x = silhouette_mode, y = ghost_tint_mix, z = weight view, w = its bone
    flags: vec4<f32>,
    // rgb = tint color, a = output alpha
    tint_color: vec4<f32>,
    // x = shading_mode (0=PBR, 1=MatCap, 2=Clay), y = use_dqs, z = floor_y, w = shadow_pass
    flags2: vec4<f32>,
};

struct MaterialUniforms {
    base_color: vec4<f32>,
    // x = has_texture, y = metallic, z = roughness, w = alpha_cutoff
    flags: vec4<f32>,
    // rgb = emissive, w = unused
    emissive: vec4<f32>,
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
    @location(3) bone_weight: f32,
    @location(4) shadow_height: f32,
};

fn mat3_to_quat(m: mat3x3<f32>) -> vec4<f32> {
    // Normalize columns to strip uniform scale before extracting rotation quaternion.
    let c0 = normalize(m[0]);
    let c1 = normalize(m[1]);
    let c2 = normalize(m[2]);
    let trace = c0.x + c1.y + c2.z;
    var q = vec4<f32>(0.0, 0.0, 0.0, 1.0);
    if (trace > 0.0) {
        let s = sqrt(trace + 1.0) * 2.0;
        q = vec4<f32>((c1.z - c2.y) / s, (c2.x - c0.z) / s, (c0.y - c1.x) / s, 0.25 * s);
    } else if (c0.x > c1.y && c0.x > c2.z) {
        let s = sqrt(max(1.0 + c0.x - c1.y - c2.z, 1e-6)) * 2.0;
        q = vec4<f32>(0.25 * s, (c1.x + c0.y) / s, (c2.x + c0.z) / s, (c1.z - c2.y) / s);
    } else if (c1.y > c2.z) {
        let s = sqrt(max(1.0 + c1.y - c0.x - c2.z, 1e-6)) * 2.0;
        q = vec4<f32>((c1.x + c0.y) / s, 0.25 * s, (c2.y + c1.z) / s, (c2.x - c0.z) / s);
    } else {
        let s = sqrt(max(1.0 + c2.z - c0.x - c1.y, 1e-6)) * 2.0;
        q = vec4<f32>((c2.x + c0.z) / s, (c2.y + c1.z) / s, 0.25 * s, (c0.y - c1.x) / s);
    }
    return normalize(q);
}

fn quat_rotate(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    let t = 2.0 * cross(q.xyz, v);
    return v + q.w * t + cross(q.xyz, t);
}

fn mat4_to_dq_dual(qr: vec4<f32>, t: vec3<f32>) -> vec4<f32> {
    return 0.5 * vec4<f32>(
        t.x * qr.w + t.y * qr.z - t.z * qr.y,
       -t.x * qr.z + t.y * qr.w + t.z * qr.x,
        t.x * qr.y - t.y * qr.x + t.z * qr.w,
       -t.x * qr.x - t.y * qr.y - t.z * qr.z
    );
}

fn skin_dqs(v_pos: vec3<f32>, v_nrm: vec3<f32>, j: vec4<u32>, w: vec4<f32>) -> mat2x3<f32> {
    let m0 = skin_mats[j.x];
    let m1 = skin_mats[j.y];
    let m2 = skin_mats[j.z];
    let m3 = skin_mats[j.w];

    let q0 = mat3_to_quat(mat3x3<f32>(m0[0].xyz, m0[1].xyz, m0[2].xyz));
    var q1 = mat3_to_quat(mat3x3<f32>(m1[0].xyz, m1[1].xyz, m1[2].xyz));
    var q2 = mat3_to_quat(mat3x3<f32>(m2[0].xyz, m2[1].xyz, m2[2].xyz));
    var q3 = mat3_to_quat(mat3x3<f32>(m3[0].xyz, m3[1].xyz, m3[2].xyz));

    let d0 = mat4_to_dq_dual(q0, m0[3].xyz);
    var d1 = mat4_to_dq_dual(q1, m1[3].xyz);
    var d2 = mat4_to_dq_dual(q2, m2[3].xyz);
    var d3 = mat4_to_dq_dual(q3, m3[3].xyz);

    if (dot(q0, q1) < 0.0) { q1 = -q1; d1 = -d1; }
    if (dot(q0, q2) < 0.0) { q2 = -q2; d2 = -d2; }
    if (dot(q0, q3) < 0.0) { q3 = -q3; d3 = -d3; }

    let br = q0 * w.x + q1 * w.y + q2 * w.z + q3 * w.w;
    let bd = d0 * w.x + d1 * w.y + d2 * w.z + d3 * w.w;
    let len = max(length(br), 1e-6);
    let qr = br / len;
    let qd = bd / len;

    // Preserve uniform scale factor if any bone scales the character (e.g. squash & stretch)
    let sc = length(m0[0].xyz) * w.x + length(m1[0].xyz) * w.y + length(m2[0].xyz) * w.z + length(m3[0].xyz) * w.w;
    let trans = 2.0 * (qr.w * qd.xyz - qd.w * qr.xyz + cross(qr.xyz, qd.xyz));
    let pos = quat_rotate(qr, v_pos * sc) + trans;
    let nrm = normalize(quat_rotate(qr, v_nrm));
    return mat2x3<f32>(pos, nrm);
}

@vertex
fn vs_main(v: VsIn) -> VsOut {
    let w = v.weights;
    let j = v.joints;
    let w_sum = w.x + w.y + w.z + w.w;

    var world_p = v.position;
    var world_n = v.normal;

    if (w_sum > 1e-6) {
        if (u.flags2.y > 0.5) {
            let dqs = skin_dqs(v.position, v.normal, j, w);
            world_p = dqs[0];
            world_n = dqs[1];
        } else {
            let skin_mat =
                skin_mats[j.x] * w.x +
                skin_mats[j.y] * w.y +
                skin_mats[j.z] * w.z +
                skin_mats[j.w] * w.w;
            world_p = (skin_mat * vec4<f32>(v.position, 1.0)).xyz;
            let n_mat = mat3x3<f32>(skin_mat[0].xyz, skin_mat[1].xyz, skin_mat[2].xyz);
            let n_raw = n_mat * v.normal;
            world_n = select(vec3<f32>(0.0, 1.0, 0.0), normalize(n_raw), dot(n_raw, n_raw) > 1e-10);
        }
    }

    let floor_y = u.flags2.z;
    var shadow_h = max(world_p.y - floor_y, 0.0);
    if (u.flags2.w > 0.5) {
        // Planar projection onto Y = floor_y + 0.0015 along the studio key light direction
        let light_dir = normalize(vec3<f32>(0.55, 0.80, 0.65));
        let dy = max(world_p.y - floor_y, 0.0);
        world_p = vec3<f32>(
            world_p.x - light_dir.x / light_dir.y * dy,
            floor_y + 0.0015,
            world_p.z - light_dir.z / light_dir.y * dy
        );
    }

    var out: VsOut;
    out.clip_pos = u.view_proj * vec4<f32>(world_p, 1.0);
    out.world_pos = world_p;
    out.world_normal = world_n;
    out.uv = v.uv;
    let hb = u32(u.flags.w);
    out.bone_weight = select(0.0, w.x, j.x == hb) + select(0.0, w.y, j.y == hb)
        + select(0.0, w.z, j.z == hb) + select(0.0, w.w, j.w == hb);
    out.shadow_height = shadow_h;
    return out;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    return pow(clamped, vec3<f32>(1.0 / 2.2));
}

fn aces_filmic(x: vec3<f32>) -> vec3<f32> {
    let a = 2.51;
    let b = 0.03;
    let c = 2.43;
    let d = 0.59;
    let e = 0.14;
    return clamp((x * (a * x + b)) / (x * (c * x + d) + e), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn ggx_distribution(ndoth: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let denom = ndoth * ndoth * (a2 - 1.0) + 1.0;
    return a2 / max(3.14159265 * denom * denom, 1e-5);
}

fn eval_pbr_light(
    n: vec3<f32>,
    v: vec3<f32>,
    l: vec3<f32>,
    radiance: vec3<f32>,
    albedo: vec3<f32>,
    metallic: f32,
    roughness: f32,
) -> vec3<f32> {
    let ndotl = max(dot(n, l), 0.0);
    if (ndotl <= 0.0) {
        return vec3<f32>(0.0);
    }
    let h = normalize(v + l);
    let ndoth = max(dot(n, h), 0.0);
    let ndotv = max(dot(n, v), 0.001);
    let vdoth = max(dot(v, h), 0.0);

    let f0 = mix(vec3<f32>(0.04), albedo, metallic);
    let fresnel = f0 + (vec3<f32>(1.0) - f0) * pow(1.0 - vdoth, 5.0);
    let d = ggx_distribution(ndoth, roughness);
    let k = (roughness + 1.0) * (roughness + 1.0) * 0.125;
    let gv = ndotv / (ndotv * (1.0 - k) + k);
    let gl = ndotl / (ndotl * (1.0 - k) + k);
    let spec = (d * gv * gl * fresnel) / max(4.0 * ndotv * ndotl, 0.001);
    let kd = (vec3<f32>(1.0) - fresnel) * (1.0 - metallic);
    return (kd * albedo / 3.14159265 + spec) * radiance * ndotl;
}

@fragment
fn fs_main(in: VsOut, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    // Planar contact shadow pass: darker right at foot contact, softer when high in the air.
    if (u.flags2.w > 0.5) {
        let atten = exp(-in.shadow_height * 0.75);
        let alpha = clamp(0.46 * atten, 0.08, 0.48);
        return vec4<f32>(0.03, 0.04, 0.06, alpha);
    }

    if (u.flags.x > 0.5) {
        return vec4<f32>(0.10, 0.11, 0.14, u.tint_color.a);
    }

    var albedo = mat_u.base_color.rgb;
    var alpha_tex = mat_u.base_color.a;
    if (mat_u.flags.x > 0.5) {
        let tex = textureSample(base_tex, base_sampler, in.uv);
        albedo = albedo * tex.rgb;
        alpha_tex = alpha_tex * tex.a;
    }
    if (mat_u.flags.w > 0.0 && alpha_tex < mat_u.flags.w) {
        discard;
    }

    let n_len_sq = dot(in.world_normal, in.world_normal);
    let n_raw = select(vec3<f32>(0.0, 1.0, 0.0), normalize(in.world_normal), n_len_sq > 1e-10);
    let n = select(-n_raw, n_raw, is_front);
    let v = normalize(u.camera_pos.xyz - in.world_pos);
    let key_dir = normalize(vec3<f32>(0.55, 0.80, 0.65));

    if (u.flags.z > 0.5) {
        let t = clamp(in.bone_weight, 0.0, 1.0);
        let heat = vec3<f32>(smoothstep(0.4, 0.8, t), sin(t * 3.14159), 1.0 - smoothstep(0.2, 0.6, t));
        let shade = 0.45 + 0.55 * max(dot(n, key_dir), 0.0);
        return vec4<f32>(heat * shade, 1.0);
    }

    // Subtle ground contact ambient occlusion so feet visually ground on the floor.
    let contact_ao = mix(0.76, 1.0, smoothstep(0.0, 0.24, max(in.world_pos.y - u.flags2.z, 0.0)));

    let shading_mode = i32(round(u.flags2.x));
    var srgb = vec3<f32>(0.0);
    if (shading_mode == 1) {
        // Studio Sculptor Ceramic MatCap (view-space normal hemisphere + crisp rim)
        let up_ref = select(vec3<f32>(0.0, 1.0, 0.0), vec3<f32>(1.0, 0.0, 0.0), abs(v.y) > 0.98);
        let right = normalize(cross(up_ref, v));
        let up = cross(v, right);
        let nx = dot(n, right);
        let ny = dot(n, up);
        let nz = max(dot(n, v), 0.0);
        let mc_light = clamp(0.45 + 0.40 * ny + 0.28 * nx, 0.0, 1.0);
        let mc_spec = pow(clamp(dot(vec3<f32>(nx, ny, nz), normalize(vec3<f32>(0.35, 0.55, 0.76))), 0.0, 1.0), 36.0);
        let mc_rim = pow(1.0 - nz, 3.0) * 0.28;
        let clay = vec3<f32>(0.76, 0.58, 0.50) * (0.28 + 0.85 * mc_light) + vec3<f32>(0.35 * mc_spec + mc_rim);
        srgb = linear_to_srgb(aces_filmic(clay * contact_ao));
    } else if (shading_mode == 2) {
        // Neutral Grey Clay mode (pure form readability without texture distraction)
        let clay_albedo = vec3<f32>(0.68, 0.70, 0.74);
        let fill_dir = normalize(vec3<f32>(-0.75, 0.35, 0.25));
        let rim_dir = normalize(vec3<f32>(-0.20, 0.45, -0.85));
        let lit = eval_pbr_light(n, v, key_dir, vec3<f32>(2.4), clay_albedo, 0.0, 0.62)
            + eval_pbr_light(n, v, fill_dir, vec3<f32>(0.85), clay_albedo, 0.0, 0.75)
            + eval_pbr_light(n, v, rim_dir, vec3<f32>(0.75), clay_albedo, 0.0, 0.55)
            + clay_albedo * mix(vec3<f32>(0.12, 0.13, 0.16), vec3<f32>(0.24, 0.27, 0.32), n.y * 0.5 + 0.5);
        srgb = linear_to_srgb(aces_filmic(lit * contact_ao));
    } else {
        // Full Cook-Torrance GGX PBR + Studio 3-Point + Hemisphere IBL
        let metallic = clamp(mat_u.flags.y, 0.0, 1.0);
        let roughness = clamp(mat_u.flags.z, 0.08, 1.0);
        let fill_dir = normalize(vec3<f32>(-0.75, 0.35, 0.25));
        let rim_dir = normalize(vec3<f32>(-0.20, 0.45, -0.85));

        var lit = eval_pbr_light(n, v, key_dir, vec3<f32>(2.85, 2.78, 2.68), albedo, metallic, roughness)
            + eval_pbr_light(n, v, fill_dir, vec3<f32>(0.95, 1.02, 1.15), albedo, metallic, roughness)
            + eval_pbr_light(n, v, rim_dir, vec3<f32>(0.85, 0.90, 1.00), albedo, metallic, roughness);

        // Studio hemisphere IBL (sky/ground diffuse + reflection)
        let sky = vec3<f32>(0.34, 0.38, 0.46);
        let ground = vec3<f32>(0.14, 0.13, 0.12);
        let hemi = mix(ground, sky, n.y * 0.5 + 0.5);
        let r_dir = reflect(-v, n);
        let env_spec = mix(ground, sky * 1.4, r_dir.y * 0.5 + 0.5);
        let f0 = mix(vec3<f32>(0.04), albedo, metallic);
        let ndotv = max(dot(n, v), 0.0);
        let fres = f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * pow(1.0 - ndotv, 5.0);
        lit = lit + (albedo * (1.0 - metallic) * hemi + env_spec * fres) * contact_ao + mat_u.emissive.rgb;
        srgb = linear_to_srgb(aces_filmic(lit));
    }

    let final_rgb = mix(srgb, u.tint_color.rgb, clamp(u.flags.y, 0.0, 1.0));
    return vec4<f32>(final_rgb, u.tint_color.a);
}
