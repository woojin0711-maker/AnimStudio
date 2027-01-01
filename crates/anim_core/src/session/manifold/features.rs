//! 30 Hz world-space descriptors. Missing landmarks propagate NaN until
//! the global missing mask or the complete-window filter is applied.
use super::*;
use glam::{DQuat as Q, DVec3 as V, EulerRot};
use std::{collections::HashMap, ops::Range};
const N: f64 = f64::NAN;
pub(super) struct Features {
    pub raw: [f64; 29],
    pub windows: Vec<(usize, [f64; 18])>,
    pub selected: usize,
    pub n: usize,
    pub h: f64,
    pub family: Option<&'static str>,
    pub speed_source: &'static str,
    pub looping: bool,
    pub height_m: f64,
    pub speed_p95_mps: f64,
    pub activity_pct: Option<f64>,
    pub extra_count: usize,
}

fn family(q: &Value, name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    let has = |list: &str| list.split('|').any(|s| name.contains(s));
    let angle = q["ground_angle"].as_f64().or(q["travel_angle"].as_f64());
    let attack = || {
        if has("thrust|stab|bayonet") {
            "attack_thrust"
        } else if has("jump|spin|whirl") {
            "attack_spin_jump"
        } else if has("heavy|smash|slam|overhead") {
            "attack_heavy"
        } else if has("light|quick") {
            "attack_light"
        } else {
            "attack_other"
        }
    };
    Some(match q["action"].as_str().unwrap_or("") {
        "run" | "sprint" => "run",
        "idle" => "idle",
        "thrust" => "attack_thrust",
        "slash" | "strike" | "kick" | "bite" | "attack" => attack(),
        "walk" => {
            if angle.is_some_and(|v| v.abs() > 135.) || (angle.is_none() && has("walk_bwd")) {
                "walk_bwd"
            } else {
                "walk_fwd"
            }
        }
        "side_step" => {
            if let Some(a) = angle.filter(|a| a.abs() > 1.) {
                // The intent uses positive angles to the right (-X).
                if a < 0. {
                    "strafe_left"
                } else {
                    "strafe_right"
                }
            } else if has("left") {
                "strafe_left"
            } else if has("right") {
                "strafe_right"
            } else {
                return None;
            }
        }
        "death" => "death",
        "hit" | "stagger" => "hit_stagger",
        "getup" | "knockdown" => "knockdown_getup",
        "backstep" => "backstep",
        "dodge" | "evade" => {
            if has("backstep|backhop") {
                "backstep"
            } else {
                "dodge_roll"
            }
        }
        "guard" | "parry" => "guard_parry",
        "cast" | "reload" => "cast_item",
        "" if has("walk_left") => "strafe_left",
        "" if has("walk_right") => "strafe_right",
        "" if has("walk_bwd") => "walk_bwd",
        "" if has("walk_fwd") => "walk_fwd",
        "" if has("run_") => "run",
        "" if has("death") => "death",
        "" if has("getup|knockdown") || name.starts_with("down_") => "knockdown_getup",
        "" if has("hit_|groggy|stagger") => "hit_stagger",
        "" if name.starts_with("idle") || has("rest_breath") => "idle",
        "" if has("backstep|backhop") => "backstep",
        "" if has("evade|dodge|roll_") => "dodge_roll",
        "" if has("guard|parry") => "guard_parry",
        "" if has("reload") || name.starts_with("cast") || name.starts_with("item") => "cast_item",
        "" if has("atk_|bite") => attack(),
        _ => return None,
    })
}

