use cad3d_core::bvh::Ray;
use cad3d_core::scene::Aabb;
use glam::{Mat4, Vec2, Vec3, Vec4};

/// 投影模式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionMode {
    Perspective,
    Orthographic,
}

/// 标准工程视图预设（Z-Up 机械坐标系：+Z 顶、-Y 前、+X 右）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewPreset {
    Front,
    Back,
    Right,
    Left,
    Top,
    Bottom,
    Iso,
}

impl ViewPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Front => "前视",
            Self::Back => "后视",
            Self::Right => "右视",
            Self::Left => "左视",
            Self::Top => "顶视",
            Self::Bottom => "底视",
            Self::Iso => "等轴测",
        }
    }

    /// 返回对应的 (yaw, pitch) 弧度（Z-Up：yaw=0 位于 -Y 看向原点，pitch>0 俯视）
    pub fn angles(self) -> (f32, f32) {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI};
        match self {
            Self::Front => (0.0, 0.0),
            Self::Back => (PI, 0.0),
            Self::Right => (FRAC_PI_2, 0.0),
            Self::Left => (-FRAC_PI_2, 0.0),
            Self::Top => (0.0, FRAC_PI_2 - 0.001),
            Self::Bottom => (0.0, -FRAC_PI_2 + 0.001),
            Self::Iso => (FRAC_PI_4, 0.615_479_7), // 35.264° 标准等轴测仰角
        }
    }
}

/// 工业 CAD Z-Up 轨道相机（支持丝滑插值过渡、透视/正交切换与屏幕射线拾取）
#[derive(Debug, Clone)]
pub struct OrbitCamera {
    pub target: Vec3,
    pub distance: f32,
    /// 水平方位角（rad，0 表示相机在 -Y 轴看向原点）
    pub yaw: f32,
    /// 俯仰角（rad，范围 -89.9°..+89.9°）
    pub pitch: f32,
    pub fov_y_rad: f32,
    pub projection: ProjectionMode,
    /// 平滑视角动画目标
    anim_goal: Option<(Vec3, f32, f32, f32)>,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        let (yaw, pitch) = ViewPreset::Iso.angles();
        Self {
            target: Vec3::ZERO,
            distance: 260.0,
            yaw,
            pitch,
            fov_y_rad: 38.0_f32.to_radians(),
            projection: ProjectionMode::Perspective,
            anim_goal: None,
        }
    }
}

impl OrbitCamera {
    /// 相机在世界空间中的精确位置（Z-Up）
    pub fn eye_position(&self) -> Vec3 {
        let cp = self.pitch.cos();
        let sp = self.pitch.sin();
        let dir = Vec3::new(self.yaw.sin() * cp, -self.yaw.cos() * cp, sp);
        self.target + dir * self.distance.max(0.01)
    }

    pub fn forward(&self) -> Vec3 {
        (self.target - self.eye_position()).normalize_or_zero()
    }

    pub fn right(&self) -> Vec3 {
        let f = self.forward();
        let up_ref = Vec3::Z;
        let r = f.cross(up_ref);
        if r.length_squared() < 1e-6 {
            Vec3::new(self.yaw.cos(), self.yaw.sin(), 0.0).normalize_or_zero()
        } else {
            r.normalize()
        }
    }

    pub fn up(&self) -> Vec3 {
        self.right().cross(self.forward()).normalize_or_zero()
    }

    pub fn view_matrix(&self) -> Mat4 {
        Mat4::look_at_rh(self.eye_position(), self.target, self.up())
    }

    pub fn projection_matrix(&self, aspect: f32) -> Mat4 {
        let aspect = aspect.max(0.05);
        let near = (self.distance * 0.002).clamp(0.05, 50.0);
        let far = (self.distance * 40.0).max(5000.0);
        match self.projection {
            ProjectionMode::Perspective => Mat4::perspective_rh(self.fov_y_rad, aspect, near, far),
            ProjectionMode::Orthographic => {
                let half_h = self.distance * (self.fov_y_rad * 0.5).tan();
                let half_w = half_h * aspect;
                Mat4::orthographic_rh(-half_w, half_w, -half_h, half_h, -far * 0.5, far)
            }
        }
    }

    pub fn view_proj_matrix(&self, aspect: f32) -> Mat4 {
        self.projection_matrix(aspect) * self.view_matrix()
    }

    /// 绕目标轨道旋转（屏幕像素增量）
    pub fn orbit(&mut self, delta_px: Vec2) {
        self.anim_goal = None;
        self.yaw -= delta_px.x * 0.0075;
        self.pitch = (self.pitch + delta_px.y * 0.0075).clamp(-1.568, 1.568);
    }

    /// 沿屏幕平面平移（屏幕像素增量与视口高度）
    pub fn pan(&mut self, delta_px: Vec2, viewport_h: f32) {
        self.anim_goal = None;
        let world_h = 2.0 * self.distance * (self.fov_y_rad * 0.5).tan();
        let scale = world_h / viewport_h.max(1.0);
        let right = self.right();
        let up = self.up();
        self.target += (-right * delta_px.x + up * delta_px.y) * scale;
    }

