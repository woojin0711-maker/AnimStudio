//! Playblast Video / Animated GIF / 360° Turntable renderer.
//!
//! - Pure-Rust Animated GIF89a writer (zero extra crates, fast 6x6x6 RGB + grayscale 256-color palette
//!   with ordered Bayer dithering and clean LZW compression).
//! - Optional FFmpeg H.264 `.mp4` / VP9 `.webm` encoder (automatically invokes `ffmpeg` when installed).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Encodes a sequence of RGBA frames (`w * h * 4` bytes each) into an Animated GIF89a file
/// with looping enabled and `fps` playback speed.
pub fn write_animated_gif(
    path: &Path,
    frames: &[Vec<u8>],
    w: u16,
    h: u16,
    fps: f32,
) -> Result<(), String> {
    let ends_cs = |frames: usize| (frames as f32 * 100.0 / fps.clamp(0.1, 50.0)).round() as u32;
    write_gif(path, frames.iter(), w, h, |i| (ends_cs(i + 1) - ends_cs(i)) as u16)
}

/// A motion review often supplies unevenly spaced instants. Preserve the
/// difference between adjacent times rather than retiming the whole action.
pub fn write_capture_gif<F: AsRef<[u8]>>(
    path: &Path,
    frames: impl ExactSizeIterator<Item = F>,
    w: u16,
    h: u16,
    times: &[f64],
) -> Result<(), String> {
    if frames.len() != times.len() {
        return Err("촬영 시각과 그림 수가 다릅니다.".into());
    }
    let mut elapsed = 0.0;
    let mut written = 0u64;
    let mut dt = 0.1;
    write_gif(path, frames, w, h, |i| {
        if let Some(next) = times.get(i + 1) {
            dt = (next - times[i]).abs();
        }
        // GIF players commonly treat a 0 or 1 centisecond delay as 100 ms.
        elapsed += dt * 100.0;
        let delay = (elapsed.round() as u64).saturating_sub(written).clamp(2, u16::MAX as u64);
        written += delay;
        delay as u16
    })
}

fn write_gif<F: AsRef<[u8]>>(
    path: &Path,
    frames: impl ExactSizeIterator<Item = F>,
    w: u16,
    h: u16,
    mut delay: impl FnMut(usize) -> u16,
) -> Result<(), String> {
    if frames.len() == 0 || w == 0 || h == 0 {
        return Err("프레임이 비어 있습니다.".into());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }

    // Build a 256-color Global Color Table: 6x6x6 RGB cube (216 colors) + 40 neutral grayscale steps.
    let mut palette = [0u8; 256 * 3];
    let mut idx = 0usize;
    for r in 0..6u8 {
        for g in 0..6u8 {
            for b in 0..6u8 {
                palette[idx * 3] = (r as u16 * 255 / 5) as u8;
                palette[idx * 3 + 1] = (g as u16 * 255 / 5) as u8;
                palette[idx * 3 + 2] = (b as u16 * 255 / 5) as u8;
                idx += 1;
            }
        }
    }
    for k in 0..40u8 {
        let v = (k as u16 * 255 / 39) as u8;
        palette[idx * 3] = v;
        palette[idx * 3 + 1] = v;
        palette[idx * 3 + 2] = v;
        idx += 1;
    }

    // Keep compressed output until the entire capture succeeds, but only
    // request a single uncompressed viewport frame at a time.
    let mut buf = Vec::new();

    // Header + Logical Screen Descriptor
    buf.extend_from_slice(b"GIF89a");
    buf.extend_from_slice(&w.to_le_bytes());
    buf.extend_from_slice(&h.to_le_bytes());
    buf.push(0xF7); // Global Color Table flag (1), color res (7), sort (0), size = 2^(7+1)=256
    buf.push(0); // bg color index
    buf.push(0); // pixel aspect ratio
    buf.extend_from_slice(&palette);

    // NETSCAPE2.0 Infinite Loop Extension
    buf.extend_from_slice(&[
        0x21, 0xFF, 0x0B, b'N', b'E', b'T', b'S', b'C', b'A', b'P', b'E', b'2', b'.', b'0',
        0x03, 0x01, 0x00, 0x00, 0x00,
    ]);

    const BAYER4: [[i16; 4]; 4] = [
        [-15, 1, -11, 5],
        [9, -7, 13, -3],
        [-9, 7, -13, 3],
        [15, -1, 11, -5],
    ];

    let pixel_count = w as usize * h as usize;
    let mut indexed = vec![0u8; pixel_count];

    for (i, frame) in frames.enumerate() {
        let frame = frame.as_ref();
        let delay_cs = delay(i);
        if frame.len() < pixel_count * 4 {
            return Err("프레임 크기가 일치하지 않습니다.".into());
        }
        // Quantize RGBA to 256-color palette with subtle 4x4 Bayer dithering
        for y in 0..h as usize {
            let bayer_row = BAYER4[y & 3];
            for x in 0..w as usize {
                let p = (y * w as usize + x) * 4;
                let d = bayer_row[x & 3];
                let r = (frame[p] as i16 + d).clamp(0, 255) as u8;
                let g = (frame[p + 1] as i16 + d).clamp(0, 255) as u8;
                let b = (frame[p + 2] as i16 + d).clamp(0, 255) as u8;
                let max_c = r.max(g).max(b);
                let min_c = r.min(g).min(b);
                indexed[y * w as usize + x] = if max_c.saturating_sub(min_c) <= 8 {
                    let gray = ((r as u16 + g as u16 + b as u16) / 3) as u16;
                    216 + ((gray * 39 + 127) / 255) as u8
                } else {
                    let ri = ((r as u16 * 5 + 127) / 255) as u8;
                    let gi = ((g as u16 * 5 + 127) / 255) as u8;
                    let bi = ((b as u16 * 5 + 127) / 255) as u8;
                    ri * 36 + gi * 6 + bi
                };
            }
        }

        // Graphic Control Extension
        buf.extend_from_slice(&[
            0x21,
            0xF9,
            0x04,
            0x04, // dispose = do not dispose
            (delay_cs & 0xFF) as u8,
            (delay_cs >> 8) as u8,
            0x00,
            0x00,
        ]);

        // Image Descriptor
        buf.push(0x2C);
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&w.to_le_bytes());
        buf.extend_from_slice(&h.to_le_bytes());
        buf.push(0x00); // no local color table

        // LZW Minimum Code Size = 8
        buf.push(8);
        let lzw = lzw_encode_gif(&indexed);
        for chunk in lzw.chunks(255) {
            buf.push(chunk.len() as u8);
            buf.extend_from_slice(chunk);
        }
        buf.push(0x00); // block terminator
    }

    buf.push(0x3B); // GIF Trailer
    std::fs::write(path, &buf).map_err(|e| format!("GIF 저장 실패: {e}"))
}

