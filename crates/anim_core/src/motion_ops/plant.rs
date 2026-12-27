//! Plan both ankle targets against the same unedited pose, then lower their
//! shared pelvis once. A failed solve never partially writes the stack.
use super::*;
use crate::{
    ik::{knee_reach, solve_limb_with_limits},
    pose_tools::{bake_times, set_world_rotation},
};

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}
fn pos(w: &[Mat4], b: usize) -> Vec3 {
    w[b].w_axis.truncate()
}

pub(super) fn plant_pair(
    skeleton: &Skeleton,
    stack: &mut LayerStack,
    body: &Body,
    plants: &[(&DetectedFootPlant, usize, Vec3)],
    blend: f64,
    limits: bool,
) -> Result<PinResult, String> {
    let hub = body.hub.unwrap();
    let legs: Vec<_> = body.feet().collect();
    let mut bones = vec![hub];
    for leg in &legs {
        bones.extend(&leg.joints);
    }
    let mut times = bake_times(stack, &bones, 0., stack.duration());
    for (plant, ..) in plants {
        times.extend([plant.start_time, plant.end_time]);
    }
    crate::clip::dedup_sorted_times(&mut times, 1e-5);
    let mut goals = Vec::with_capacity(times.len());
    let mut drops = vec![0f32; times.len()];
    let frame = |t: f64| (t * stack.fps() as f64).round() as usize;
    for (i, &t) in times.iter().enumerate() {
        let w = skeleton.compute_world_matrices(&stack.evaluate(skeleton, t));
        let mut pair = [None; 2];
        for (side, leg) in legs.iter().enumerate() {
            let foot = leg.end();
            let Some((plant, sole, spot)) = plants
                .iter()
                .filter(|(p, ..)| p.bone_index == foot)
                .min_by(|(p, ..), (q, ..)| {
                    let distance = |p: &DetectedFootPlant| (p.start_time - t).max(t - p.end_time);
                    distance(p).total_cmp(&distance(q))
                })
            else {
                continue;
            };
            let outside = (plant.start_time - t).max(t - plant.end_time);
            let weight = if outside <= 1e-6 {
                1.
            } else if outside < blend {
                smooth((1. - outside / blend) as f32)
            } else {
                continue;
            };
            let ankle = pos(&w, foot);
            let target = ankle + (*spot - pos(&w, *sole)) * weight;
            let hip = pos(&w, leg.joints[0]);
            let knee = pos(&w, leg.joints[1]);
            let reach = knee_reach(hip.distance(knee), knee.distance(ankle));
            let offset = hip - target;
            let vertical = reach * reach - offset.with_y(0.).length_squared();
            if vertical <= 0. || offset.y < -vertical.sqrt() {
                return Err(format!(
                    "{}프레임 발 고정 위치에 닿을 수 없습니다. 고정 구간을 줄이세요.",
                    frame(t)
                ));
            }
            drops[i] = drops[i].max(offset.y - vertical.sqrt());
            pair[side] = Some(target);
        }
        goals.push(pair);
    }
    // A smooth upper envelope cannot dip below either leg's required drop.
    let radius = 0.15;
    let mut lowered = drops.clone();
    for (i, &drop) in drops.iter().enumerate().filter(|(_, x)| **x > 0.) {
        let mut spread = |center: f64| {
            let start = times.partition_point(|&t| t < center - radius);
            for (j, &t) in times
                .iter()
                .enumerate()
                .skip(start)
                .take_while(|(_, t)| **t <= center + radius)
            {
                lowered[j] =
                    lowered[j].max(drop * smooth((1. - (t - center).abs() / radius) as f32));
            }
        };
        spread(times[i]);
        if stack.base.looping {
            spread(times[i] - stack.duration());
            spread(times[i] + stack.duration());
        }
    }
    let limiter = limits.then(|| crate::anatomy::Limiter::new(skeleton));
    let mut result = PinResult::default();
    let mut next = stack.clone();
    let moved = lowered.iter().any(|&d| d > 0.);
    let active = |i: usize| lowered[i] > 0. || goals[i].iter().any(Option::is_some);
    for (i, &t) in times.iter().enumerate() {
        if !active(i) && !active(i.saturating_sub(1)) && !active((i + 1).min(times.len() - 1)) {
            continue;
        }
        let mut pose = stack.evaluate(skeleton, t);
        let before = pose.clone();
        let w = skeleton.compute_world_matrices(&pose);
        let parent = skeleton.bones[hub].parent.map_or(Mat4::IDENTITY, |b| w[b]);
        pose[hub].translation -= parent.inverse().transform_vector3(Vec3::Y * lowered[i]);
        if moved {
            next.set_bone_pose_at(skeleton, t, hub, pose[hub], 1e-5);
        }
        for (side, leg) in legs.iter().enumerate() {
            let affected = |j: usize| lowered[j] > 0. || goals[j][side].is_some();
            if !affected(i)
                && !affected(i.saturating_sub(1))
                && !affected((i + 1).min(times.len() - 1))
            {
                continue;
            }
            let foot = leg.end();
            if goals[i][side].is_some() || lowered[i] > 0. {
                let target = goals[i][side].unwrap_or_else(|| pos(&w, foot));
                let hip = pos(&w, leg.joints[0]);
                let knee = pos(&w, leg.joints[1]);
                let reach = knee_reach(hip.distance(knee), knee.distance(pos(&w, foot)));
                let origin = hip - Vec3::Y * lowered[i];
                let safe = origin + (target - origin).clamp_length_max(reach);
                pose = solve_limb_with_limits(skeleton, &pose, &leg.joints, safe, None, None, limiter.as_ref());
                set_world_rotation(
                    skeleton,
                    &mut pose,
                    foot,
                    w[foot].to_scale_rotation_translation().1,
                );
                if let Some(l) = &limiter { l.clamp(skeleton, &before, &mut pose, &[foot]); }
                result.frames += 1;
            }
            for &b in &leg.joints {
                next.set_bone_pose_at(skeleton, t, b, pose[b], 1e-5);
            }
        }
    }
    for (i, &t) in times.iter().enumerate().filter(|(i, _)| active(*i)) {
        let w = skeleton.compute_world_matrices(&next.evaluate(skeleton, t));
        for (side, leg) in legs.iter().enumerate() {
            let Some(goal) = goals[i][side] else { continue };
            let hip = pos(&w, leg.joints[0]);
            let knee = pos(&w, leg.joints[1]);
            let ankle = pos(&w, leg.end());
            let bend = (knee - hip).angle_between(ankle - knee).to_degrees();
            let miss = ankle.distance(goal) * crate::anatomy::physical_metres_per_unit(skeleton);
            if !bend.is_finite() || bend < 3. || !miss.is_finite() || miss > 0.01 {
                return Err(format!("{}프레임 {} 고정 실패 · 무릎 {bend:.1}도, 발 오차 {:.2}cm. 고정 구간이나 보폭을 줄이세요.",frame(t),skeleton.bones[leg.end()].name,miss*100.));
            }
            result.miss = result.miss.max(miss);
        }
    }
    *stack = next;
    Ok(result)
}
