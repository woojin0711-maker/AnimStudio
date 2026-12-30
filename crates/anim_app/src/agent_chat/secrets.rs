use super::Provider;
use std::path::PathBuf;
#[cfg(windows)]
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

pub fn root() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .map(|p| p.join("AnimStudio").join("agent_chat"))
}
#[cfg(windows)]
pub fn token() -> Option<String> {
    let mut b = [0u8; 32];
    // SAFETY: stack buffer has exactly the supplied length and is writable.
    let code = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            b.as_mut_ptr(),
            32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    (code == 0).then(|| b.iter().map(|x| format!("{x:02x}")).collect())
}
#[cfg(not(windows))]
pub fn token() -> Option<String> {
    None
}

#[cfg(windows)]
fn crypt(bytes: &[u8], protect: bool) -> Option<Vec<u8>> {
    use std::ptr::{null, null_mut};
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().ok()?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI borrows the source for this call and returns a LocalAlloc allocation.
    unsafe {
        let ok = if protect {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pbData.is_null() {
            return None;
        }
        let buf = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let result = buf.to_vec();
        for byte in buf {
            std::ptr::write_volatile(byte, 0)
        }
        LocalFree(output.pbData.cast());
        Some(result)
    }
}
#[cfg(not(windows))]
fn crypt(_: &[u8], _: bool) -> Option<Vec<u8>> {
    None
}

fn file(p: Provider) -> Option<PathBuf> {
    let root = root()?;
    for x in root.ancestors() {
        if x.exists() && super::paths::link(x) {
            return None;
        }
    }
    let f = root.join(format!("{}.dpapi", p as usize));
    if f.exists() && super::paths::link(&f) {
        return None;
    }
    Some(f)
}
pub fn store(p: Provider, base: &str, key: &str) -> Option<()> {
    use std::io::Write;
    let f = file(p)?;
    if key.is_empty() {
        return None;
    }
    let bytes = crypt(&serde_json::to_vec(&(base, key)).ok()?, true)?;
    std::fs::create_dir_all(f.parent()?).ok()?;
    let temp = f.with_extension(token()?);
    let result = (|| {
        let mut h = std::fs::File::create_new(&temp).ok()?;
        h.write_all(&bytes).ok()?;
        h.sync_all().ok()?;
        drop(h);
        std::fs::rename(&temp, &f).ok()
    })();
    if result.is_none() {
        let _ = std::fs::remove_file(temp);
    }
    result
}
pub fn load(p: Provider, base: &str) -> Option<String> {
    let f = file(p)?;
    if f.metadata().ok()?.len() > 32768 {
        return None;
    }
    let (origin, key): (String, String) =
        serde_json::from_slice(&crypt(&std::fs::read(f).ok()?, false)?).ok()?;
    (base == origin).then_some(key)
}
pub fn delete(p: Provider) -> Option<()> {
    let f = file(p)?;
    if f.exists() {
        std::fs::remove_file(f).ok()?
    }
    Some(())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn dpapi_round_trip() {
        let bytes = crypt(b"secret-canary", true).unwrap();
        assert!(!bytes.windows(13).any(|s| s == b"secret-canary"));
        assert_eq!(crypt(&bytes, false).unwrap(), b"secret-canary");
        assert_ne!(token(), token());
    }
}
