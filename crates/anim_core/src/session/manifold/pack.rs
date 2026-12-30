//! Local, bounded, read-only model input. No extraction to disk.
use super::*;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

const MIB: u64 = 1024 * 1024;
const INVALID: &str = "pack_invalid";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize)]
pub(super) struct Scale {
    pub unit: Vec<f64>,
    pub center: Vec<f64>,
    pub scale: Vec<f64>,
}
impl Scale {
    fn valid(&self, n: usize) -> bool {
        [&self.unit, &self.center, &self.scale]
            .iter()
            .all(|x| x.len() == n && x.iter().all(|v| v.is_finite()))
            && self.unit.iter().chain(&self.scale).all(|&x| x > 0.)
    }
}
#[derive(Deserialize)]
pub(super) struct Family {
    pub mu: [f64; 29],
    pub inv: Vec<[f64; 29]>,
}
impl Family {
    fn valid(&self) -> bool {
        if self.inv.len() != 29 {
            return false;
        }
        // Cholesky on a copy, retaining the on-disk order for scoring.
        let mut l = [[0.; 29]; 29];
        for i in 0..29 {
            for j in 0..=i {
                let a = self.inv[i][j];
                if (a - self.inv[j][i]).abs() > 1e-10 * a.abs().max(1.) {
                    return false;
                }
                let x = a - (0..j).map(|k| l[i][k] * l[j][k]).sum::<f64>();
                if !x.is_finite() || (i == j && x <= 0.) {
                    return false;
                }
                l[i][j] = if i == j { x.sqrt() } else { x / l[j][j] };
            }
        }
        true
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Band {
    pub n: u32,
    pub p05: f64,
    pub p95: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reference {
    pub giant_m: f64,
    pub duration_s: [f64; 2],
    pub speed_mps: [f64; 2],
    pub activity_pct: [f64; 2],
    pub cells: BTreeMap<String, BTreeMap<String, Band>>,
}

impl Reference {
    pub fn valid(&self) -> bool {
        self.giant_m.is_finite()
            && self.giant_m > 0.
            && [self.duration_s, self.speed_mps, self.activity_pct]
                .iter()
                .all(|[lo, hi]| 0. <= *lo && lo < hi && hi.is_finite())
            && self.activity_pct[1] <= 100.
            && self.cells.iter().all(|(name, cell)| {
                name.len() <= 128
                    && cell.iter().all(|(id, b)| {
                        GLOBAL.contains(&id.as_str())
                            && b.n > 0
                            && b.p05.is_finite()
                            && b.p95.is_finite()
                            && b.p05 <= b.p95
                    })
            })
    }
}

#[derive(Deserialize)]
pub(super) struct Config {
    columns: Vec<String>,
    window_columns: Vec<String>,
    k: usize,
    pub conditions_v1: Option<Reference>,
    pub sc: Scale,
    pub wsc: Scale,
    pub family: BTreeMap<String, Family>,
    pub thresholds: [f64; 6],
    hard: [f64; 2],
    q24: [f64; 2],
}
impl Config {
    fn valid(&self) -> bool {
        self.conditions_v1.as_ref().is_none_or(Reference::valid)
            && self.columns == GLOBAL
            && self.window_columns == LOCAL
            && self.k == 5
            && self.sc.valid(29)
            && self.wsc.valid(18)
            && !self.family.is_empty()
            && self.family.values().all(Family::valid)
            && self
                .thresholds
                .iter()
                .chain(&self.hard)
                .chain(&self.q24)
                .all(|v| v.is_finite())
    }
}
pub(super) struct ModelPack {
    pub config: Config,
    pub anchors: Vec<[f32; 18]>,
    pub id: String,
}

#[derive(Clone, PartialEq)]
pub(super) struct Generation(PathBuf, [(u64, SystemTime, SystemTime, i64); 2]);

#[cfg(windows)]
fn local(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let Some(Component::Prefix(p)) = path.components().next() else {
        return false;
    };
    let Prefix::Disk(letter) = p.kind() else {
        return false;
    };
    let root = [letter as u16, 58, 92, 0];
    // SAFETY: NUL-terminated local drive root lives through the call.
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6)
}
#[cfg(not(windows))]
fn local(path: &Path) -> bool {
    !path.to_string_lossy().starts_with("//")
}

// Include the filesystem change stamp even when a replacement preserves
// length, creation time and last write time. Rehash both files on a new stamp.
#[cfg(windows)]
fn change_stamp(path: &Path, _: &fs::Metadata) -> Result<i64> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    #[repr(C)]
    #[derive(Default)]
    struct Basic {
        created: i64,
        accessed: i64,
        written: i64,
        changed: i64,
        attributes: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut std::ffi::c_void,
            class: i32,
            info: *mut Basic,
            len: u32,
        ) -> i32;
    }
    // FILE_FLAG_OPEN_REPARSE_POINT avoids following a substituted final link.
    let handle = fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x00200000)
        .open(path)
        .map_err(|_| INVALID)?;
    let mut info = Basic::default();
    // SAFETY: FileBasicInfo (0) fills one FILE_BASIC_INFO for this live handle.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle.as_raw_handle(),
            0,
            &mut info,
            std::mem::size_of::<Basic>() as u32,
        )
    };
    if ok == 0 || info.attributes & 0x400 != 0 {
        return Err(INVALID);
    }
    Ok(info.changed)
}
#[cfg(unix)]
fn change_stamp(_: &Path, m: &fs::Metadata) -> Result<i64> {
    use std::os::unix::fs::MetadataExt;
    Ok(m.ctime()
        .wrapping_mul(1_000_000_000)
        .wrapping_add(m.ctime_nsec()))
}
#[cfg(not(any(windows, unix)))]
fn change_stamp(_: &Path, _: &fs::Metadata) -> Result<i64> {
    Ok(0)
}