    /// 滚轮缩放
    pub fn zoom(&mut self, scroll_delta: f32) {
        self.anim_goal = None;
        let factor = (-scroll_delta * 0.0018).exp().clamp(0.65, 1.55);
        self.distance = (self.distance * factor).clamp(0.5, 500_000.0);
    }

    /// 居中适应指定包围盒
    pub fn fit_bounds(&mut self, bounds: &Aabb, animate: bool) {
        if !bounds.is_valid() {
            return;
        }
        let center = bounds.center();
        let radius = (bounds.diagonal() * 0.5).max(1.0);
        let dist = (radius / (self.fov_y_rad * 0.5).sin()) * 1.18;
        if animate {
            self.anim_goal = Some((center, dist, self.yaw, self.pitch));
        } else {
            self.target = center;
            self.distance = dist;
            self.anim_goal = None;
        }
    }

    /// 平滑过渡到预设标准视图
    pub fn animate_to_preset(&mut self, preset: ViewPreset, bounds: Option<&Aabb>) {
        let (yaw, pitch) = preset.angles();
        let (target, dist) = if let Some(b) = bounds.filter(|b| b.is_valid()) {
            let radius = (b.diagonal() * 0.5).max(1.0);
            (b.center(), (radius / (self.fov_y_rad * 0.5).sin()) * 1.18)
        } else {
            (self.target, self.distance)
        };
        self.anim_goal = Some((target, dist, yaw, pitch));
    }

    /// 按自定义目标方位角平滑过渡（用于点击 ViewCube 任意面/棱/角）
    pub fn animate_to_angles(&mut self, yaw: f32, pitch: f32) {
        self.anim_goal = Some((self.target, self.distance, yaw, pitch.clamp(-1.568, 1.568)));
    }

    /// 推进平滑动画，返回 true 表示仍在动画中需继续请求重绘
    pub fn tick_animation(&mut self, dt_sec: f32) -> bool {
        let Some((gt, gd, gy, gp)) = self.anim_goal else {
            return false;
        };
        let t = (1.0 - (-dt_sec * 14.0).exp()).clamp(0.05, 1.0);
        self.target = self.target.lerp(gt, t);
        self.distance += (gd - self.distance) * t;

        // 角度最短路径插值
        let mut dy = (gy - self.yaw) % std::f32::consts::TAU;
        if dy > std::f32::consts::PI {
            dy -= std::f32::consts::TAU;
        } else if dy < -std::f32::consts::PI {
            dy += std::f32::consts::TAU;
        }
        self.yaw += dy * t;
        self.pitch += (gp - self.pitch) * t;

        let done = (self.target - gt).length() < 0.02
            && (self.distance - gd).abs() < 0.02
            && dy.abs() < 0.003
            && (self.pitch - gp).abs() < 0.003;
        if done {
            self.target = gt;
            self.distance = gd;
            self.yaw = gy;
            self.pitch = gp;
            self.anim_goal = None;
            false
        } else {
            true
        }
    }

    /// 屏幕局部像素坐标 (0..w, 0..h) 转换为世界空间 3D 射线
    pub fn screen_to_ray(&self, local_xy: Vec2, viewport_size: Vec2) -> Ray {
        let w = viewport_size.x.max(1.0);
        let h = viewport_size.y.max(1.0);
        let ndc_x = (local_xy.x / w) * 2.0 - 1.0;
        let ndc_y = 1.0 - (local_xy.y / h) * 2.0;

        let inv_vp = self.view_proj_matrix(w / h).inverse();
        let p_near_h = inv_vp * Vec4::new(ndc_x, ndc_y, 0.0, 1.0);
        let p_far_h = inv_vp * Vec4::new(ndc_x, ndc_y, 1.0, 1.0);
        let p_near = p_near_h.truncate() / p_near_h.w.max(1e-6);
        let p_far = p_far_h.truncate() / p_far_h.w.max(1e-6);

        match self.projection {
            ProjectionMode::Perspective => {
                let eye = self.eye_position();
                Ray::new(eye, p_far - eye)
            }
            ProjectionMode::Orthographic => Ray::new(p_near, p_far - p_near),
        }
    }

    /// 世界坐标 3D 点投影至视口局部屏幕坐标 (0..w, 0..h)
    pub fn world_to_screen(&self, world_pt: Vec3, viewport_size: Vec2) -> Option<Vec2> {
        let w = viewport_size.x.max(1.0);
        let h = viewport_size.y.max(1.0);
        let clip = self.view_proj_matrix(w / h) * Vec4::new(world_pt.x, world_pt.y, world_pt.z, 1.0);
        if clip.w <= 1e-5 {
            return None;
        }
        let ndc = clip.truncate() / clip.w;
        if ndc.z < 0.0 || ndc.z > 1.0 {
            return None;
        }
        Some(Vec2::new(
            (ndc.x * 0.5 + 0.5) * w,
            (0.5 - ndc.y * 0.5) * h,
        ))
    }
}
