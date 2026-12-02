//! 系统信息与日志尾巴（全走 /proc /sys，不起子进程）
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

// ── 系统信息（全走 /proc 和 /sys，不起子进程）────────────────────
pub(crate) fn read_trim(p: &str) -> String {
    fs::read_to_string(p)
        .map(|v| v.trim().to_string())
        .unwrap_or_else(|_| "—".into())
}

pub(crate) fn uptime_human() -> String {
    let raw = read_trim("/proc/uptime");
    let secs = raw
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{d} 天 {h} 时")
    } else if h > 0 {
        format!("{h} 时 {m} 分")
    } else {
        format!("{m} 分")
    }
}

pub(crate) fn mem_human() -> String {
    let s = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let get = |k: &str| -> u64 {
        s.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    };
    let total = get("MemTotal:");
    let avail = get("MemAvailable:");
    let pct = if total > 0 {
        (total - avail) * 100 / total
    } else {
        0
    };
    format!("{:.1}/{:.1} GiB", (total - avail) as f64 / 1048576.0, total as f64 / 1048576.0)
        .to_string()
        + &format!(" ({pct}%)")
}

pub(crate) fn temp_c() -> Option<f64> {
    let raw = read_trim("/sys/class/thermal/thermal_zone0/temp");
    raw.parse::<f64>().ok().map(|v| v / 1000.0)
}

// ── 日志尾巴 ────────────────────────────────────────────────────
pub(crate) fn tail(path: &str, n: usize) -> String {
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return format!("（打不开 {path}：{e}）"),
    };
    // ⚠️ 从尾部读，别整个读进来 —— /var/log 挂在 zram 上，可能有几十 MB
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let want = 256 * 1024u64;
    let start = size.saturating_sub(want);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return "（定位失败）".into();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return "（读取失败）".into();
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    // 从尾部取 n 行；如果是从半截开始的，丢掉第一行（可能是断的）
    let skip = if start > 0 { 1 } else { 0 };
    let body = lines[skip.min(lines.len())..].to_vec();
    let take = body.len().saturating_sub(n);
    body[take..].join("\n")
}

pub(crate) fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