fn checked(path: &Path) -> Result<fs::Metadata> {
    let m = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "pack_missing"
        } else {
            INVALID
        }
    })?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return Err(INVALID);
        }
    }
    if m.is_symlink() {
        return Err(INVALID);
    }
    Ok(m)
}
const FILES: [(&str, u64); 2] = [("gate.json", 2 * MIB), ("windows.npz", 32 * MIB)];
pub(super) fn generation() -> Result<Generation> {
    let dir = match std::env::var_os("ANIMSTUDIO_MANIFOLD_DIR") {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(std::env::var_os("APPDATA").ok_or("pack_missing")?)
            .join("AnimStudio/models/manifold"),
    };
    if !dir.is_absolute()
        || !local(&dir)
        || dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(INVALID);
    }
    for p in dir
        .ancestors()
        .filter(|p| p.is_absolute())
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        if !checked(p)?.is_dir() {
            return Err(INVALID);
        }
    }
    let mut stamps = [None, None];
    for (i, (name, limit)) in FILES.iter().enumerate() {
        let m = checked(&dir.join(name));
        if let Err("pack_missing") = m {
            continue;
        }
        let m = m?;
        if !m.is_file() || m.len() > *limit {
            return Err(INVALID);
        }
        stamps[i] = Some((
            m.len(),
            m.modified().map_err(|_| INVALID)?,
            m.created().unwrap_or(SystemTime::UNIX_EPOCH),
            change_stamp(&dir.join(name), &m)?,
        ));
    }
    match stamps {
        [Some(a), Some(b)] => Ok(Generation(dir, [a, b])),
        [None, None] => Err("pack_missing"),
        _ => Err(INVALID),
    }
}
fn read(g: &Generation, i: usize) -> Result<Vec<u8>> {
    let (name, limit) = FILES[i];
    let mut bytes = Vec::with_capacity(g.1[i].0 as usize);
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let file = options.open(g.0.join(name)).map_err(|_| INVALID)?;
    let metadata = file.metadata().map_err(|_| INVALID)?;
    if !metadata.is_file() {
        return Err(INVALID);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(INVALID);
        }
    }
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.len() as u64 != g.1[i].0 {
        return Err(INVALID);
    }
    Ok(bytes)
}
fn array(mut f: impl Read, size: u64, keep: bool) -> Option<Vec<[f32; 18]>> {
    let mut prefix = [0; 10];
    f.read_exact(&mut prefix).ok()?;
    if &prefix[..8] != b"\x93NUMPY\x01\x00" {
        return None;
    }
    let len = u16::from_le_bytes([prefix[8], prefix[9]]) as usize;
    if len > 4096 {
        return None;
    }
    let mut buf = vec![0; len];
    f.read_exact(&mut buf).ok()?;
    let header = std::str::from_utf8(&buf)
        .ok()?
        .strip_suffix('\n')?
        .trim_end_matches(' ');
    let digits = header
        .strip_prefix("{'descr': '<f4', 'fortran_order': False, 'shape': (")?
        .strip_suffix(", 18), }")?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let rows = digits.parse::<usize>().ok()?;
    if !(5..=500_000).contains(&rows) || (10 + len + rows * 72) as u64 != size {
        return None;
    }
    let mut out = Vec::with_capacity(if keep { rows } else { 0 });
    let mut reader = std::io::BufReader::new(f);
    for _ in 0..rows {
        let mut data = [0; 72];
        reader.read_exact(&mut data).ok()?;
        let row =
            std::array::from_fn(|i| f32::from_le_bytes(data[4 * i..4 * i + 4].try_into().unwrap()));
        if !row.iter().all(|x| x.is_finite()) {
            return None;
        }
        if keep {
            out.push(row)
        }
    }
    // Read to EOF, including the ZIP CRC check. Reject extra inflated data.
    (reader.read(&mut [0]).ok()? == 0).then_some(out)
}
fn bank(bytes: &[u8]) -> Option<Vec<[f32; 18]>> {
    // Only the ordinary single-disk directory used by numpy, no archive comments.
    let end = bytes.get(bytes.len().checked_sub(22)?..)?;
    if &end[..8] != b"PK\x05\x06\0\0\0\0"
        || end[8..10] != end[10..12]
        || end[20..] != [0, 0]
        || !matches!(&end[10..12], [1 | 2, 0])
    {
        return None;
    }
    // A ZIP64 end locator could override the bounded directory count.
    if bytes.len() >= 42 && &bytes[bytes.len() - 42..bytes.len() - 38] == b"PK\x06\x07" {
        return None;
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    if zip.offset() != 0 || zip.len() != end[10] as usize {
        return None;
    }
    let mut total = 0u64;
    let mut anchors = None;
    let mut compact = false;
    for i in 0..zip.len() {
        let file = zip.by_index(i).ok()?;
        let keep = match file.name_raw() {
            b"anchors.npy" if anchors.is_none() => true,
            b"compact.npy" if !compact => {
                compact = true;
                false
            }
            _ => return None,
        };
        let local = bytes.get(usize::try_from(file.header_start()).ok()?..)?;
        if local.get(6)? & 1 != 0
            || local.get(26..28)? != [11, 0]
            || local.get(30..41)? != file.name_raw()
        {
            return None;
        }
        let size = file.size();
        total = total.checked_add(size)?;
        if total > 40 * MIB {
            return None;
        }
        let data = array(file, size, keep)?;
        if keep {
            anchors = Some(data)
        }
    }
    anchors
}
pub(super) fn load(g: &Generation) -> Result<Arc<ModelPack>> {
    static CACHE: Mutex<Option<(Generation, Arc<ModelPack>)>> = Mutex::new(None);
    let previous = {
        let cache = CACHE.lock().map_err(|_| INVALID)?;
        match &*cache {
            Some((old, p)) if old == g => return Ok(p.clone()),
            Some((old, _)) => Some(old.clone()),
            None => None,
        }
    };
    let json = read(g, 0)?;
    let bytes = read(g, 1)?;
    let id = format!(
        "{}{}",
        crate::hash::sha256(&json),
        crate::hash::sha256(&bytes)
    );
    let config: Config = serde_json::from_slice(&json).map_err(|_| INVALID)?;
    if !config.valid() {
        return Err(INVALID);
    }
    let anchors = bank(&bytes).ok_or(INVALID)?;
    if generation()?.ne(g) {
        return Err(INVALID);
    }
    let pack = Arc::new(ModelPack {
        config,
        anchors,
        id,
    });
    // Another worker may have published a pack while we were decoding.
    let mut cache = CACHE.lock().map_err(|_| INVALID)?;
    if let Some((current, shared)) = &*cache {
        if current == g {
            return Ok(shared.clone());
        }
        if Some(current) != previous.as_ref() {
            return Err(INVALID);
        }
    }
    let replaced = cache.replace((g.clone(), pack.clone()));
    drop(cache);
    drop(replaced);
    Ok(pack)
}
