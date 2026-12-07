use crate::{Result, hash::keccak256, wire::Address};
use std::{
    ffi::{CString, c_char, c_int, c_void},
    io::Read,
    os::unix::fs::PermissionsExt,
    path::Path,
    time::{Duration, Instant},
};
unsafe extern "C" {
    fn atlas_ready() -> c_int;
    fn atlas_random(p: *mut u8, n: usize);
    fn atlas_wipe(p: *mut u8, n: usize);
    fn atlas_pub(sk: *const u8, out: *mut u8) -> c_int;
    fn atlas_recover(d: *const u8, s: *const u8, out: *mut u8) -> c_int;
    fn atlas_sign(sk: *const u8, d: *const u8, out: *mut u8) -> c_int;
    fn atlas_box(enc: c_int, pw: *const u8, n: usize, blob: *mut u8, sk: *mut u8) -> c_int;
    fn atlas_http_open() -> *mut c_void;
    fn atlas_stop_signals() -> c_int;
    fn atlas_stopping() -> c_int;
    fn atlas_readable(fd: c_int, ms: c_int) -> c_int;
    fn atlas_has_websockets() -> c_int;
    fn atlas_http(
        handle: *mut c_void,
        url: *const c_char,
        api: *const c_char,
        auth: *const c_char,
        body: *const c_char,
        write: extern "C" fn(*const u8, usize, usize, *mut c_void) -> usize,
        data: *mut c_void,
    ) -> c_int;
    fn atlas_ws(url: *const c_char, api: *const c_char) -> *mut c_void;
    fn atlas_ws_close(h: *mut c_void);
    fn atlas_send(h: *mut c_void, data: *const u8, n: usize) -> c_int;
    fn atlas_recv(
        h: *mut c_void,
        data: *mut u8,
        n: usize,
        used: *mut usize,
        end: *mut c_int,
    ) -> c_int;
    fn atlas_read_password(
        prompt: *const c_char,
        out: *mut u8,
        cap: usize,
        len: *mut usize,
    ) -> c_int;
}
fn ready() -> Result<()> {
    if unsafe { atlas_ready() } == 1 {
        Ok(())
    } else {
        Err("native initialization failed".into())
    }
}
pub fn random<const N: usize>() -> Result<[u8; N]> {
    ready()?;
    let mut b = [0; N];
    unsafe { atlas_random(b.as_mut_ptr(), N) };
    Ok(b)
}
pub struct Key(Box<[u8; 32]>);
impl Drop for Key {
    fn drop(&mut self) {
        unsafe { atlas_wipe(self.0.as_mut_ptr(), 32) }
    }
}
impl Key {
    pub fn generate() -> Result<Self> {
        ready()?;
        loop {
            let mut k = Self(Box::new([0; 32]));
            unsafe { atlas_random(k.0.as_mut_ptr(), 32) };
            if k.address().is_ok() {
                return Ok(k);
            }
        }
    }
    pub fn address(&self) -> Result<Address> {
        let mut pk = [0; 65];
        if unsafe { atlas_pub(self.0.as_ptr(), pk.as_mut_ptr()) } != 1 {
            return Err("invalid instruction key".into());
        }
        Ok(keccak256(&pk[1..])[12..].try_into().unwrap())
    }
    pub fn sign(&self, d: &[u8; 32]) -> Result<[u8; 65]> {
        let mut s = [0; 65];
        if unsafe { atlas_sign(self.0.as_ptr(), d.as_ptr(), s.as_mut_ptr()) } != 1 {
            return Err("signature failed".into());
        }
        Ok(s)
    }
    pub fn seal(&mut self, pw: &[u8]) -> Result<Vec<u8>> {
        if pw.is_empty() {
            return Err("empty key password".into());
        }
        let mut b = [0; 88];
        if unsafe {
            atlas_box(
                1,
                pw.as_ptr(),
                pw.len(),
                b.as_mut_ptr(),
                self.0.as_mut_ptr(),
            )
        } == 0
        {
            return Err("key encryption failed".into());
        }
        Ok([b"LZAK1".as_slice(), &b].concat())
    }
    pub fn open(data: &[u8], pw: &[u8]) -> Result<Self> {
        ready()?;
        let mut b: [u8; 88] = data
            .strip_prefix(b"LZAK1")
            .ok_or("unknown keystore")?
            .try_into()
            .map_err(|_| "invalid keystore size")?;
        let mut k = Self(Box::new([0; 32]));
        if unsafe { atlas_box(0, pw.as_ptr(), pw.len(), b.as_mut_ptr(), k.0.as_mut_ptr()) } != 1 {
            return Err("cannot unlock keystore".into());
        }
        k.address()?;
        Ok(k)
    }
}
pub fn recovered(d: &[u8; 32], s: &[u8; 65]) -> Result<Address> {
    ready()?;
    let mut pk = [0; 65];
    if unsafe { atlas_recover(d.as_ptr(), s.as_ptr(), pk.as_mut_ptr()) } != 1 {
        return Err("invalid signature".into());
    }
    Ok(keccak256(&pk[1..])[12..].try_into().unwrap())
}
pub struct Password(Box<[u8; 4096]>, usize);
impl Password {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0[..self.1]
    }
}
impl Drop for Password {
    fn drop(&mut self) {
        unsafe { atlas_wipe(self.0.as_mut_ptr(), 4096) }
    }
}
pub fn password() -> Result<Password> {
    let mut pw = Password(Box::new([0; 4096]), 0);
    if let Some(path) = std::env::var_os("ATLAS_PASSWORD_FILE") {
        let mut file = std::fs::File::open(Path::new(&path)).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 || meta.len() > 4096 {
            return Err("password file must be private and at most 4096 bytes".into());
        }
        let mut total = 0usize;
        while total < 4096 {
            let n = file.read(&mut pw.0[total..]).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            total += n;
        }
        if total == 4096 {
            let mut extra = [0u8; 1];
            if file.read(&mut extra).map_err(|e| e.to_string())? > 0 {
                return Err("password file must be private and at most 4096 bytes".into());
            }
        }
        pw.1 = total;
        while pw.1 > 0 && matches!(pw.0[pw.1 - 1], b'\r' | b'\n') {
            pw.1 -= 1;
        }
    } else {
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            return Err(
                "set ATLAS_PASSWORD_FILE to unlock the instruction key noninteractively".into(),
            );
        }
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = LOCK.lock().map_err(|_| "password prompt unavailable")?;
        if unsafe {
            atlas_read_password(
                c"Instruction key password: ".as_ptr(),
                pw.0.as_mut_ptr(),
                4096,
                &mut pw.1,
            )
        } != 1
        {
            return Err("password prompt failed".into());
        }
        while pw.1 > 0 && matches!(pw.0[pw.1 - 1], b'\r' | b'\n') {
            pw.1 -= 1;
        }
    }
    if pw.1 == 0 {
        return Err("empty key password".into());
    }
    Ok(pw)
}
fn c(s: &str) -> Result<CString> {
    CString::new(s).map_err(|_| "invalid NUL byte".into())
}
fn header(api: Option<&str>) -> Result<CString> {
    if api.is_some_and(|s| s.bytes().any(|b| !(33..=126).contains(&b))) {
        return Err("invalid API key header".into());
    }
    c(&api.map(|s| format!("X-Api-Key: {s}")).unwrap_or_default())
}
extern "C" fn collect(data: *const u8, size: usize, count: usize, out: *mut c_void) -> usize {
    let Some(n) = size.checked_mul(count) else {
        return 0;
    };
    unsafe {
        let v = &mut *out.cast::<Vec<u8>>();
        if n > 16 * 1024 * 1024 - v.len() {
            return 0;
        }
        if n > 0 {
            v.extend_from_slice(std::slice::from_raw_parts(data, n))
        }
    }
    n
}
struct HttpHandle(*mut c_void);
unsafe impl Send for HttpHandle {}
impl Drop for HttpHandle {
    fn drop(&mut self) {
        unsafe { atlas_ws_close(self.0) }
    }
}
static HTTP_POOL: std::sync::Mutex<Vec<HttpHandle>> = std::sync::Mutex::new(Vec::new());
pub fn check_websockets() -> Result<()> {
    ready()?;
    if unsafe { atlas_has_websockets() } != 0 {
        Ok(())
    } else {
        Err("linked libcurl lacks WSS support; install a WebSocket-enabled libcurl and rebuild lz-atlas".into())
    }
}
pub fn http(url: &str, api: Option<&str>, body: Option<&str>) -> Result<(i32, Vec<u8>)> {
    http_auth(url, api, body, None)
}
pub fn http_auth(
    url: &str,
    api: Option<&str>,
    body: Option<&str>,
    bearer: Option<&str>,
) -> Result<(i32, Vec<u8>)> {
    let auth = match bearer {
        Some(s) if !s.is_empty() && s.bytes().all(|b| (33..=126).contains(&b)) => {
            c(&format!("Authorization: Bearer {s}"))?
        }
        None => c("")?,
        _ => return Err("invalid bearer token".into()),
    };
    ready()?;
    let body = body.map(c).transpose()?;
    let mut buf = Vec::new();
    let handle = HTTP_POOL
        .lock()
        .unwrap()
        .pop()
        .unwrap_or_else(|| HttpHandle(unsafe { atlas_http_open() }));
    if handle.0.is_null() {
        return Err("libcurl initialization failed".into());
    }
    let code = unsafe {
        atlas_http(
            handle.0,
            c(url)?.as_ptr(),
            header(api)?.as_ptr(),
            auth.as_ptr(),
            body.as_ref().map_or(std::ptr::null(), |b| b.as_ptr()),
            collect,
            (&mut buf as *mut Vec<u8>).cast(),
        )
    };
    let mut pool = HTTP_POOL.lock().unwrap();
    if pool.len() < 8 {
        pool.push(handle);
    }
    if code < 100 {
        return Err(format!("HTTP transport failed ({code})"));
    }
    Ok((code, buf))
}
pub struct Socket(*mut c_void);
impl Drop for Socket {
    fn drop(&mut self) {
        unsafe { atlas_ws_close(self.0) }
    }
}
impl Socket {
    pub fn open(url: &str, api: Option<&str>) -> Result<Self> {
        check_websockets()?;
        let p = unsafe { atlas_ws(c(url)?.as_ptr(), header(api)?.as_ptr()) };
        if p.is_null() {
            Err("WebSocket upgrade failed".into())
        } else {
            Ok(Self(p))
        }
    }
    pub fn send(&self, s: &str) -> Result<()> {
        if unsafe { atlas_send(self.0, s.as_ptr(), s.len()) } != 1 {
            Err("WebSocket send failed".into())
        } else {
            Ok(())
        }
    }
    pub fn recv(&self) -> Result<String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut out = Vec::new();
        let mut buf = [0; 8192];
        while Instant::now() < deadline {
            let (mut used, mut end) = (0, 0);
            let rc =
                unsafe { atlas_recv(self.0, buf.as_mut_ptr(), buf.len(), &mut used, &mut end) };
            if rc < 0 {
                return Err("WebSocket disconnected".into());
            }
            if rc > 0 {
                out.extend(&buf[..used]);
                if out.len() > 8 * 1024 * 1024 {
                    return Err("oversize frame".into());
                }
                if end != 0 {
                    return String::from_utf8(out).map_err(|_| "non-UTF8 message".into());
                }
            }
        }
        Err("WebSocket read timeout".into())
    }
}

pub(crate) fn cli_signals() -> Result<()> {
    if unsafe { atlas_stop_signals() } == 1 {
        Ok(())
    } else {
        Err("cannot install session signal handlers".into())
    }
}
pub(crate) fn stopping() -> bool {
    unsafe { atlas_stopping() != 0 }
}
pub(crate) fn readable(fd: i32) -> Result<bool> {
    match unsafe { atlas_readable(fd, 100) } {
        -1 => Err(std::io::Error::last_os_error().to_string()),
        0 => Ok(false),
        _ => Ok(true),
    }
}
