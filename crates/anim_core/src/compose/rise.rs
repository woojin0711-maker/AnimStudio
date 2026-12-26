//! Opt-in, single recovery after a dip. A flat pelvis curve can still make
//! the knees extend twice while a foot is gathering. Invert the actual
//! hip-to-ankle distance using each leg's own two segment lengths.
use super::{blur, num, smoothstep};
use glam::Vec3;
use serde_json::{json, Value};

pub(super) struct Rise {
    from: usize,
    until: usize,
    amount: f32,
}

impl Rise {
    pub fn parse(v: &Value, duration: f32, fps: f32) -> Result<Option<Self>, String> {
        if v.is_null() {
            return Ok(None);
        }
        let from = num(&v["from"], "rise.from")?;
        let until = num(&v["until"], "rise.until")?;
        let amount = match v.get("amount") {
            None => 1.,
            Some(a) => num(a, "rise.amount")?,
        };
        if !(0.0..=1.).contains(&amount)
            || !(0.0..=duration).contains(&from)
            || !(from..=duration).contains(&until)
            || until - from < 0.15
            || (until * fps).round() - (from * fps).round() < 4.
        {
            return Err("rise는 동작 안에서 0.15초 이상이고 4프레임 이상인 from~until 구간과 세기 amount 0~1을 사용합니다.".into());
        }
        Ok(Some(Self {
            from: (from * fps).round() as usize,
            until: (until * fps).round() as usize,
            amount,
        }))
    }

    pub fn apply(
        &self,
        pelvis: &mut [Vec3],
        fps: f32,
        scale: f32,
        length: [[f32; 2]; 2],
        legs: impl Fn(usize, Vec3) -> [Vec3; 2],
    ) -> Result<Value, String> {
        let first = self.from;
        let last = self.until;
        let count = last - first + 1;
        if last >= pelvis.len() || length.iter().flatten().any(|&x| x < 1e-6 || !x.is_finite()) {
            return Err("rise를 적용하기 전에 두 다리의 길이와 동작 길이를 확인하세요.".into());
        }
        let sample: Vec<_> = (first..=last).map(|i| legs(i, pelvis[i])).collect();
        let mean = |i: usize, y: f32| {
            let mut angle = 0.;
            for (leg, [above, below]) in sample[i].iter().zip(length) {
                let d2 = (*leg + Vec3::Y * y).length_squared();
                angle += ((d2 - above * above - below * below) / (2. * above * below))
                    .clamp(-1., 1.)
                    .acos();
            }
            (angle * 0.5).to_degrees()
        };
        let low = mean(0, 0.);
        let high = mean(count - 1, 0.);
        let span = length
            .iter()
            .map(|v| v[0] + v[1])
            .fold(f32::INFINITY, f32::min);
        let cap = span * 0.045;
        let mut delta = vec![0.; count];
        let mut room = vec![(0., 0.); count];
        let mut limited = 0usize;
        if low > high + 1. && self.amount > 0. {
            for i in 1..count - 1 {
                let f = i as f32 / (count - 1) as f32;
                let desired = low + (high - low) * smoothstep(f);
                let mut a = -cap;
                let mut b = cap;
                for (v, [above, below]) in sample[i].iter().zip(length) {
                    // Neither push a planted leg through lockout, nor try to
                    // fold it beyond the triangle inequality. An input pose
                    // already near a limit can stay as it was.
                    let lateral = v.x * v.x + v.z * v.z;
                    let bounds = |l: f32| (l * l - lateral).max(0.).sqrt() - v.y;
                    a = a.max(bounds((above - below).abs() + span * 0.002).min(0.));
                    b = b.min(bounds((above + below) * 0.998).max(0.));
                    if v.y < 0.12 * span {
                        a = 0.;
                        b = 0.;
                    }
                }
                room[i] = (a, b);
                if mean(i, a) < desired - 0.1 || mean(i, b) > desired + 0.1 {
                    limited += 1;
                }
                for _ in 0..14 {
                    let middle = (a + b) * 0.5;
                    if mean(i, middle) > desired {
                        a = middle;
                    } else {
                        b = middle;
                    }
                }
                delta[i] = (a + b) * 0.5;
            }
        }
        // Smooth just the correction; neither the start and finish nor
        // the horizontal weight transfer and root motion can move.
        let eased = blur(&delta, (0.018 * fps).max(0.5));
        let mut peak = 0f32;
        for i in 1..count - 1 {
            let (a, b) = room[i];
            let fade = smoothstep(i.min(count - 1 - i) as f32 / (0.085 * fps));
            let y = eased[i].clamp(a, b) * self.amount * fade;
            pelvis[first + i].y += y;
            peak = peak.max(y.abs());
        }
        Ok(
            json!({"from_frame":first,"until_frame":last,"amount":self.amount,"before_deg":low,"after_deg":high,
            "max_shift_m":peak*scale,"limited_frames":limited,"applied":peak>1e-6}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_windows_and_zero_strength_leave_no_ambiguous_edit() {
        for v in [
            json!(false),
            json!({"from":0,"until":0.10}),
            json!({"from":0.4,"until":0.3}),
            json!({"from":0.4,"until":1.1}),
            json!({"from":0.4,"until":0.8,"amount":1.01}),
        ] {
            assert!(Rise::parse(&v, 1., 60.).is_err());
        }
        assert!(Rise::parse(&Value::Null, 1., 60.).unwrap().is_none());
        let cfg = Rise::parse(&json!({"from":0.2,"until":0.9,"amount":0.}), 1., 60.)
            .unwrap()
            .unwrap();
        let input: Vec<_> = (0..61)
            .map(|i| Vec3::Y * (0.76 + 0.002 * i as f32))
            .collect();
        let mut data = input.clone();
        let report = cfg
            .apply(&mut data, 60., 1., [[0.5; 2]; 2], |_, p| [p, p])
            .unwrap();
        assert_eq!(report["applied"], false);
        assert_eq!(input, data);
    }

    #[test]
    fn rolling_recovery_preserves_endpoints_and_unequal_leg_reach() {
        for fps in [30., 60., 120.] {
            let n = fps as usize;
            let mut body: Vec<_> = (0..=n)
                .map(|i| {
                    let t = i as f32 / fps;
                    let normal = smoothstep((t - 0.2) / 0.6);
                    Vec3::new(0.03 * t, 0.76 + 0.16 * normal, 0.4 * t)
                })
                .collect();
            let before = body.clone();
            let cfg = Rise::parse(&json!({"from":0.2,"until":0.8}), 1., fps)
                .unwrap()
                .unwrap();
            let sample = |i: usize, p: Vec3| {
                let x = ((i as f32 / fps - 0.5) / 0.3).clamp(-1., 1.);
                let foot = 0.045 * (1. - x * x).powi(2);
                [Vec3::new(0., p.y, 0.12), Vec3::new(0., p.y - foot, -0.18)]
            };
            let info = cfg
                .apply(&mut body, fps, 1., [[0.51, 0.47], [0.43, 0.54]], sample)
                .unwrap();
            assert_eq!(info["applied"], true);
            for (i, p) in body.iter().enumerate() {
                if i <= cfg.from || i >= cfg.until {
                    assert_eq!(*p, before[i]);
                }
                assert_eq!((p.x, p.z), (before[i].x, before[i].z));
                assert!((p.y - before[i].y).abs() <= 0.044);
                let [a, b] = sample(i, *p);
                assert!(a.length() < 0.98 && b.length() < 0.97);
            }
        }
    }
}
