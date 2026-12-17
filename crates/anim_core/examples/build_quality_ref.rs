//! Rebuilds `src/quality_ref.json` from joint tracks exported by a local analysis tool:
//! `cargo run --release -p anim_core --example build_quality_ref -- <tracks without extension>`.
//! Only percentiles are written; the tracks themselves stay on this machine.
//! It also checks the score: damaged copies of the reference clips must score lower.

use anim_core::quality::{features, score_motion, strike, Motion, Reference, JOINTS, METRICS};
use glam::Vec3;
use std::collections::BTreeMap;

type Damage = fn(&Motion, (usize, usize, usize)) -> Motion;

fn poses_only(m: &Motion, (s, p, e): (usize, usize, usize)) -> Motion {
    let n = m.len() - 1;
    let mut keys = vec![0, s / 2, s, p, e, (e + 20).min(n), n];
    keys.sort_unstable();
    keys.dedup();
    let mut out = m.clone();
    for w in keys.windows(2) {
        for (i, f) in out.iter_mut().enumerate().take(w[1]).skip(w[0]) {
            let t = (i - w[0]) as f32 / (w[1] - w[0]) as f32;
            let t = t * t * (3.0 - 2.0 * t);
            for (k, p) in f.iter_mut().enumerate() {
                *p = m[w[0]][k].lerp(m[w[1]][k], t);
            }
        }
    }
    out
}

fn smaller(m: &Motion, _: (usize, usize, usize)) -> Motion {
    m.iter().map(|f| std::array::from_fn(|k| m[0][k].lerp(f[k], 0.45))).collect()
}

fn freeze(m: &Motion, (s, ..): (usize, usize, usize)) -> Motion {
    let mut out = m[..=s].to_vec();
    out.extend(std::iter::repeat_n(m[s], 9));
    out.extend_from_slice(&m[s + 1..]);
    out
}

fn nailed(m: &Motion, _: (usize, usize, usize)) -> Motion {
    m.iter()
        .map(|f| {
            let d = f[1] - m[0][1];
            std::array::from_fn(|k| if matches!(k, 17 | 18 | 21 | 22) { m[0][k] } else { f[k] - d })
        })
        .collect()
}

fn slower(m: &Motion, _: (usize, usize, usize)) -> Motion {
    (0..m.len() * 2 - 1)
        .map(|i| std::array::from_fn(|k| m[i / 2][k].lerp(m[(i + 1) / 2][k], 0.5)))
        .collect()
}

fn main() {
    let base = std::env::args().nth(1).expect("tracks path without extension");
    let bytes = std::fs::read(format!("{base}.bin")).expect("read .bin");
    let data: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
    let mut clips: Vec<(String, Motion, (usize, usize))> = Vec::new();
    for line in std::fs::read_to_string(format!("{base}.jsonl")).expect("read .jsonl").lines() {
        let j: serde_json::Value = serde_json::from_str(line).unwrap();
        let mut hits: Vec<(usize, usize)> = j["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| (h[0].as_u64().unwrap() as usize, h[1].as_u64().unwrap() as usize))
            .collect();
        hits.sort_unstable();
        let height = j["height"].as_f64().unwrap_or(0.0);
        // Human-sized to large humanoids, one swing per clip.
        let (Some(first), Some(last)) = (hits.first(), hits.last()) else { continue };
        if !(1.2..4.0).contains(&height) || last.1 - first.0 > 14 {
            continue;
        }
        let (o, n) = (j["offset"].as_u64().unwrap() as usize, j["frames"].as_u64().unwrap() as usize);
        let m: Motion = (0..n)
            .map(|f| std::array::from_fn(|k| Vec3::from_slice(&data[o + (f * JOINTS + k) * 3..])))
            .collect();
        clips.push((j["chr"].as_str().unwrap().to_string(), m, *first));
    }
    clips.retain(|(_, m, h)| features(m, Some(*h)).is_some());
    let rows: Vec<_> = clips.iter().map(|(c, m, h)| (c, features(m, Some(*h)).unwrap().0)).collect();
    let mut per_chr: BTreeMap<&String, f64> = BTreeMap::new();
    for (c, _) in &rows {
        *per_chr.entry(c).or_default() += 1.0;
    }
    let mut percentiles = BTreeMap::new();
    for &(_, metric, ..) in METRICS {
        // Each character counts once, however many attacks it has. Some metrics only apply to
        // swings or to thrusts, so the count is of the clips that have this one.
        let mut having: BTreeMap<&String, f64> = BTreeMap::new();
        for (c, _) in rows.iter().filter(|(_, f)| f.contains_key(metric)) {
            *having.entry(c).or_default() += 1.0;
        }
        let mut v: Vec<(f64, f64)> =
            rows.iter().filter_map(|(c, f)| Some((*f.get(metric)?, 1.0 / having[c]))).collect();
        println!("{metric:18} {} clips, {} characters", v.len(), having.len());
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        let total: f64 = v.iter().map(|x| x.1).sum();
        let q = |p: f64| {
            let mut acc = 0.0;
            let hit = v.iter().find(|x| {
                acc += x.1;
                acc >= p * total
            });
            hit.unwrap_or(v.last().unwrap()).0
        };
        percentiles.insert(
            metric.to_string(),
            [0.05, 0.1, 0.25, 0.5, 0.75, 0.9, 0.95].map(|p| (q(p) * 1e4).round() / 1e4),
        );
    }
    let reference = Reference { clips: rows.len(), characters: per_chr.len(), percentiles };
    let out = concat!(env!("CARGO_MANIFEST_DIR"), "/src/quality_ref.json");
    std::fs::write(out, serde_json::to_string_pretty(&reference).unwrap()).unwrap();
    println!("reference: {} clips, {} characters", reference.clips, reference.characters);

    let damages: [(&str, Damage); 6] = [
        ("original", |m, _| m.clone()),
        ("poses + interpolation", poses_only),
        ("45% size", smaller),
        ("0.3 s freeze before strike", freeze),
        ("feet and pelvis nailed", nailed),
        ("twice as slow", slower),
    ];
    let mut originals: Vec<f64> = Vec::new();
    for (name, damage) in damages {
        let mut s: Vec<f64> = Vec::new();
        let mut groups: BTreeMap<&str, f64> = BTreeMap::new();
        for (_, m, h) in &clips {
            // The frozen and slowed clips move the hit, so the strike is searched again for all.
            let r = score_motion(&damage(m, strike(m, Some(*h))), None, &reference);
            s.push(r.as_ref().map_or(0.0, |r| r.total));
            for (g, v) in r.into_iter().flat_map(|r| r.groups) {
                *groups.entry(g).or_default() += v;
            }
        }
        if originals.is_empty() {
            originals = s.clone();
        }
        let worse = s.iter().zip(&originals).filter(|(a, b)| a < b).count();
        let count = s.len() as f64;
        s.sort_by(f64::total_cmp);
        let q = |p: f64| s[(p * (count - 1.0)) as usize];
        println!(
            "{name:28} p10 {:3.0}  p50 {:3.0}  p90 {:3.0}   worse than its original {:3.0}%   {}",
            q(0.1),
            q(0.5),
            q(0.9),
            100.0 * worse as f64 / count,
            groups.iter().map(|(g, v)| format!("{g} {:.0}", v / count)).collect::<Vec<_>>().join("  ")
        );
    }
}
