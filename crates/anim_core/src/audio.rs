//! Pure-Rust WAV audio loader, timeline waveform peak builder, and acoustic Auto Lip-Sync generator.

use std::collections::BTreeMap;
use std::path::Path;

use glam::Quat;

use crate::clip::Clip;
use crate::layer::LayerStack;
use crate::skeleton::Skeleton;

#[derive(Debug, Clone)]
pub struct AudioTrack {
    pub name: String,
    pub path: String,
    pub sample_rate: u32,
    /// Mono normalized samples in `[-1.0, 1.0]`.
    pub samples: Vec<f32>,
    /// Start offset on timeline in seconds.
    pub offset_sec: f64,
}

impl AudioTrack {
    pub fn duration_sec(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.samples.len() as f64 / self.sample_rate as f64
        }
    }

    /// Computes `bins` peak amplitude values in `[0, 1]` over `[t_start, t_end]` for timeline waveform drawing.
    pub fn waveform_peaks(&self, t_start: f64, t_end: f64, bins: usize) -> Vec<f32> {
        let bins = bins.max(1);
        let mut out = vec![0.0_f32; bins];
        if self.samples.is_empty() || self.sample_rate == 0 || t_end <= t_start {
            return out;
        }
        let sr = self.sample_rate as f64;
        let span = t_end - t_start;
        for b in 0..bins {
            let a_t = t_start + span * (b as f64 / bins as f64) - self.offset_sec;
            let b_t = t_start + span * ((b + 1) as f64 / bins as f64) - self.offset_sec;
            if b_t <= 0.0 {
                continue;
            }
            let i0 = (a_t.max(0.0) * sr) as usize;
            let i1 = ((b_t.max(0.0) * sr) as usize).min(self.samples.len());
            if i0 >= i1 || i0 >= self.samples.len() {
                continue;
            }
            let step = ((i1 - i0) / 32).max(1);
            let mut peak = 0.0_f32;
            let mut i = i0;
            while i < i1 {
                peak = peak.max(self.samples[i].abs());
                i += step;
            }
            out[b] = peak.clamp(0.0, 1.0);
        }
        out
    }
}

/// Decodes a standard PCM / IEEE-float RIFF `.wav` file into mono normalized `f32` samples.
pub fn load_wav_audio(path: &Path) -> Result<AudioTrack, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("WAV 읽기 실패: {e}"))?;
    let (sample_rate, samples) = decode_wav_bytes(&bytes)?;
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "audio.wav".to_string());
    Ok(AudioTrack {
        name,
        path: path.to_string_lossy().into_owned(),
        sample_rate,
        samples,
        offset_sec: 0.0,
    })
}

pub fn decode_wav_bytes(bytes: &[u8]) -> Result<(u32, Vec<f32>), String> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("유효한 RIFF WAVE 파일이 아닙니다.".into());
    }
    let mut pos = 12usize;
    let mut audio_fmt = 1u16;
    let mut channels = 1u16;
    let mut sample_rate = 44100u32;
    let mut bits_per_sample = 16u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]) as usize;
        pos += 8;
        let end = (pos + size).min(bytes.len());
        if id == b"fmt " && end - pos >= 16 {
            audio_fmt = u16::from_le_bytes([bytes[pos], bytes[pos + 1]]);
            channels = u16::from_le_bytes([bytes[pos + 2], bytes[pos + 3]]).max(1);
            sample_rate = u32::from_le_bytes([bytes[pos + 4], bytes[pos + 5], bytes[pos + 6], bytes[pos + 7]]).max(1);
            bits_per_sample = u16::from_le_bytes([bytes[pos + 14], bytes[pos + 15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[pos..end]);
        }
        pos = end + (size & 1);
    }

    let data = data_slice.ok_or_else(|| "WAV 파일에 data 청크가 없습니다.".to_string())?;
    let bytes_per_sample = (bits_per_sample / 8).max(1) as usize;
    let frame_stride = bytes_per_sample * channels as usize;
    let frame_count = data.len() / frame_stride;
    let mut mono = Vec::with_capacity(frame_count);

    for f in 0..frame_count {
        let base = f * frame_stride;
        let mut sum = 0.0_f32;
        for ch in 0..channels as usize {
            let off = base + ch * bytes_per_sample;
            let s = match (audio_fmt, bits_per_sample) {
                (1, 8) => (data[off] as f32 - 128.0) / 128.0,
                (1, 16) => i16::from_le_bytes([data[off], data[off + 1]]) as f32 / 32768.0,
                (1, 24) => {
                    let v = (data[off] as i32) | ((data[off + 1] as i32) << 8) | ((data[off + 2] as i8 as i32) << 16);
                    v as f32 / 8388608.0
                }
                (1, 32) => i32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) as f32 / 2147483648.0,
                (3, 32) => f32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]),
                _ => return Err(format!("지원하지 않는 WAV 포맷 (fmt={audio_fmt}, bits={bits_per_sample})")),
            };
            sum += s;
        }
        mono.push((sum / channels as f32).clamp(-1.0, 1.0));
    }

    Ok((sample_rate, mono))
}

