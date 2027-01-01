//! Pose sampling and hit tests in viewport point coordinates, independent of egui and GPU state.
use super::{
    pick_bone_2d, pick_bones_in_rect_2d, AttachedProp, GhostSettings, GhostStepMode, LayerStack,
    Mat4, Vec2, KEY_EPS,
};
use anim_core::{Skeleton, Transform};

pub(super) fn ghost_times(
    gs: &GhostSettings,
    st: &LayerStack,
    play_time: f64,
    props: &[AttachedProp],
    active_stack: Option<usize>,
) -> (Vec<f64>, Vec<f64>) {
    let dur = st.duration();
    let fps = st.fps().max(1.0) as f64;
    let step_dt = (gs.frame_step.max(1) as f64) / fps;

    let mut before_times: Vec<f64> = Vec::new();
    let mut after_times: Vec<f64> = Vec::new();
    match gs.mode {
        GhostStepMode::Frames => {
            for k in 1..=gs.before_count {
                let t = play_time - k as f64 * step_dt;
                if t >= -1e-5 {
                    before_times.push(t.max(0.0));
                }
            }
            for k in 1..=gs.after_count {
                let t = play_time + k as f64 * step_dt;
                if t <= dur + 1e-5 {
                    after_times.push(t.min(dur));
                }
            }
        }
        GhostStepMode::Keys => {
            let mut keys = st.active_clip().all_key_times();
            for p in props.iter().filter(|p| p.visible) {
                for track in p.tracks.iter().filter(|tr| Some(tr.clip) == active_stack) {
                    keys.extend(track.keys.iter().map(|k| k.0));
                }
            }
            keys.sort_by(f64::total_cmp);
            keys.dedup_by(|a, b| (*a - *b).abs() < KEY_EPS);
            for &kt in keys
                .iter()
                .rev()
                .filter(|&&t| t < play_time - KEY_EPS)
                .take(gs.before_count)
            {
                before_times.push(kt);
            }
            for &kt in keys
                .iter()
                .filter(|&&t| t > play_time + KEY_EPS)
                .take(gs.after_count)
            {
                after_times.push(kt);
            }
        }
    }

    (before_times, after_times)
}

pub(super) fn trail_targets(selected: &[usize], primary: Option<usize>) -> Vec<usize> {
    if !selected.is_empty() {
        selected.iter().copied().take(16).collect()
    } else {
        primary.into_iter().collect()
    }
}

/// During playback or preview the displayed matrices may differ from the editable pose.
pub(super) fn gizmo_origin(
    skeleton: &Skeleton,
    pose: &[Transform],
    displayed: &[Mat4],
    resample: bool,
) -> Vec<Mat4> {
    if resample {
        skeleton.compute_world_matrices(pose)
    } else {
        displayed.to_vec()
    }
}

/// The viewport picks only the bones it draws: `world_mats` cut to those, with their real indices.
fn shown_bones(world_mats: &[Mat4], visible: Option<&[bool]>) -> (Vec<usize>, Vec<Mat4>) {
    (0..world_mats.len())
        .filter(|&i| visible.is_none_or(|v| v.get(i).copied().unwrap_or(true)))
        .map(|i| (i, world_mats[i]))
        .unzip()
}

#[derive(Clone, Copy)]
pub(super) struct Projection {
    pub origin: Vec2,
    pub size: Vec2,
    pub view_proj: Mat4,
}

impl Projection {
    pub fn pick(self, position: Vec2, world: &[Mat4], visible: Option<&[bool]>) -> Option<usize> {
        let (ids, mats) = shown_bones(world, visible);
        pick_bone_2d(
            position,
            self.origin,
            self.size,
            self.view_proj,
            &mats,
            18.0,
        )
        .map(|k| ids[k])
    }

    pub fn box_pick(
        self,
        a: Vec2,
        b: Vec2,
        world: &[Mat4],
        visible: Option<&[bool]>,
    ) -> Vec<usize> {
        let (ids, mats) = shown_bones(world, visible);
        pick_bones_in_rect_2d(a, b, self.origin, self.size, self.view_proj, &mats)
            .into_iter()
            .map(|k| ids[k])
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anim_core::{create_builtin_weapon_prop, BuiltinPropKind, Clip, OrbitCamera};
    use glam::Vec3;

    #[test]
    fn ghosts_use_frame_rate_and_only_visible_active_prop_keys() {
        for fps in [30., 60.] {
            let mut stack = LayerStack::from_base(Clip::new_empty("test", 2., fps));
            let mut settings = GhostSettings {
                before_count: 2,
                after_count: 2,
                frame_step: 1,
                ..Default::default()
            };
            let step = 1. / fps as f64;
            let (before, after) = ghost_times(&settings, &stack, step, &[], Some(0));
            assert_eq!(before, [0.]);
            assert_eq!(after, [2. * step, 3. * step]);
            settings.mode = GhostStepMode::Keys;
            for time in [0.5, 1., 1.5] {
                stack
                    .base
                    .set_bone_key(0, time, Transform::IDENTITY, KEY_EPS);
            }
            let mut prop = create_builtin_weapon_prop(BuiltinPropKind::Sword, 0);
            prop.set_local(None, Transform::IDENTITY, Some((0, 0.75)));
            prop.set_local(None, Transform::IDENTITY, Some((1, 1.25)));
            let times = |p: &AttachedProp| {
                ghost_times(&settings, &stack, 1., std::slice::from_ref(p), Some(0))
            };
            assert_eq!(times(&prop), (vec![0.75, 0.5], vec![1.5]));
            prop.visible = false;
            assert_eq!(times(&prop), (vec![0.5], vec![1.5]));
        }
    }

    #[test]
    fn click_and_reversed_marquee_return_original_visible_indices() {
        let camera = OrbitCamera {
            target: Vec3::ZERO,
            yaw: 0.,
            pitch: 0.,
            distance: 3.,
            ..Default::default()
        };
        let projection = Projection {
            origin: Vec2::new(23., 37.),
            size: Vec2::new(800., 600.),
            view_proj: camera.view_proj(800. / 600.),
        };
        let world = [
            Mat4::IDENTITY,
            Mat4::from_translation(Vec3::X * 3.),
            Mat4::IDENTITY,
        ];
        let center = projection.origin + projection.size * 0.5;
        let visible = Some(&[false, true, true][..]);
        assert_eq!(projection.pick(center, &world, visible), Some(2));
        let radius = Vec2::splat(12.);
        assert_eq!(
            projection.box_pick(center + radius, center - radius, &world, visible),
            [2]
        );
        assert_eq!(projection.pick(center, &world, Some(&[false; 3])), None);
        assert_eq!(trail_targets(&[], Some(7)), [7]);
        assert_eq!(
            trail_targets(&(0..24).collect::<Vec<_>>(), Some(20)),
            (0..16).collect::<Vec<_>>()
        );
    }
}