struct Track {
    bp: V,
    br: Q,
    p: Vec<V>,
    r: Vec<Q>,
}
// Finger motion contributes to the total only, like the other anatomical groups.
// Use local rotation and world displacement. Equal time steps cancel in the share.
fn extra(name: &str) -> bool {
    let name = name
        .rsplit([':', '|'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !matches!(name.as_str(), "root" | "master")
        && ![
            "finger", "thumb", "index", "middle", "ring", "pinky", "little", "ball", "hip", "chest",
            "pelvis", "spine", "neck", "head", "clavicle", "arm", "elbow", "wrist", "hand",
            "shoulder", "thigh", "calf", "foot", "toe", "ankle", "knee", "shin", "leg",
        ]
        .iter()
        .any(|part| name.contains(part))
}

fn activity_share(total: f64, other: f64, count: usize) -> Option<f64> {
    (count > 0 && total.is_finite() && total > 1e-12 && other.is_finite())
        .then(|| 100. * other / total)
}

fn sample(
    s: &Skeleton,
    st: &LayerStack,
    n: usize,
    h: f64,
) -> Result<(Vec<Track>, Option<f64>, usize), &'static str> {
    let mut table = HashMap::new();
    for (i, b) in s.bones.iter().enumerate() {
        let name = b
            .name
            .rsplit(':')
            .next()
            .unwrap()
            .to_ascii_lowercase()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect::<String>();
        if name.contains("wing")
            || ["front", "fore", "hind"].iter().any(|x| {
                name.split_once(x).is_some_and(|(_, tail)| {
                    ["leg", "foot", "paw"].iter().any(|p| tail.contains(p))
                })
            })
        {
            return Err("non_biped");
        }
        table.insert(name, i);
    }
    let find = |opts: &str| opts.split('|').find_map(|name| table.get(name).copied());
    let mut ids=vec![find("root|master|rootpos|armature").or_else(||s.bones.iter().position(|b|b.parent.is_none())),find("pelvis|hips|hip"),find("spine7|spine07|spine6|spine06|spine5|spine05|spine4|spine04|spine3|spine03|spine2|spine02|spine1|spine01|chest|spine"),find("head|head01")];
    for (side, word) in [("l", "left"), ("r", "right")] {
        for opts in [
            "clavicle|collarbone|shoulder",
            "upperarm|arm",
            "forearm|lowerarm",
            "hand",
            "thigh|upleg",
            "calf|lowerleg|shin",
            "foot|ankle",
        ] {
            ids.push(
                opts.split('|')
                    .find_map(|b| find(&format!("{side}{b}|{b}{side}|{word}{b}"))),
            );
        }
    }
    if [0, 1, 8, 10, 15].iter().any(|&i| ids[i].is_none()) {
        return Err("non_biped");
    }
    let world = |m: glam::Mat4| {
        if !m.is_finite() || m.determinant().abs() < 1e-12 {
            return Err("invalid_transform");
        }
        let (_, r, p) = m.to_scale_rotation_translation();
        if !r.is_finite() || r.length_squared() < 1e-12 {
            return Err("invalid_transform");
        }
        Ok((p.as_dvec3(), r.as_dquat().normalize()))
    };
    let bind = s.compute_world_matrices(&s.rest_pose());
    let mut tracks = Vec::new();
    for &id in &ids {
        let (bp, br) = if let Some(i) = id {
            world(bind[i])?
        } else {
            (V::NAN, Q::NAN)
        };
        tracks.push(Track {
            bp,
            br,
            p: Vec::with_capacity(n),
            r: Vec::with_capacity(n),
        });
    }
    let foot = tracks[10].bp.y;
    if ids[5].is_some() && tracks[7].bp.y < foot + 0.2 * (tracks[3].bp.y - foot).abs() {
        return Err("non_biped");
    }
    let extras: Vec<_> = s
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| Some(i) != ids[0] && extra(&b.name))
        .collect();
    let count = extras.iter().filter(|&&x| x).count();
    let mut previous = vec![(V::ZERO, Q::IDENTITY); extras.len()];
    let mut total = 0.;
    let mut other = 0.;
    let metres = crate::anatomy::physical_metres_per_unit(s) as f64;
    for i in 0..n {
        let t = if i == n - 1 {
            st.duration()
        } else {
            i as f64 * h
        };
        let pose = st.evaluate(s, t);
        let w = s.compute_world_matrices(&pose);
        for (j, matrix) in w.iter().enumerate() {
            let p = matrix.w_axis.truncate().as_dvec3() * metres;
            let r = pose[j].rotation.as_dquat().normalize();
            let (last, q) = previous[j];
            if i > 0 {
                let angle = 2. * r.dot(q).abs().min(1.).acos();
                let value = p.distance_squared(last) + angle * angle;
                total += value;
                if extras[j] {
                    other += value;
                }
            }
            previous[j] = (p, r);
        }
        for (tr, &id) in tracks.iter_mut().zip(&ids) {
            let (p, r) = if let Some(j) = id {
                world(w[j])?
            } else {
                (V::NAN, Q::NAN)
            };
            tr.p.push(p);
            tr.r.push(r);
        }
    }
    Ok((tracks, activity_share(total, other, count), count))
}
fn mean(a: impl IntoIterator<Item = f64>) -> f64 {
    let (mut s, mut n) = (0., 0.);
    for x in a {
        if !x.is_nan() {
            s += x;
            n += 1.
        }
    }
    s / n
}
fn max(a: &[f64]) -> f64 {
    a.iter().copied().fold(N, f64::max)
}
fn min(a: &[f64]) -> f64 {
    a.iter().copied().fold(N, f64::min)
}
fn width(a: &[f64]) -> f64 {
    max(a) - min(a)
}
fn peak(a: &[f64]) -> usize {
    let m = max(a);
    a.iter().position(|&x| x == m).unwrap_or(0)
}
fn percentile(mut a: Vec<f64>, p: f64) -> f64 {
    a.retain(|x| !x.is_nan());
    if a.is_empty() {
        return N;
    }
    a.sort_unstable_by(f64::total_cmp);
    let t = (a.len() - 1) as f64 * p;
    let k = t.floor() as usize;
    a[k] + (a[t.ceil() as usize] - a[k]) * t.fract()
}
fn p95(a: &[f64]) -> f64 {
    percentile(a.to_vec(), 0.95)
}
fn diff<T: Copy + std::ops::Sub<Output = T> + std::ops::Div<f64, Output = T>>(
    a: &[T],
    h: f64,
) -> Vec<T> {
    let mut out = Vec::with_capacity(a.len());
    out.push((a[1] - a[0]) / h);
    out.extend(a.windows(2).map(|p| (p[1] - p[0]) / h));
    out
}
fn norm(v: &[V]) -> Vec<f64> {
    v.iter().map(|x| x.length()).collect()
}
fn xz(p: V) -> V {
    V::new(p.x, 0., p.z)
}
fn unit(v: V) -> V {
    v / v.length().max(1e-10)
}
fn ldlj(a: &[V], h: f64) -> f64 {
    let v = max(&norm(&diff(a, h)));
    let j = diff(&diff(&diff(a, h)[1..], h)[1..], h);
    let z = (((a.len() - 1) as f64) * h).powi(3)
        * j[1..].iter().map(|v| v.length_squared()).sum::<f64>()
        * h
        / (v * v).max(1e-6);
    if z > 0. && v > 1e-7 {
        -z.ln()
    } else {
        N
    }
}
fn unwrap(mut a: Vec<f64>) -> Vec<f64> {
    let mut shift = 0.;
    let mut prev = a[0];
    for x in &mut a {
        let d = *x - prev;
        prev = *x;
        if d.abs() > std::f64::consts::PI {
            shift -= d.signum() * std::f64::consts::TAU
        }
        *x += shift;
    }
    a
}
fn relative(child: &Track, parent: &Track) -> Vec<Q> {
    parent
        .r
        .iter()
        .zip(&child.r)
        .map(|(a, b)| (parent.br * a.conjugate() * *b * child.br.conjugate()).normalize())
        .collect()
}
fn angle(dot: f64) -> f64 {
    2. * dot.abs().clamp(0., 1.).acos().to_degrees()
}
fn diameter(q: &[Q]) -> f64 {
    let mut d = N;
    for (i, a) in q.iter().enumerate() {
        for b in &q[..i] {
            d = d.min(a.dot(*b).abs())
        }
    }
    angle(d)
}
fn angular(q: &[Q], h: f64) -> Vec<f64> {
    let mut a = vec![0.];
    a.extend(q.windows(2).map(|w| angle(w[0].dot(w[1])) / h));
    a[0] = a[1];
    a
}
fn cross(a: &[f64], b: &[f64], lag: bool) -> f64 {
    let center = |x: &[f64]| {
        let m = mean(x.iter().copied());
        x.iter().map(|v| v - m).collect::<Vec<_>>()
    };
    let (a, b) = (center(a), center(b));
    let power = |x: &[f64]| x.iter().map(|v| v * v).sum::<f64>().sqrt();
    let den = power(&a) * power(&b);
    if !den.is_finite() || den < if lag { 1e-6 } else { 1e-8 } {
        return N;
    }
    let k = if lag { 6.min(a.len() / 3) } else { 0 } as isize;
    let c: Vec<_> = (-k..=k)
        .map(|d| {
            a.iter()
                .enumerate()
                .filter_map(|(i, x)| b.get((i as isize + d) as usize).map(|y| x * y))
                .sum()
        })
        .collect();
    if lag {
        peak(&c) as f64 - k as f64
    } else {
        c[0] / den
    }
}
struct Joint {
    bend: Vec<f64>,
    reverse: f64,
    swing: Vec<f64>,
    rot: Vec<Q>,
    av: Vec<f64>,
    flex: Vec<f64>,
}
fn joint(chain: &[Track], parent: &Track, pelvis: &Track, h: f64) -> Joint {
    let (u, j, w) = (&chain[0], &chain[1], &chain[2]);
    let mut bend = vec![];
    let mut swing = vec![];
    let mut axes = vec![];
    for i in 0..u.p.len() {
        let a = unit(j.p[i] - u.p[i]);
        let b = unit(w.p[i] - j.p[i]);
        bend.push(a.dot(b).clamp(-1., 1.).acos().to_degrees());
        axes.push(a.cross(b));
        // The reference computes swing only for a complete three-point chain.
        swing.push(if w.bp.is_finite() {
            let v = pelvis.br * pelvis.r[i].conjugate() * a;
            (-v.z).atan2(-v.y)
        } else {
            N
        });
    }
    let mut axis = unit(j.bp - u.bp).cross(unit(w.bp - j.bp));
    if axis.length() < 0.008 {
        let i = peak(&bend);
        axis = u.br * u.r[i].conjugate() * axes[i]
    }
    let mut reverse = N;
    if axis.length() > 1e-6 {
        let dir = u.br.conjugate() * unit(axis);
        for i in 0..bend.len() {
            reverse = reverse.min(if axes[i].dot(u.r[i] * dir) < 0. {
                -bend[i]
            } else {
                bend[i]
            })
        }
    }
    let rot = relative(u, parent);
    let av = angular(&rot, h);
    let flex = diff(&bend, h).into_iter().map(f64::abs).collect();
    Joint {
        bend,
        reverse,
        swing: unwrap(swing),
        rot,
        av,
        flex,
    }
}
fn starts(n: usize, center: usize) -> Vec<usize> {
    let all: Vec<_> = (0..)
        .map(|i| i as f64 * 7.5)
        .take_while(|&x| x < (n - 14) as f64)
        .map(|x| x.round_ties_even() as usize)
        .filter(|&x| x + 15 <= n)
        .collect();
    if all.len() <= 12 {
        return all;
    }
    let mut keep: [usize; 12] =
        std::array::from_fn(|i| ((i * (all.len() - 1)) as f64 / 11.).round_ties_even() as usize);
    let near = (0..all.len())
        .min_by_key(|&i| (all[i] + 7).abs_diff(center))
        .unwrap();
    let replace = (0..12).min_by_key(|&i| keep[i].abs_diff(near)).unwrap();
    keep[replace] = near;
    keep.into_iter().map(|i| all[i]).collect()
}