#[derive(Debug, Clone, Copy)]
pub struct LipSyncVisemeFrame {
    pub time: f64,
    pub jaw_open: f32,
    pub mouth_wide: f32,
    pub mouth_round: f32,
}

/// Analyzes short-time RMS energy and zero-crossing rate (ZCR) of `audio` to estimate
/// per-frame mouth opening (vowels), widening (sibilants/ee), and rounding (oo/oh).
pub fn analyze_lipsync_frames(audio: &AudioTrack, fps: f32) -> Vec<LipSyncVisemeFrame> {
    let fps = fps.clamp(10.0, 60.0) as f64;
    let dur = audio.duration_sec();
    if dur <= 1e-4 || audio.samples.is_empty() || audio.sample_rate == 0 {
        return Vec::new();
    }
    let sr = audio.sample_rate as f64;
    // Never shorter than 1/30 second: a lower voice would come and go inside one.
    let win = ((sr / fps.min(30.0)).round() as usize).max(32);
    let total_frames = (dur * fps).ceil() as usize;

    let mut raw = Vec::with_capacity(total_frames);
    let mut peak_rms = 1e-4_f32;
    for f in 0..total_frames {
        let center = (f as f64 / fps * sr) as usize;
        let i0 = center.saturating_sub(win / 2);
        let i1 = (i0 + win).min(audio.samples.len());
        if i0 >= i1 {
            raw.push((f as f64 / fps + audio.offset_sec, 0.0_f32, 0.0_f32));
            continue;
        }
        let mut sq = 0.0_f32;
        let mut zc = 0usize;
        let mut prev = audio.samples[i0];
        for &s in &audio.samples[i0..i1] {
            sq += s * s;
            if (prev >= 0.0 && s < 0.0) || (prev < 0.0 && s >= 0.0) {
                zc += 1;
            }
            prev = s;
        }
        let rms = (sq / (i1 - i0) as f32).sqrt();
        let zcr = zc as f32 / (i1 - i0) as f32;
        peak_rms = peak_rms.max(rms);
        raw.push((f as f64 / fps + audio.offset_sec, rms, zcr));
    }

    let mut out = Vec::with_capacity(raw.len());
    let mut smooth_open = 0.0_f32;
    let mut smooth_wide = 0.0_f32;
    let mut smooth_round = 0.0_f32;
    // How much of the last mouth is left after 1/30 second, told for one frame.
    let [keep_open, keep_shape] = [0.35_f32, 0.45].map(|k| k.powf(30.0 / fps as f32));
    for (time, rms, zcr) in raw {
        let norm = ((rms / peak_rms) - 0.06).max(0.0) / 0.94;
        let open_target = (norm.powf(0.75) * 0.92).clamp(0.0, 1.0);
        // High ZCR (>0.12) indicates sibilants / wide vowels (ee/ss); low ZCR (<0.07) rounded (oo/oh)
        let wide_target = (norm * ((zcr - 0.08) * 6.0).clamp(0.0, 1.0) * 0.8).clamp(0.0, 1.0);
        let round_target = (norm * ((0.10 - zcr) * 8.0).clamp(0.0, 1.0) * 0.75).clamp(0.0, 1.0);

        smooth_open = smooth_open * keep_open + open_target * (1.0 - keep_open);
        smooth_wide = smooth_wide * keep_shape + wide_target * (1.0 - keep_shape);
        smooth_round = smooth_round * keep_shape + round_target * (1.0 - keep_shape);

        out.push(LipSyncVisemeFrame {
            time: time.max(0.0),
            jaw_open: smooth_open,
            mouth_wide: smooth_wide,
            mouth_round: smooth_round,
        });
    }
    out
}

