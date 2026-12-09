// Zen3D 工业级 3D CAD GPU 着色器（Studio PBR + CAD 拓扑棱边 + XYZ 实心 Stencil 剖切封盖 + 背景渐变 + Blit）

struct FrameUniform {
    view_proj: mat4x4<f32>,
    eye_pos: vec4<f32>,
    // xyz = 剖切面法线，w = 偏移 d；点 p 满足 dot(p, n) + d > 0 时被裁切；若 length(xyz)==0 则关闭剖切
    clip_plane: vec4<f32>,
    // [dark_theme(0/1), xray_mode(0/1), transparent_bg(0/1), shading_mode(0=PBR,1=Matte,2=Clay)]
    flags: vec4<f32>,
    bg_top: vec4<f32>,
    bg_bottom: vec4<f32>,
};

struct ObjectUniform {
    model: mat4x4<f32>,
    // rgba 乘子（用于透明度覆盖或高亮叠加），tint.a 为不透明度
    tint: vec4<f32>,
    // x = highlight_strength (0..1), y = edge_mode_tint, z = is_selected_part
    extra: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> frame: FrameUniform;

@group(1) @binding(0)
var<uniform> obj: ObjectUniform;

// ==================== 1. 渐变背景（支持透明底） ====================

struct BgOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_bg(@builtin(vertex_index) vi: u32) -> BgOut {
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = pts[vi];
    var out: BgOut;
    out.pos = vec4<f32>(p, 0.9999, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_bg(in: BgOut) -> @location(0) vec4<f32> {
    if frame.flags.z > 0.5 {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let t = clamp(in.uv.y, 0.0, 1.0);
    return mix(frame.bg_top, frame.bg_bottom, t);
}

// ==================== 2. Studio 三点棚拍 PBR 实体着色 ====================

struct MeshIn {
    @location(0) pos: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
};

struct MeshOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_nrm: vec3<f32>,
    @location(2) color: vec4<f32>,
};

@vertex
fn vs_mesh(in: MeshIn) -> MeshOut {
    let wp = obj.model * vec4<f32>(in.pos, 1.0);
    // 3x3 法线变换（支持正交刚体与均匀缩放）
    let nmat = mat3x3<f32>(obj.model[0].xyz, obj.model[1].xyz, obj.model[2].xyz);
    let wn = normalize(nmat * in.normal);
    var out: MeshOut;
    out.clip_pos = frame.view_proj * wp;
    out.world_pos = wp.xyz;
    out.world_nrm = wn;
    out.color = in.color;
    return out;
}

fn check_clip(world_pos: vec3<f32>) {
    if dot(frame.clip_plane.xyz, frame.clip_plane.xyz) > 0.25 {
        let d = dot(world_pos, frame.clip_plane.xyz) + frame.clip_plane.w;
        if d > 0.0 {
            discard;
        }
    }
}

@fragment
fn fs_mesh(in: MeshOut, @builtin(front_facing) is_front: bool) -> @location(0) vec4<f32> {
    check_clip(in.world_pos);

    var n = normalize(in.world_nrm);
    if !is_front {
        n = -n;
    }
    let v = normalize(frame.eye_pos.xyz - in.world_pos);

    // 随相机联动的棚拍主光 / 柔辅光 / 轮廓光（任何旋转角度均有清晰工业立体感）
    let right_dir = normalize(cross(vec3<f32>(0.0, 0.0, 1.0), v) + vec3<f32>(0.001, 0.0, 0.0));
    let up_dir = normalize(cross(v, right_dir));
    let key_dir = normalize(v * 0.65 + right_dir * 0.45 + up_dir * 0.60);
    let fill_dir = normalize(v * 0.35 - right_dir * 0.72 + up_dir * 0.22);
    let rim_dir = normalize(-v * 0.45 + up_dir * 0.85 - right_dir * 0.25);

    let ndl_key = max(dot(n, key_dir), 0.0);
    let ndl_fill = max(dot(n, fill_dir), 0.0);
    let ndl_rim = max(dot(n, rim_dir), 0.0);

    // 半球环境光（模拟冷灰棚拍顶光 + 地面暖灰反光）
    let hemi = n.z * 0.5 + 0.5;
    let ambient = mix(vec3<f32>(0.24, 0.26, 0.30), vec3<f32>(0.42, 0.45, 0.50), hemi);

    // Blinn-Phong / GGX 近似高光（支持 0=金属 PBR / 1=工程哑光 / 2=工程白模 Clay）
    let h_key = normalize(key_dir + v);
    let is_clay = frame.flags.w > 1.5;
    let is_matte = frame.flags.w > 0.5 && !is_clay;
    let spec_pow = select(44.0, 14.0, is_matte || is_clay);
    let spec_strength = select(0.28, 0.06, is_matte || is_clay);
    let spec = pow(max(dot(n, h_key), 0.0), spec_pow) * spec_strength;

    var base = select(in.color.rgb * obj.tint.rgb, vec3<f32>(0.86, 0.88, 0.91), is_clay);
    // 暗色零件护航：当深黑阳极氧化/电泳件处于深色主题下时，抬升边缘 Fresnel 微高光并保留极低底噪，确保倒角轮廓清晰可辨
    let luma = dot(base, vec3<f32>(0.299, 0.587, 0.114));
    let dark_part_boost = select(0.0, clamp((0.18 - luma) * 3.5, 0.0, 1.0), frame.flags.x > 0.5 && !is_clay);
    let fresnel_weight = 0.14 + dark_part_boost * 0.28;
    let fresnel = pow(1.0 - max(dot(n, v), 0.0), 2.8) * fresnel_weight;
    base = max(base, vec3<f32>(0.055) * dark_part_boost);

    if !is_front {
        // 内部背面稍微压暗以区分内外壁
        base = base * 0.76;
    }

    // 工程白模强化方向明暗对比，专治复杂自由曲面折痕与曲率检视
    let key_w = select(0.72, 0.86, is_clay);
    let amb_w = select(0.78, 0.62, is_clay);
    var lit = base * (ambient * amb_w + vec3<f32>(key_w) * ndl_key + vec3<f32>(0.28) * ndl_fill + vec3<f32>(0.18) * ndl_rim)
        + vec3<f32>(spec + fresnel);

    // 选中零件或面高亮（品牌科技蓝 / 暖琥珀）
    if obj.extra.x > 0.01 {
        let hl_color = vec3<f32>(0.22, 0.54, 0.98);
        lit = mix(lit, hl_color, obj.extra.x * 0.48);
    }

    // 轻微 Filmic 色调映射防止过曝
    lit = clamp(lit, vec3<f32>(0.0), vec3<f32>(1.0));

    var alpha = in.color.a * obj.tint.a;
    if frame.flags.y > 0.5 {
        alpha = min(alpha, 0.34);
    }
    return vec4<f32>(lit, alpha);
}

// ==================== 3. Stencil 实心剖切计数 Pass ====================

@fragment
fn fs_stencil_mask(in: MeshOut) {
    check_clip(in.world_pos);
}

// ==================== 4. 剖切面实心斜线封盖 Pass ====================

struct LineIn {
    @location(0) pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};

struct CapOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
};

@vertex
fn vs_cap(in: LineIn) -> CapOut {
    var out: CapOut;
    out.clip_pos = frame.view_proj * vec4<f32>(in.pos, 1.0);
    out.world_pos = in.pos;
    return out;
}

@fragment
fn fs_cap(in: CapOut) -> @location(0) vec4<f32> {
    // 45° 精密工程剖面斜线纹（在屏幕空间保持稳定清晰间距）
    let stripe = (in.clip_pos.x + in.clip_pos.y) % 10.0;
    let is_hatch = stripe < 2.1;
    let base_col = select(vec3<f32>(0.20, 0.48, 0.88), vec3<f32>(0.25, 0.56, 0.96), frame.flags.x > 0.5);
    let hatch_col = select(vec3<f32>(0.13, 0.35, 0.72), vec3<f32>(0.42, 0.72, 1.0), frame.flags.x > 0.5);
    let col = select(base_col, hatch_col, is_hatch);
    return vec4<f32>(col, 0.94);
}

// ==================== 5. 拓扑特征边线 / 地面网格 / 3D 标注线 ====================

struct LineOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_line(in: LineIn) -> LineOut {
    let wp = obj.model * vec4<f32>(in.pos, 1.0);
    var cp = frame.view_proj * wp;
    // 极微深度前偏（配合实体 hardware DepthBias），既防正面 Z-fighting 又绝不让背面隐藏边穿模
    cp.z = cp.z - 0.000012 * cp.w;
    var out: LineOut;
    out.clip_pos = cp;
    out.world_pos = wp.xyz;
    out.color = in.color * obj.tint;
    return out;
}

@fragment
fn fs_line(in: LineOut) -> @location(0) vec4<f32> {
    // extra.y > 0.5 表示参与剖切裁剪（零件棱边），否则不裁剪（地面网格 / 测量标注线）
    if obj.extra.y > 0.5 {
        check_clip(in.world_pos);
    }
    return in.color;
}

// ==================== 6. 全视口 Blit Shader（将 4xMSAA Resolve 纹理贴入 egui 视口） ====================

@group(0) @binding(0)
var blit_tex: texture_2d<f32>;

@group(0) @binding(1)
var blit_sampler: sampler;

struct BlitOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_blit(@builtin(vertex_index) vi: u32) -> BlitOut {
    var pts = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = pts[vi];
    var out: BlitOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return out;
}

@fragment
fn fs_blit(in: BlitOut) -> @location(0) vec4<f32> {
    return textureSample(blit_tex, blit_sampler, in.uv);
}