fn torso_to_limb_ratio(spin: f64, upper: f64) -> f64 {
    if upper.is_finite() {
        spin / upper.max(1.)
    } else {
        N
    }
}

pub(super) fn extract(s: &Skeleton, st: &LayerStack) -> Result<Features, &'static str> {
    let duration = st.duration();
    if !duration.is_finite() || duration <= 0. {
        return Err("too_short");
    }
    let n = ((duration * 30.).round_ties_even() as usize)
        .saturating_add(1)
        .max(2);
    if n < 15 {
        return Err("too_short");
    }
    if n > 1801 || n.saturating_mul(s.bones.len()) > 2_000_000 {
        return Err("budget_exceeded");
    }
    let h = duration / (n - 1) as f64;
    let q = st
        .motion_style
        .as_ref()
        .map(|v| &v["request"])
        .or_else(|| st.production_intent.as_ref().map(|v| &v["form"]["style"]))
        .unwrap_or(&Value::Null);
    if matches!(
        crate::motion_style::review_family(q["rig"].as_str()),
        "quadruped" | "winged" | "multiped" | "flying" | "nonhuman"
    ) {
        return Err("non_biped");
    }
    let family = family(q, &st.base.name);
    let (mut tracks, activity_pct, extra_count) = sample(s, st, n, h)?;
    let metres = crate::anatomy::physical_metres_per_unit(s) as f64;
    let height_m = width(
        &tracks[1..]
            .iter()
            .map(|tr| tr.bp.y * metres)
            .filter(|v| v.is_finite())
            .collect::<Vec<_>>(),
    );
    let range = |f: fn(&V) -> f64| width(&tracks[0].p.iter().map(f).collect::<Vec<_>>());
    let speed = q["ground_speed_mps"].as_f64().filter(|v| *v > 0.);
    let direction = match family {
        Some("run" | "walk_fwd") => V::Z,
        Some("walk_bwd") => -V::Z,
        Some("strafe_left") => V::X,
        Some("strafe_right") => -V::X,
        _ => V::ZERO,
    };
    let mut speed_source = if speed.is_some() {
        "root_motion"
    } else {
        "no_explicit_speed"
    };
    if let Some(v) =
        speed.filter(|_| direction != V::ZERO && range(|p| p.x).hypot(range(|p| p.z)) < 0.05)
    {
        for tr in &mut tracks {
            for (i, p) in tr.p.iter_mut().enumerate() {
                *p += direction * (i as f64 * h * v)
            }
        }
        speed_source = "ground_speed_mps";
    }
    let (root, pelvis, spine) = (&tracks[0], &tracks[1], &tracks[2]);
    let sides = [4, 11];
    let length = |offset: usize| {
        let x = mean(sides.map(|i| {
            let b = &tracks[i + offset..];
            b[0].bp.distance(b[1].bp) + b[1].bp.distance(b[2].bp)
        }));
        if x > 1e-5 {
            x
        } else {
            N
        }
    };
    let (leg, arm) = (length(4), length(1));
    let x: Vec<_> = root.p.iter().copied().map(xz).collect();
    let path = x.windows(2).map(|w| w[0].distance(w[1])).sum::<f64>();
    let v = diff(&x, h);
    let speed = norm(&v);
    let a = diff(&v, h);
    let acc: Vec<_> = norm(&a).iter().map(|x| x / 9.80665).collect();
    let py: Vec<_> = pelvis.p.iter().map(|p| p.y).collect();
    let pr = relative(pelvis, root);
    let sr = relative(spine, pelvis);
    let yaw: Vec<_> = unwrap(pr.iter().map(|r| r.to_euler(EulerRot::YXZ).0).collect())
        .iter()
        .map(|v| v.to_degrees())
        .collect();
    let rate: Vec<_> = diff(&yaw, h).into_iter().map(f64::abs).collect();
    let pv = angular(&pr, h);
    let sv = angular(&sr, h);
    let arms = sides.map(|i| {
        joint(
            &tracks[i + 1..],
            if tracks[i].bp.is_finite() {
                &tracks[i]
            } else {
                spine
            },
            pelvis,
            h,
        )
    });
    let legs = sides.map(|i| joint(&tracks[i + 4..], pelvis, pelvis, h));
    let hands = sides.map(|i| &tracks[i + 3].p);
    let hv = hands.map(|p| norm(&diff(p, h)));
    let hs: Vec<_> = (0..n).map(|i| hv[0][i].max(hv[1][i])).collect();
    let ua: Vec<_> = (0..n).map(|i| arms[0].av[i].max(arms[1].av[i])).collect();
    let hp = max(&hs);
    let hm = mean(hv.iter().flatten().copied());
    let center = if hp > 1e-6 { peak(&hs) } else { peak(&speed) };
    let lag = if hp > 1e-6 {
        let r = center.saturating_sub(12)..n.min(center + 13);
        let prox: Vec<_> = r.clone().map(|i| mean([pv[i], sv[i]])).collect();
        (cross(&prox, &ua[r.clone()], true) + cross(&ua[r.clone()], &hs[r], true)) * h * 1000.
    } else {
        N
    };
    let acts: Vec<_> = arms
        .iter()
        .chain(&legs)
        .flat_map(|j| [&j.av, &j.flex])
        .collect();
    let low = if acts.iter().any(|v| v.iter().any(|x| x.is_finite())) {
        mean(
            (0..n)
                .filter(|&i| speed[i] > 0.3)
                .map(|i| f64::from(mean(acts.iter().map(|v| v[i])) < 15.)),
        )
    } else {
        N
    };
    let feet = sides.map(|i| &tracks[i + 6].p);
    let stands = feet.map(|p| {
        let floor = p.iter().map(|v| v.y).fold(N, f64::min);
        p.iter().map(|v| v.y < floor + 0.05).collect::<Vec<_>>()
    });
    let slips = [0, 1].map(|j| {
        (0..n)
            .map(|i| {
                if i > 0 && stands[j][i] && stands[j][i - 1] {
                    xz(feet[j][i] - feet[j][i - 1]).length()
                } else {
                    N
                }
            })
            .collect::<Vec<_>>()
    });
    let (flight, double) = if feet[1][0].is_finite() {
        (
            mean((0..n).map(|i| f64::from(!stands[0][i] && !stands[1][i]))),
            (0..n)
                .map(|i| (slips[0][i] + slips[1][i]) * 0.5)
                .filter(|v| v.is_finite())
                .sum::<f64>(),
        )
    } else {
        (N, N)
    };
    let span = |j: &[Joint; 2], r: Range<usize>| {
        diameter(&j[0].rot[r.clone()]).max(diameter(&j[1].rot[r]))
    };
    let bend =
        |j: &[Joint; 2], r: Range<usize>| width(&j[0].bend[r.clone()]).max(width(&j[1].bend[r]));
    let knee = |r: Range<usize>| min(&legs[0].bend[r.clone()]).min(min(&legs[1].bend[r]));
    let jerk = |r: Range<usize>| mean(hands.map(|p| ldlj(&p[r.clone()], h)));
    let slip = |r: Range<usize>, p| {
        percentile(
            slips
                .iter()
                .flat_map(|x| x[r.clone()].iter().copied())
                .collect(),
            p,
        ) * 100.
    };
    let spin = diameter(&sr);
    let upper = span(&arms, 0..n);
    let kn = bend(&legs, 0..n);
    let raw = [
        duration,
        path / duration / leg,
        max(&acc),
        max(&norm(&diff(&a, h))),
        width(&py) / leg,
        width(&yaw),
        spin,
        p95(&sv),
        upper,
        p95(&arms[0].av).max(p95(&arms[1].av)),
        bend(&arms, 0..n),
        mean(arms[0].bend.iter().copied()),
        mean(arms[1].bend.iter().copied()),
        span(&legs, 0..n),
        kn,
        knee(0..n),
        hp / arm,
        mean([0, 1].map(|i| cross(&arms[i].swing, &legs[i].swing, false))),
        flight,
        double,
        mean([jerk(0..n), ldlj(&pelvis.p, h)]),
        lag,
        (spin + upper + kn) / max(&speed).max(0.25),
        torso_to_limb_ratio(spin, upper),
        hp / hm.max(0.001),
        low,
        slip(0..n, 0.9),
        arms[0].reverse.min(arms[1].reverse),
        legs[0].reverse.min(legs[1].reverse),
    ];
    if raw.iter().any(|v| v.is_infinite()) {
        return Err("invalid_transform");
    }
    if path < 0.001
        && width(&py) < 0.001
        && [5, 6, 8, 10, 13, 14]
            .iter()
            .all(|&i| raw[i].is_nan() || raw[i] < 0.5)
    {
        return Err("static_candidate");
    }
    let starts = starts(n, center);
    let selected = starts.len();
    let mut windows = vec![];
    for i in starts {
        let r = i..i + 15;
        let active = mean(
            acts.iter()
                .flat_map(|v| v[r.clone()].iter())
                .filter(|x| x.is_finite())
                .map(|&x| f64::from(x > 15.)),
        );
        let row = [
            mean(speed[r.clone()].iter().copied()) / leg,
            max(&speed[r.clone()]) / leg,
            p95(&acc[r.clone()]),
            width(&py[r.clone()]) / leg,
            p95(&rate[r.clone()]),
            diameter(&sr[r.clone()]),
            p95(&sv[r.clone()]),
            span(&arms, r.clone()),
            p95(&ua[r.clone()]),
            bend(&arms, r.clone()),
            mean(arms.iter().flat_map(|j| j.bend[r.clone()].iter().copied())),
            span(&legs, r.clone()),
            bend(&legs, r.clone()),
            knee(r.clone()),
            max(&hs[r.clone()]) / arm,
            jerk(r.clone()),
            slip(r, 0.5),
            active,
        ]
        .map(|x| x as f32 as f64);
        if row.iter().all(|x| x.is_finite()) {
            windows.push((i, row))
        }
    }
    if windows.is_empty() {
        return Err("no_complete_window");
    }
    Ok(Features {
        raw,
        height_m,
        speed_p95_mps: p95(&speed[1..])
            * if speed_source == "ground_speed_mps" {
                1.
            } else {
                metres
            },
        activity_pct,
        extra_count,
        windows,
        selected,
        n,
        h,
        family,
        speed_source,
        looping: st.base.looping
            || matches!(
                family,
                Some("idle" | "run" | "walk_fwd" | "walk_bwd" | "strafe_left" | "strafe_right")
            ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_is_a_share_not_a_score() {
        assert!(extra("phys_cape_c") && extra("chain_a_l_01") && extra("weapon_r"));
        for name in ["finger_l", "Thumb1", "index_01_r", "middle_l", "ring_03", "pinky",
                     "little", "ball_l", "hip", "hips", "chest", "arm_l"] {
            assert!(!extra(name), "{name}");
        }
        assert_eq!(activity_share(4., 1., 2), Some(25.));
        assert_eq!(activity_share(0., 0., 2), None);
        assert_eq!(activity_share(4., 0., 0), None);
    }
    #[test]
    fn missing_upper_arms_leave_torso_ratio_undefined() {
        let missing = [Q::NAN; 15];
        let upper = diameter(&missing).max(diameter(&missing));
        assert!(torso_to_limb_ratio(12., upper).is_nan());
        assert_eq!(torso_to_limb_ratio(12., 0.), 12.);
        assert_eq!(torso_to_limb_ratio(12., 4.), 3.);
    }
    #[test]
    fn locked_heading_precedes_clip_name() {
        assert_eq!(
            family(
                &json!({"action":"side_step","ground_angle":90}),
                "Walk_Left"
            ),
            Some("strafe_right")
        );
        assert_eq!(
            family(
                &json!({"action":"side_step","ground_angle":-90}),
                "Walk_Right"
            ),
            Some("strafe_left")
        );
        assert_eq!(family(&json!({}), "unknown"), None);
    }
    #[test]
    fn sample_boundaries() {
        assert_eq!(starts(15, 0), [0]);
        assert_eq!(starts(22, 0), [0]);
        assert_eq!(starts(23, 0), [0, 8]);
        assert_eq!(starts(45, 0), [0, 8, 15, 22, 30]);
        let s = starts(230, 52);
        assert_eq!(s.len(), 12);
        assert!(s.contains(&45));
        assert!(s.is_sorted());
    }
    #[test]
    fn wrapped_rotation_and_lag() {
        assert!((width(&unwrap(vec![3.1, -3.1])) - 0.08318530718).abs() < 1e-9);
        assert_eq!(
            cross(&[0., 1., 0., 0., 0., 0.], &[0., 0., 1., 0., 0., 0.], true),
            1.
        );
    }
}