/// Applies audio lip-sync keyframes to matching morph targets in `stack.morph_tracks` AND/OR
/// a `jaw` bone if present in `skeleton` and no morph opens the mouth. Returns total keys written.
pub fn apply_auto_lipsync(
    audio: &AudioTrack,
    skeleton: &Skeleton,
    available_morphs: &[String],
    stack: &mut LayerStack,
    eps: f64,
) -> usize {
    let frames = analyze_lipsync_frames(audio, stack.fps());
    if frames.is_empty() {
        return 0;
    }
    let mut written = 0usize;

    // 1. Map onto known ARKit / VRM / common blendshape names
    let find_morph = |patterns: &[&str]| -> Option<String> {
        available_morphs
            .iter()
            .find(|m| {
                let low = m.to_ascii_lowercase();
                // Two letters are inside too many names (`ee` in `cheekPuff`), so they must be all of it.
                patterns.iter().any(|p| if p.len() > 2 { low.contains(p) } else { low == *p })
            })
            .cloned()
    };
    let open_name = find_morph(&["jawopen", "mouthopen", "viseme_aa", "vrc.v_aa", "fcl_mth_a", "aa"]);
    let wide_name = find_morph(&["mouthsmile", "mouthstretch", "viseme_e", "vrc.v_ih", "fcl_mth_i", "ee"]);
    let round_name = find_morph(&["mouthfunnel", "mouthpucker", "viseme_o", "vrc.v_oh", "fcl_mth_o", "oh"]);

    let morph_opens = open_name.is_some();

    for (name_opt, extract) in [
        (open_name, (|f: &LipSyncVisemeFrame| f.jaw_open) as fn(&LipSyncVisemeFrame) -> f32),
        (wide_name, |f: &LipSyncVisemeFrame| f.mouth_wide),
        (round_name, |f: &LipSyncVisemeFrame| f.mouth_round),
    ] {
        if let Some(name) = name_opt {
            let track = stack.morph_tracks.entry(name).or_default();
            for fr in &frames {
                upsert_morph_key(track, fr.time, extract(fr), eps);
                written += 1;
            }
        }
    }

    // 2. Also animate a jaw bone if present and no morph target matched jawOpen
    let jaw = skeleton.bones.iter().position(|b| {
        let n = b.name.to_ascii_lowercase();
        n.contains("jaw") && !n.contains("end")
    });
    if let Some(jaw_bi) = jaw.filter(|_| !morph_opens) {
        let rest = skeleton.bones[jaw_bi].rest_local;
        let clip: &mut Clip = stack.active_clip_mut();
        for fr in &frames {
            let mut tf = rest;
            let pitch = (fr.jaw_open * 24.0_f32).to_radians();
            tf.rotation = (rest.rotation * Quat::from_rotation_x(pitch)).normalize();
            clip.set_bone_key(jaw_bi, fr.time, tf, eps);
            written += 1;
        }
    }

    written
}

pub fn upsert_morph_key(keys: &mut Vec<(f64, f32)>, time: f64, val: f32, eps: f64) {
    let time = time.max(0.0);
    let val = val.clamp(0.0, 1.0);
    if let Some(k) = keys.iter_mut().find(|(t, _)| (*t - time).abs() <= eps) {
        k.0 = time;
        k.1 = val;
        return;
    }
    let pos = keys.partition_point(|(t, _)| *t < time);
    keys.insert(pos, (time, val));
}

pub fn sample_morph_track(keys: &[(f64, f32)], t: f64) -> f32 {
    let Some(first) = keys.first() else {
        return 0.0;
    };
    if keys.len() == 1 || t <= first.0 {
        return first.1.clamp(0.0, 1.0);
    }
    let last = keys.len() - 1;
    if t >= keys[last].0 {
        return keys[last].1.clamp(0.0, 1.0);
    }
    let idx = keys.partition_point(|k| k.0 <= t);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let dt = keys[i1].0 - keys[i0].0;
    if dt <= 1e-9 {
        return keys[i0].1.clamp(0.0, 1.0);
    }
    let u = ((t - keys[i0].0) / dt) as f32;
    (keys[i0].1 + (keys[i1].1 - keys[i0].1) * u).clamp(0.0, 1.0)
}

