//! Advisory only. Nothing here is part of a project, gate or export receipt.
mod features;
mod pack;
mod score;
use super::{json, AnimSession, LayerStack, Value};
use crate::skeleton::Skeleton;
use std::{
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

pub const GLOBAL: [&str; 29] = [
    "duration_s",
    "root_speed_norm",
    "root_accel_peak_g",
    "root_jerk_peak",
    "pelvis_bob_norm",
    "pelvis_yaw_rom_deg",
    "spine_rom_deg",
    "spine_vel_p95_dps",
    "upperarm_rom_max",
    "upperarm_vel_p95_dps",
    "elbow_rom_max",
    "elbow_mean_l",
    "elbow_mean_r",
    "thigh_rom_max",
    "knee_rom_max",
    "knee_min_deg",
    "hand_speed_norm",
    "arm_leg_antiphase_r_mean",
    "flight_frac",
    "double_stance_slide_m",
    "ldlj_mean",
    "proximal_distal_lag_ms",
    "energy_coupling_ratio",
    "torso_to_limb_ratio",
    "ballistic_peak_to_mean",
    "low_activity_frac",
    "stance_foot_slip_p90_cm30",
    "elbow_reverse_min_deg",
    "knee_reverse_min_deg",
];
pub const LOCAL: [&str; 18] = [
    "root_v_norm_mean",
    "root_v_norm_peak",
    "root_a_g_p95",
    "pelvis_bob_norm",
    "pelvis_yaw_rate_p95",
    "spine_rom",
    "spine_vel_p95",
    "upperarm_rom_max",
    "upperarm_vel_p95",
    "elbow_rom_max",
    "elbow_mean",
    "thigh_rom_max",
    "knee_rom_max",
    "knee_min",
    "hand_v_norm_peak",
    "ldlj_win",
    "stance_slip_cm30",
    "active_joint_frac",
];

fn status(state: &str, reason: Option<&str>) -> Value {
    let mut v = json!({"schema":"manifold-advisory/1","advisory_only":true,"state":state,"detail_tool":"analyze_manifold","m4":null,"m2":null,"notes":["human_review_required"]});
    if let Some(r) = reason {
        v["reason"] = json!(r)
    }
    v
}
fn failure(why: &str) -> Value {
    status(
        match why {
            "pack_missing" | "pack_invalid" | "budget_exceeded" => "unavailable",
            _ => "unsupported",
        },
        Some(why),
    )
}
const BUDGET: Duration = Duration::from_secs(5);
struct Job {
    generation: pack::Generation,
    stack: LayerStack,
    skeleton: Skeleton,
    result: Mutex<Option<Value>>,
    ready: Condvar,
}
impl Job {
    fn matches(&self, g: &pack::Generation, s: &Skeleton, st: &LayerStack) -> bool {
        self.generation == *g
            && self.stack == *st
            && self.skeleton.fbx_frames == s.fbx_frames
            && self.skeleton.bones.len() == s.bones.len()
            && self.skeleton.bones.iter().zip(&s.bones).all(|(a, b)| {
                a.name == b.name
                    && a.parent == b.parent
                    && a.rest_local == b.rest_local
                    && a.inverse_bind == b.inverse_bind
            })
    }
    fn run(&self) -> Result<Value, &'static str> {
        let start = Instant::now();
        let p = pack::load(&self.generation)?;
        let f = features::extract(&self.skeleton, &self.stack)?;
        let out = score::analyze(f, &p)?;
        if start.elapsed() > BUDGET {
            return Err("budget_exceeded");
        }
        if pack::generation()? != self.generation {
            return Err("pack_invalid");
        }
        Ok(out)
    }
    fn get(
        g: pack::Generation,
        s: &Skeleton,
        st: &LayerStack,
    ) -> Result<(Arc<Self>, Option<Value>), &'static str> {
        // Bound the number of live snapshots, including work in progress.
        static JOBS: Mutex<Vec<Arc<Job>>> = Mutex::new(Vec::new());
        let mut jobs = JOBS.lock().map_err(|_| "budget_exceeded")?;
        let mut last_failure = None;
        if let Some(i) = jobs.iter().position(|j| j.matches(&g, s, st)) {
            // A transient read failure or timeout need not change the pack generation.
            last_failure = jobs[i]
                .result
                .lock()
                .map_err(|_| "budget_exceeded")?
                .as_ref()
                .filter(|v| v["state"] == "unavailable")
                .cloned();
            if last_failure.is_none() {
                return Ok((jobs[i].clone(), None));
            }
            jobs.remove(i);
        }
        if jobs.len() >= 4 {
            let i = jobs
                .iter()
                .position(|j| j.result.lock().is_ok_and(|r| r.is_some()))
                .ok_or("budget_exceeded")?;
            jobs.remove(i);
        }
        let j = Arc::new(Self {
            generation: g,
            skeleton: s.clone(),
            stack: st.clone(),
            result: Mutex::new(None),
            ready: Condvar::new(),
        });
        let task = j.clone();
        std::thread::Builder::new()
            .name("manifold".into())
            .spawn(move || {
                let v = std::panic::catch_unwind(|| task.run())
                    .unwrap_or(Err("pack_invalid"))
                    .unwrap_or_else(failure);
                *task.result.lock().unwrap() = Some(v);
                task.ready.notify_all();
            })
            .map_err(|_| "budget_exceeded")?;
        jobs.push(j.clone());
        Ok((j, last_failure))
    }
}
/// Opaque pack identity. All filesystem access and waiting belong on a worker.
#[derive(Clone, PartialEq)]
pub struct ManifoldPack(Result<pack::Generation, &'static str>);

impl ManifoldPack {
    pub fn current() -> Self {
        Self(pack::generation())
    }

    pub fn analyze(&self, s: &Skeleton, st: &LayerStack) -> Value {
        self.0.clone().and_then(|g| AnimSession::advisory_at(g, s, st, true))
            .unwrap_or_else(failure)
    }
}

impl AnimSession {
    fn advisory(&self, wait: bool) -> Result<Value, &'static str> {
        let g = pack::generation()?;
        let st = self.current_stack().ok_or("no_active_clip")?;
        let s = &self.model.as_ref().ok_or("no_model")?.skeleton;
        Self::advisory_at(g, s, st, wait)
    }
    fn advisory_at(
        g: pack::Generation,
        s: &Skeleton,
        st: &LayerStack,
        wait: bool,
    ) -> Result<Value, &'static str> {
        let (job, last_failure) = Job::get(g, s, st)?;
        let mut result = job.result.lock().map_err(|_| "budget_exceeded")?;
        if wait {
            result = job
                .ready
                .wait_timeout_while(result, BUDGET, |v| v.is_none())
                .map_err(|_| "budget_exceeded")?
                .0;
            return result.clone().ok_or("budget_exceeded");
        }
        // A nonblocking caller must still see why a persistent failure is being
        // retried. The previous result is never stored on the new job.
        Ok(result
            .clone()
            .or(last_failure)
            .unwrap_or_else(|| status("pending", None)))
    }
    pub(super) fn manifold_detail(&self, params: &Value, wait: bool) -> Result<Value, String> {
        if !params.as_object().is_some_and(|o| o.is_empty()) {
            return Err("analyze_manifold 입력은 빈 객체 {}만 허용합니다.".into());
        }
        Ok(self.advisory(wait).unwrap_or_else(failure))
    }
    pub(super) fn manifold_summary(&self) -> Option<Value> {
        let v = match self.advisory(false) {
            Err("pack_missing") => return None,
            Err(e) => failure(e),
            Ok(v) => v,
        };
        let mut short = status(v["state"].as_str()?, v["reason"].as_str());
        short["notes"] = v["notes"].clone();
        if v["m4"].is_object() {
            let m = &v["m4"];
            short["m4"] = json!({"start_s":m["start_s"],"score":m["score"],"axes":m["axes"]})
        }
        if v["m2"].is_object() {
            short["m2"] = json!({"axes":v["m2"]["axes"]})
        }
        Some(short)
    }
}