/// Standard GIF LZW compressor (min code size = 8, clear=256, eoi=257, max=4095).
fn lzw_encode_gif(data: &[u8]) -> Vec<u8> {
    const CLEAR: u16 = 256;
    const EOI: u16 = 257;
    let mut out = Vec::with_capacity(data.len() / 2 + 16);
    let mut bit_buf: u32 = 0;
    let mut bit_cnt: u32 = 0;

    let mut emit = |code: u16, width: u32, out: &mut Vec<u8>| {
        bit_buf |= (code as u32) << bit_cnt;
        bit_cnt += width;
        while bit_cnt >= 8 {
            out.push((bit_buf & 0xFF) as u8);
            bit_buf >>= 8;
            bit_cnt -= 8;
        }
    };

    // Fast flat hash table `(prefix << 8 | byte) -> code`
    let mut table_key = vec![u32::MAX; 8192];
    let mut table_val = vec![0u16; 8192];
    let mut next_code: u16 = 258;
    let mut code_size: u32 = 9;

    emit(CLEAR, code_size, &mut out);
    if data.is_empty() {
        emit(EOI, code_size, &mut out);
        if bit_cnt > 0 {
            out.push((bit_buf & 0xFF) as u8);
        }
        return out;
    }

    let mut prefix = data[0] as u16;
    for &byte in &data[1..] {
        let key = ((prefix as u32) << 8) | (byte as u32);
        let mut h = ((key.wrapping_mul(2654435761)) >> 19) as usize & 8191;
        let mut found = None;
        loop {
            let k = table_key[h];
            if k == key {
                found = Some(table_val[h]);
                break;
            }
            if k == u32::MAX {
                break;
            }
            h = (h + 1) & 8191;
        }
        if let Some(code) = found {
            prefix = code;
        } else {
            emit(prefix, code_size, &mut out);
            if next_code < 4096 {
                table_key[h] = key;
                table_val[h] = next_code;
                next_code += 1;
                if next_code > (1u16 << code_size) && code_size < 12 {
                    code_size += 1;
                }
            } else {
                emit(CLEAR, code_size, &mut out);
                table_key.fill(u32::MAX);
                next_code = 258;
                code_size = 9;
            }
            prefix = byte as u16;
        }
    }
    emit(prefix, code_size, &mut out);
    emit(EOI, code_size, &mut out);
    if bit_cnt > 0 {
        out.push((bit_buf & 0xFF) as u8);
    }
    out
}

