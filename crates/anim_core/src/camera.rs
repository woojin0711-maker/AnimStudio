use glam::{Mat4, Vec3};

#[derive(Debug, Clone)]
pub struct OrbitCamera {
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub fov_y_rad: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        Self {
            target: Vec3::new(0.0, 0.9, 0.0),
            yaw: 0.35,
            pitch: 0.18,
            distance: 3.2,
            fov_y_rad: 45.0_f32.to_radians(),
            near: 0.02,
            far: 200.0,
        }
    }
}

impl OrbitCamera {
    pub fn eye(&self) -> Vec3 {
        let cos_p = self.pitch.cos();
        let offset = Vec3::new(
            self.yaw.sin() * cos_p,
            self.pitch.sin(),
            self.yaw.cos() * cos_p,
        ) * self.distance;
        self.target + offset
    }

    pub fn view_matrix(&self) -> Mat4 {
        glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Y)
    }

    pub fn proj_matrix(&self, aspect: f32) -> Mat4 {
        glam::camera::rh::proj::directx::perspective(
            self.fov_y_rad,
            aspect.max(0.01),
            self.near,
            self.far,
        )
    }

    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.proj_matrix(aspect) * self.view_matrix()
    }

    pub fn frame_bounds(&mut self, min: Vec3, max: Vec3) {
        let center = (min + max) * 0.5;
        let extent = (max - min) * 0.5;
        let radius = extent.length().max(0.25);
        self.target = center;
        self.yaw = 0.35;
        self.pitch = 0.18;
        let half_fov = (self.fov_y_rad * 0.5).max(0.1);
        self.distance = (radius / half_fov.sin()) * 1.15;
        self.near = (self.distance * 0.005).clamp(0.005, 0.1);
        self.far = (self.distance * 50.0).max(100.0);
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(-1.45, 1.45);
    }

    pub fn pan(&mut self, dx: f32, dy: f32) {
        let forward = (self.target - self.eye()).normalize_or_zero();
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let up = right.cross(forward).normalize_or_zero();
        let scale = self.distance * 0.0015;
        self.target += (-right * dx + up * dy) * scale;
    }

    pub fn zoom(&mut self, delta: f32) {
        let factor = (1.0 - delta * 0.0015).clamp(0.5, 1.5);
        self.distance = (self.distance * factor).clamp(0.15, 150.0);
    }
}
