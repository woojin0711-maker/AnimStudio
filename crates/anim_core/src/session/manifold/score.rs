use super::{
    features::Features,
    pack::{ModelPack, Scale},
    *,
};
fn transform<const D: usize>(x: &[f64; D], s: &Scale) -> [f64; D] {
    std::array::from_fn(|i| {
        if x[i].is_nan() {
            0.
        } else {
            ((x[i] / s.unit[i]).asinh() - s.center[i]) / s.scale[i]
        }
    })
}
type Neighbors = [(f64, usize); 5];

// Four independent queries per SIMD group. Rows are visited in ascending order,
// so a tie never displaces the earlier row. No full distance matrix.
fn nearest(q: &[[f64; 18]], bank: &[[f32; 18]]) -> Vec<Neighbors> {
    use glam::DVec4;
    let groups: Vec<[DVec4; 18]> = q
        .chunks(4)
        .map(|g| {
            std::array::from_fn(|i| {
                DVec4::from_array(std::array::from_fn(|j| g[j.min(g.len() - 1)][i]))
            })
        })
        .collect();
    let mut best = vec![[(f64::INFINITY, usize::MAX); 5]; q.len()];
    for (block, rows) in bank.chunks(256).enumerate() {
        for (k, row) in rows.iter().enumerate() {
            let a = row.map(f64::from);
            for (g, top) in groups.iter().zip(best.chunks_mut(4)) {
                let mut d = DVec4::ZERO;
                for i in 0..18 {
                    let v = g[i] - DVec4::splat(a[i]);
                    d += v * v
                }
                for (r, x) in top.iter_mut().zip(d.to_array()) {
                    if x < r[4].0 {
                        let mut i = 4;
                        while i > 0 && x < r[i - 1].0 {
                            r[i] = r[i - 1];
                            i -= 1
                        }
                        r[i] = (x, block * 256 + k);
                    }
                }
            }
        }
    }
    best
}
fn top<const D: usize>(values: &[f64; D], valid: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut ids: Vec<_> = (0..D).filter(|&i| valid(i)).collect();
    ids.sort_by(|&i, &j| values[j].total_cmp(&values[i]));
    ids.truncate(2);
    ids
}
fn tier(x: f64, [low, high]: [f64; 2], labels: [&'static str; 3]) -> &'static str {
    labels[usize::from(x >= low) + usize::from(x >= high)]
}

fn band_state(value: f64, band: Option<&pack::Band>) -> &'static str {
    if !value.is_finite() {
        return "missing";
    }
    match band {
        None => "no_reference",
        Some(b) if b.n < 20 => "small_sample",
        Some(b) if value < b.p05 => "low",
        Some(b) if value > b.p95 => "high",
        _ => "within",
    }
}

fn conditions(f: &Features, reference: Option<&pack::Reference>) -> Value {
    let mut out = json!({"advisory_only": true, "state": "no_reference",
        "family": f.family, "height_m": f.height_m, "duration_s": f.raw[0],
        "root_speed_p95_mps": f.speed_p95_mps});
    let mut cell = None;
    if let Some(r) = reference {
        if let Some(family) = f
            .family
            .filter(|_| f.height_m >= 0.1 && f.speed_p95_mps.is_finite())
        {
            let body = if f.height_m >= r.giant_m {
                "biped_giant"
            } else {
                "biped_humanoid"
            };
            let duration = tier(f.raw[0], r.duration_s, ["short", "medium", "long"]);
            let speed = tier(f.speed_p95_mps, r.speed_mps, ["still", "slow", "fast"]);
            let key = format!("{body}/{family}/{duration}/{speed}");
            cell = r.cells.get(&key);
            out["key"] = json!(key);
            out["state"] = json!(if cell.is_some() {
                "matched"
            } else {
                "no_match"
            });
        } else {
            out["state"] = json!("unknown_condition");
        }
    }
    let axes: Vec<_> = [20, 8, 10, 6, 13, 14].into_iter().map(|i| {
        let id = GLOBAL[i];
        let b = cell.and_then(|v| v.get(id));
        let raw = f.raw[i];
        let range = b.filter(|v| v.n >= 20).map(|v| [v.p05, v.p95]);
        json!({"id":id, "raw":raw, "n":b.map(|v| v.n), "range":range, "state":band_state(raw,b)})
    }).collect();
    out["axes"] = json!(axes);
    out
}

pub(super) fn analyze(f: Features, p: &ModelPack) -> Result<Value, &'static str> {
    let cfg = &p.config;
    let q: Vec<_> = f
        .windows
        .iter()
        .map(|(_, x)| transform(x, &cfg.wsc))
        .collect();
    let z = transform(&f.raw, &cfg.sc);
    if !q.iter().flatten().chain(&z).all(|x| x.is_finite()) {
        return Err("pack_invalid");
    }
    let best = nearest(&q, &p.anchors);
    let mut worst = -1.;
    let mut m4 = Value::Null;
    for (i, r) in best.iter().enumerate() {
        let score = r.iter().map(|x| x.0.sqrt()).sum::<f64>() / 5.;
        if !score.is_finite() {
            return Err("pack_invalid");
        }
        if score <= worst {
            continue;
        }
        worst = score;
        let rms: [f64; 18] = std::array::from_fn(|j| {
            (r.iter()
                .map(|&(_, k)| (q[i][j] - p.anchors[k][j] as f64).powi(2))
                .sum::<f64>()
                / 5.)
                .sqrt()
        });
        let axes: Vec<_> = top(&rms, |_| true)
            .iter()
            .map(|&j| json!({"id":LOCAL[j],"rms_z":rms[j]}))
            .collect();
        let start = f.windows[i].0;
        m4 = json!({"score":score,"above_reference":score>cfg.thresholds[3],"start_sample":start,"start_s":start as f64*f.h,"last_sample_s":(start+14) as f64*f.h,"axes":axes});
    }
    let mut m2 = Value::Null;
    if let Some((family, model)) = f.family.and_then(|s| cfg.family.get(s).map(|m| (s, m))) {
        let d: [f64; 29] = std::array::from_fn(|i| z[i] - model.mu[i]);
        let c: [f64; 29] =
            std::array::from_fn(|i| d[i] * (0..29).map(|j| d[j] * model.inv[j][i]).sum::<f64>());
        let sum = c.iter().sum::<f64>();
        if !sum.is_finite() {
            return Err("pack_invalid");
        }
        let score = sum.max(0.).sqrt();
        let missing: Vec<_> = (0..29)
            .filter(|&i| f.raw[i].is_nan())
            .map(|i| GLOBAL[i])
            .collect();
        let mut axes = vec![];
        for i in top(&c, |i| f.raw[i].is_finite() && c[i] > 0.) {
            let center = cfg.sc.unit[i] * (model.mu[i] * cfg.sc.scale[i] + cfg.sc.center[i]).sinh();
            if !center.is_finite() {
                return Err("pack_invalid");
            }
            axes.push(json!({"id":GLOBAL[i],"raw":f.raw[i],"center":center,"contribution":c[i]}));
        }
        m2 = json!({"family":family,"score":score,"above_reference":score>cfg.thresholds[1],"missing":missing,"axes":axes});
    }
    let mut notes = vec!["human_review_required"];
    if f.looping {
        notes.insert(0, "duration_sensitive")
    }
    let mut out = status(if m2.is_null() { "partial" } else { "ready" }, None);
    let valid = f.windows.len();
    out["pack_id"] = json!(p.id);
    out["sample_count"] = json!(f.n);
    out["speed_source"] = json!(f.speed_source);
    out["windows"] = json!({"selected":f.selected,"valid":valid,"dropped":f.selected-valid});
    out["fixed_metrics"] = conditions(&f, cfg.conditions_v1.as_ref());
    out["auxiliary_activity"] = json!({"advisory_only":true,
        "bones":f.extra_count, "share_pct":f.activity_pct,
        "reference_pct":cfg.conditions_v1.as_ref().map(|r| r.activity_pct)});
    out["m4"] = m4;
    out["m2"] = m2;
    out["notes"] = json!(notes);
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn boundaries_and_missing_evidence_do_not_invent_outliers() {
        for (x, expected) in [(0., "a"), (1., "b"), (2., "c")] {
            assert_eq!(tier(x, [1., 2.], ["a", "b", "c"]), expected);
        }
        let mut b = pack::Band {
            n: 19,
            p05: 1.,
            p95: 2.,
        };
        assert_eq!(band_state(3., Some(&b)), "small_sample");
        b.n = 20;
        for (v, state) in [
            (0., "low"),
            (1., "within"),
            (2., "within"),
            (3., "high"),
            (f64::NAN, "missing"),
        ] {
            assert_eq!(band_state(v, Some(&b)), state);
        }
        assert_eq!(band_state(0., None), "no_reference");
    }
    #[test]
    fn exact_across_blocks_and_ties() {
        let mut bank = vec![[2.; 18]; 258];
        bank[256] = [1.; 18];
        bank[257] = [0.; 18];
        for n in [1, 6, 12] {
            let rows = nearest(&vec![[0.; 18]; n], &bank);
            assert_eq!(
                rows,
                vec![[(0., 257), (18., 256), (72., 0), (72., 1), (72., 2)]; n]
            )
        }
    }
    #[test]
    fn normalization_and_missing() {
        let s = Scale {
            unit: vec![2.; 2],
            center: vec![0.25; 2],
            scale: vec![3.; 2],
        };
        assert_eq!(
            transform(&[2., f64::NAN], &s),
            [(1f64.asinh() - 0.25) / 3., 0.]
        );
    }
}
