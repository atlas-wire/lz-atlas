#![forbid(unsafe_code)]
use crate::{Result, hash::keccak256};
pub type Address = [u8; 20];
pub const SEL_PLACE_ORDER: [u8; 2] = [0x61, 0xcd];
pub const SEL_CANCEL_ORDER: [u8; 2] = [0x65, 0x5f];
pub const SEL_CANCEL_ALL_AFTER: [u8; 2] = [0xb3, 0x01];
pub const SEL_TRANSFER: [u8; 2] = [0x6e, 0x61];
pub const SEL_SET_INSTRUCTION_KEY: [u8; 2] = [0xef, 0x2b];
pub(crate) struct Frame<const N: usize> {
    data: [u8; N],
    len: usize,
}
impl<const N: usize> Frame<N> {
    pub(crate) fn new() -> Self {
        Self {
            data: [0; N],
            len: 0,
        }
    }
    pub(crate) fn extend(&mut self, bytes: impl AsRef<[u8]>) {
        let bytes = bytes.as_ref();
        self.data[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }
    pub(crate) fn push(&mut self, byte: u8) {
        self.extend([byte]);
    }
}
impl<const N: usize> std::ops::Deref for Frame<N> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.data[..self.len]
    }
}
pub fn hex(b: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(2 + b.len() * 2);
    s.push_str("0x");
    for x in b {
        s.push(DIGITS[(x >> 4) as usize] as char);
        s.push(DIGITS[(x & 15) as usize] as char);
    }
    s
}
pub fn bytes<const N: usize>(s: &str) -> Result<[u8; N]> {
    let raw = s.strip_prefix("0x").ok_or("missing 0x prefix")?;
    if raw.len() != 2 * N
        || !raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(format!("expected {N} lowercase hex bytes"));
    }
    let mut out = [0; N];
    for (i, x) in out.iter_mut().enumerate() {
        *x = u8::from_str_radix(&raw[i * 2..i * 2 + 2], 16).unwrap();
    }
    Ok(out)
}
pub fn units(s: &str, scale: u32) -> Result<u128> {
    if scale > 38 {
        return Err("unsupported asset scale".into());
    }
    let (whole, part) = s.split_once('.').unwrap_or((s, ""));
    if whole.is_empty()
        || s.ends_with('.')
        || part.len() > scale as usize
        || !whole
            .bytes()
            .chain(part.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(format!("invalid decimal at scale {scale}: {s}"));
    }
    whole
        .bytes()
        .chain(part.bytes())
        .chain(std::iter::repeat_n(b'0', scale as usize - part.len()))
        .try_fold(0u128, |a, b| {
            a.checked_mul(10)?.checked_add((b - b'0') as u128)
        })
        .ok_or_else(|| "decimal overflow".into())
}
pub fn decimal(value: u128, scale: u32) -> Result<String> {
    if scale > 38 {
        return Err("unsupported asset scale".into());
    }
    let s = value.to_string();
    if scale == 0 {
        return Ok(s);
    }
    let scale = scale as usize;
    let raw = if s.len() <= scale {
        format!("0.{}{}", "0".repeat(scale - s.len()), s)
    } else {
        let split = s.len() - scale;
        format!("{}.{}", &s[..split], &s[split..])
    };
    Ok(raw.trim_end_matches('0').trim_end_matches('.').to_string())
}
pub fn amount(s: &str, scale: u32) -> Result<i64> {
    let n = i64::try_from(units(s, scale)?).map_err(|_| "amount exceeds wire width")?;
    if n == 0 {
        return Err("amount must be positive".into());
    }
    Ok(n)
}
pub fn market(id: u64) -> Result<[u8; 5]> {
    if id >> 32 > 1 {
        return Err("unknown market tag".into());
    }
    Ok(id.to_be_bytes()[3..].try_into().unwrap())
}
pub fn nonce(ms: u64, last: u64, ch: u8) -> Result<u64> {
    if ch > 3 || ms >= 1 << 45 || last != 0 && (last & 255 != u64::from(ch) || last >> 63 != 0) {
        return Err("invalid nonce inputs".into());
    }
    let next = ((ms << 18) | u64::from(ch)).max(if last == 0 {
        u64::from(ch) + 256
    } else {
        last.checked_add(256).ok_or("nonce overflow")?
    });
    if next >> 63 != 0 || next >> 18 >= ms + 10000 {
        return Err("nonce outside venue clock window".into());
    }
    Ok(next)
}
pub fn opaque(tx: &[u8]) -> [u8; 32] {
    let mut frame = [0; 88];
    frame[..2].copy_from_slice(&[25, 0]);
    frame[2..22].copy_from_slice(&keccak256(b"atlas/transaction/v1")[12..]);
    frame[23] = 1;
    frame[24..56].copy_from_slice(&keccak256(b"atlas"));
    frame[56..].copy_from_slice(&keccak256(tx));
    keccak256(&frame)
}
pub fn word(n: u64) -> [u8; 32] {
    let mut w = [0; 32];
    w[24..].copy_from_slice(&n.to_be_bytes());
    w
}
pub fn addr(a: Address) -> [u8; 32] {
    let mut w = [0; 32];
    w[12..].copy_from_slice(&a);
    w
}
pub fn words(parts: &[[u8; 32]]) -> [u8; 32] {
    let mut hash = crate::hash::Keccak256::new();
    for p in parts {
        hash.update(p)
    }
    hash.finalize()
}
pub fn domain(chain: u64, salt: &[u8]) -> [u8; 32] {
    words(&[
        keccak256(b"EIP712Domain(string name,string version,uint256 chainId,bytes32 salt)"),
        keccak256(b"atlas"),
        keccak256(b"1"),
        word(chain),
        keccak256(salt),
    ])
}
pub fn typed(chain: u64, salt: &[u8], body: [u8; 32]) -> [u8; 32] {
    let mut h = crate::hash::Keccak256::new();
    h.update(&[25, 1]);
    h.update(&domain(chain, salt));
    h.update(&body);
    h.finalize()
}
pub fn transaction(
    chain: u32,
    authority: Address,
    signer: Address,
    nonce: &[u8],
    cmd: &[u8],
) -> Vec<u8> {
    let mut t = Vec::with_capacity(44 + nonce.len() + cmd.len());
    t.extend(chain.to_be_bytes());
    t.extend(authority);
    t.extend(signer);
    t.extend(nonce);
    t.extend(cmd);
    t
}
pub fn envelope(tx: &[u8], domain: Option<u64>, sig: [u8; 65]) -> String {
    let mut raw = Vec::with_capacity(tx.len() + 76);
    raw.extend([0, if domain.is_some() { 0x11 } else { 1 }]);
    raw.extend(tx);
    if let Some(d) = domain {
        raw.extend(d.to_be_bytes())
    }
    raw.push(65);
    raw.extend(sig);
    hex(&raw)
}