/// Leaves out the keys that lie on the line between their neighbours, so a face baked on every frame can be edited again.
pub(crate) fn thin_morph_keys(keys: &[(f64, f32)]) -> Vec<(f64, f32)> {
    fn split(keys: &[(f64, f32)], out: &mut Vec<(f64, f32)>) {
        let (a, b) = (keys[0], keys[keys.len() - 1]);
        let off = |k: &(f64, f32)| (a.1 + (b.1 - a.1) * ((k.0 - a.0) / (b.0 - a.0).max(1e-9)) as f32 - k.1).abs();
        let far = (1..keys.len() - 1).max_by(|&i, &j| off(&keys[i]).total_cmp(&off(&keys[j])));
        match far.filter(|&i| off(&keys[i]) > 5e-4) {
            Some(i) => {
                split(&keys[..=i], out);
                split(&keys[i..], out);
            }
            None => out.push(b),
        }
    }
    let mut out: Vec<(f64, f32)> = keys.first().copied().into_iter().collect();
    if keys.len() > 1 {
        split(keys, &mut out);
    }
    out
}

/// The keys of one expression from 0 to `duration`, each later than the one before it, as files want them.
pub(crate) fn morph_keys_to_write(keys: &[(f64, f32)], duration: f64) -> Vec<(f64, f32)> {
    let inside = keys.iter().filter(|k| k.0 > 1e-4 && k.0 < duration - 1e-4).map(|k| (k.0, k.1.clamp(0.0, 1.0)));
    let mut out = vec![(0.0, sample_morph_track(keys, 0.0))];
    for (t, w) in inside.chain([(duration, sample_morph_track(keys, duration))]) {
        // Two keys at one time are a cut.
        out.push((t.max(out[out.len() - 1].0 + 1e-4), w));
    }
    out
}

pub fn evaluate_morph_weights(tracks: &BTreeMap<String, Vec<(f64, f32)>>, t: f64) -> BTreeMap<String, f32> {
    tracks
        .iter()
        .map(|(k, v)| (k.clone(), sample_morph_track(v, t)))
        .collect()
}

/// Generates natural periodic eye blink keyframes on matching blink morph targets.
pub fn generate_auto_blinks(
    available_morphs: &[String],
    stack: &mut LayerStack,
    interval_sec: f64,
    eps: f64,
) -> usize {
    let blink_names: Vec<String> = available_morphs
        .iter()
        .filter(|m| {
            let l = m.to_ascii_lowercase();
            l.contains("blink") || l.contains("eyeclose") || l.contains("fcl_eye_close")
        })
        .cloned()
        .collect();
    if blink_names.is_empty() {
        return 0;
    }
    let dur = stack.duration().max(0.5);
    let interval = interval_sec.clamp(0.8, 12.0);
    let mut written = 0usize;
    let mut t = (interval * 0.4).min(dur * 0.5);
    while t + 0.16 <= dur {
        for name in &blink_names {
            let tr = stack.morph_tracks.entry(name.clone()).or_default();
            upsert_morph_key(tr, t, 0.0, eps);
            upsert_morph_key(tr, t + 0.06, 1.0, eps);
            upsert_morph_key(tr, t + 0.15, 0.0, eps);
            written += 3;
        }
        t += interval;
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_wav(freq_hz: f32, dur_sec: f32) -> Vec<u8> {
        let sr = 16000u32;
        let n = (sr as f32 * dur_sec) as usize;
        let data_bytes = (n * 2) as u32;
        let mut buf = Vec::new();
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        buf.extend_from_slice(b"WAVEfmt ");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        buf.extend_from_slice(&1u16.to_le_bytes()); // mono
        buf.extend_from_slice(&sr.to_le_bytes());
        buf.extend_from_slice(&(sr * 2).to_le_bytes());
        buf.extend_from_slice(&2u16.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes());
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&data_bytes.to_le_bytes());
        for i in 0..n {
            let t = i as f32 / sr as f32;
            // Silence first 0.2s, loud vowel in middle, silence at end
            let env = if t > 0.2 && t < 0.6 { 0.85 } else { 0.0 };
            let s = (std::f32::consts::TAU * freq_hz * t).sin() * env;
            buf.extend_from_slice(&((s * 32767.0) as i16).to_le_bytes());
        }
        buf
    }

    #[test]
    fn wav_decode_and_auto_lipsync_tracks_speech_envelope() {
        let wav = make_test_wav(220.0, 0.8);
        let (sr, samples) = decode_wav_bytes(&wav).unwrap();
        assert_eq!(sr, 16000);
        let track = AudioTrack {
            name: "test.wav".into(),
            path: String::new(),
            sample_rate: sr,
            samples,
            offset_sec: 0.0,
        };
        let frames = analyze_lipsync_frames(&track, 30.0);
        assert!(frames.len() >= 20);
        // Silent start vs loud middle
        assert!(frames[1].jaw_open < 0.08);
        assert!(frames[12].jaw_open > 0.55, "expected open mouth during vowel, got {}", frames[12].jaw_open);
    }
}
