//! Basic 认证（局域网明文，见 cmemory/12-安全检查表）
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

// ── 认证 ────────────────────────────────────────────────────────
pub(crate) fn check_auth(header: &str) -> bool {
    // 形如 "basic dXNlcjpwYXNz"
    let b64 = match header.split_whitespace().nth(1) {
        Some(v) => v,
        None => return false,
    };
    let raw = match b64_decode(b64) {
        Some(v) => v,
        None => return false,
    };
    let got = match String::from_utf8(raw) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let want = match fs::read_to_string(AUTH_FILE) {
        Ok(v) => v.trim().to_string(),
        Err(_) => return false, // 没配凭据 = 一律拒绝（fail closed）
    };
    // ⚠️ 定长比较省了；局域网单人面板，不做时序攻击防护
    got == want
}

/// 极简 base64 解码（std 里没有）。够用就行。
///
/// ⚠️ **踩过的坑**：`buf` 必须【每次取完字节就掩掉已消费的位】。
///    不掩的话 `buf <<= 6` 累积几轮就溢出 u32 ——
///    release 构建下溢出是【静默回绕】（不 panic），解出来的字节全错。
///    表现是"正确密码也 401"，很难看出是解码器的锅。
pub(crate) fn b64_decode(s: &str) -> Option<Vec<u8>> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for c in s.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' {
            continue;
        }
        let v = T.iter().position(|&x| x == c)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1; // ← 关键：只留下还没用的位
        }
    }
    Some(out)
}