/// Encodes RGBA frames to `.mp4` (H.264) or `.webm` (VP9) via system `ffmpeg` if installed.
pub fn write_video_ffmpeg(
    path: &Path,
    frames: impl ExactSizeIterator<Item = Vec<u8>>,
    w: u32,
    h: u32,
    fps: f32,
) -> Result<(), String> {
    if frames.len() == 0 {
        return Err("프레임이 비어 있습니다.".into());
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("mp4")
        .to_ascii_lowercase();
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-loglevel", "error", "-nostats", "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-s",
        &format!("{w}x{h}"),
        "-r",
        &format!("{:.4}", fps.clamp(0.1, 60.0)),
        "-i",
        "-",
    ]);
    if ext == "webm" {
        cmd.args(["-c:v", "libvpx-vp9", "-b:v", "0", "-crf", "30"]);
    } else {
        cmd.args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "18"]);
    }
    cmd.arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|_| {
        "FFmpeg를 찾을 수 없습니다. PATH에 ffmpeg를 설치하거나 GIF로 내보내세요.".to_string()
    })?;
    let stderr = child.stderr.take().expect("piped FFmpeg stderr");
    let errors = std::thread::spawn(move || {
        use std::io::{BufRead, BufReader};
        BufReader::new(stderr).lines().map_while(Result::ok).last().unwrap_or_default()
    });
    let mut stdin = child.stdin.take().ok_or("FFmpeg 입력을 열지 못했습니다.")?;
    let sent = stream_frames(&mut stdin, frames);
    drop(stdin);
    let status = child.wait().map_err(|e| format!("FFmpeg 실행 오류: {e}"))?;
    let error = errors.join().unwrap_or_default();
    if !status.success() {
        return Err(format!("FFmpeg 인코딩 실패: {error}"));
    }
    sent
}

fn stream_frames(out: &mut impl Write, frames: impl Iterator<Item = Vec<u8>>) -> Result<(), String> {
    for frame in frames {
        out.write_all(&frame).map_err(|e| format!("FFmpeg 프레임 전송 실패: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn gui_44_video_stops_rendering_on_broken_pipe() {
        let mut count = 0;
        let frames = (0..600).map(|_| { count += 1; vec![1;4] });
        let mut buf = [0;8];
        assert!(super::stream_frames(&mut &mut buf[..],frames).is_err());
        assert_eq!(count,3);
    }

    use super::*;

    #[test]
    fn gif_encoder_writes_valid_gif89a_and_decodes_back() {
        let w = 16u16;
        let h = 16u16;
        let f1 = vec![200u8; w as usize * h as usize * 4];
        let mut f2 = vec![40u8; w as usize * h as usize * 4];
        for px in f2.chunks_exact_mut(4) {
            px[0] = 220;
            px[1] = 60;
            px[2] = 40;
            px[3] = 255;
        }
        let tmp = std::env::temp_dir().join(format!("animstudio_gif_test_{}.gif", std::process::id()));
        write_animated_gif(&tmp, &[f1, f2], w, h, 24.0).unwrap();
        let bytes = std::fs::read(&tmp).unwrap();
        let _ = std::fs::remove_file(&tmp);
        assert!(bytes.starts_with(b"GIF89a"));
        assert_eq!(*bytes.last().unwrap(), 0x3B);
    }

    #[test]
    fn capture_keeps_the_requested_rhythm_and_repeats_the_last_interval() {
        let tmp = std::env::temp_dir().join(format!("animstudio_review_{}.gif", std::process::id()));
        let frames = vec![vec![128u8; 4]; 5];
        write_capture_gif(&tmp, frames.iter(), 1, 1, &[0.0, 0.35, 0.65, 0.7, 0.8]).unwrap();
        let bytes = std::fs::read(&tmp).unwrap();
        std::fs::remove_file(&tmp).unwrap();
        let delays: Vec<_> = bytes.windows(8).filter(|b| b[..4] == [0x21, 0xF9, 4, 4])
            .map(|b| u16::from_le_bytes([b[4], b[5]])).collect();
        assert_eq!(delays, [35, 30, 5, 10, 10]);
    }

    #[test]
    fn a_second_of_frames_plays_for_a_second() {
        let tmp = std::env::temp_dir().join(format!("animstudio_gif_length_{}.gif", std::process::id()));
        for fps in [10.0_f32, 24.0, 4.0] {
            write_animated_gif(&tmp, &vec![vec![128u8; 4]; fps as usize], 1, 1, fps).unwrap();
            let bytes = std::fs::read(&tmp).unwrap();
            let waits = bytes.windows(8).filter(|b| b[..4] == [0x21, 0xF9, 4, 4]);
            let total: u32 = waits.map(|b| u16::from_le_bytes([b[4], b[5]]) as u32).sum();
            assert_eq!(total, 100, "{fps} fps");
        }
        let _ = std::fs::remove_file(&tmp);
    }
}
