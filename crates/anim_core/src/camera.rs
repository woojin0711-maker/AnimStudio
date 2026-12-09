use glam::{Mat4, Vec2, Vec3, Vec4};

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

pub fn project_point(
    world_pos: Vec3,
    view_proj: Mat4,
    rect_min: Vec2,
    rect_size: Vec2,
) -> Option<(Vec2, f32)> {
    if rect_size.x <= 1.0 || rect_size.y <= 1.0 {
        return None;
    }
    let clip = view_proj * Vec4::new(world_pos.x, world_pos.y, world_pos.z, 1.0);
    if clip.w <= 1e-5 {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    if !(0.0..=1.0).contains(&ndc.z) {
        return None;
    }
    let sx = rect_min.x + (ndc.x * 0.5 + 0.5) * rect_size.x;
    let sy = rect_min.y + (0.5 - ndc.y * 0.5) * rect_size.y;
    Some((Vec2::new(sx, sy), ndc.z))
}

pub fn screen_ray(
    screen_pos: Vec2,
    rect_min: Vec2,
    rect_size: Vec2,
    view_proj: Mat4,
) -> Option<(Vec3, Vec3)> {
    if rect_size.x <= 1.0 || rect_size.y <= 1.0 || view_proj.determinant().abs() < 1e-10 {
        return None;
    }
    let inv_vp = view_proj.inverse();
    let nx = ((screen_pos.x - rect_min.x) / rect_size.x) * 2.0 - 1.0;
    let ny = 1.0 - ((screen_pos.y - rect_min.y) / rect_size.y) * 2.0;

    let near_clip = inv_vp * Vec4::new(nx, ny, 0.0, 1.0);
    let far_clip = inv_vp * Vec4::new(nx, ny, 1.0, 1.0);
    if near_clip.w.abs() < 1e-6 || far_clip.w.abs() < 1e-6 {
        return None;
    }
    let near_w = near_clip.truncate() / near_clip.w;
    let far_w = far_clip.truncate() / far_clip.w;
    let dir = (far_w - near_w).normalize_or_zero();
    if dir.length_squared() < 1e-6 {
        return None;
    }
    Some((near_w, dir))
}

pub fn pick_bone_2d(
    cursor: Vec2,
    rect_min: Vec2,
    rect_size: Vec2,
    view_proj: Mat4,
    world_mats: &[Mat4],
    max_px: f32,
) -> Option<usize> {
    let mut best: Option<(usize, f32, f32)> = None;
    for (i, mat) in world_mats.iter().enumerate() {
        let pos = mat.transform_point3(Vec3::ZERO);
        let Some((sp, z)) = project_point(pos, view_proj, rect_min, rect_size) else {
            continue;
        };
        let dist = sp.distance(cursor);
        if dist > max_px {
            continue;
        }
        match best {
            None => best = Some((i, dist, z)),
            Some((_, best_dist, best_z)) => {
                // Prefer shallower depth on near ties (within 4px), otherwise closest in screen space
                if (dist - best_dist).abs() <= 4.0 {
                    if z < best_z {
                        best = Some((i, dist, z));
                    }
                } else if dist < best_dist {
                    best = Some((i, dist, z));
                }
            }
        }
    }
    best.map(|b| b.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_project_and_pick_bone() {
        let cam = OrbitCamera {
            target: Vec3::new(0.0, 1.0, 0.0),
            yaw: 0.0,
            pitch: 0.0,
            distance: 3.0,
            ..Default::default()
        };
        let rect_min = Vec2::ZERO;
        let rect_size = Vec2::new(800.0, 600.0);
        let vp = cam.view_proj(800.0 / 600.0);

        let (sp, z) = project_point(Vec3::new(0.0, 1.0, 0.0), vp, rect_min, rect_size)
            .expect("target projects inside screen");
        assert!((sp.x - 400.0).abs() < 1.0 && (sp.y - 300.0).abs() < 1.0);
        assert!(z > 0.0 && z < 1.0);

        let (ray_o, ray_d) = screen_ray(sp, rect_min, rect_size, vp).expect("ray");
        let to_target = (Vec3::new(0.0, 1.0, 0.0) - ray_o).normalize();
        assert!(ray_d.dot(to_target) > 0.999);

        let mats = vec![
            Mat4::from_translation(Vec3::new(0.0, 0.0, 0.0)),
            Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0)),
        ];
        assert_eq!(pick_bone_2d(sp, rect_min, rect_size, vp, &mats, 16.0), Some(1));
    }
}
