//! ⭐ **一个「开机以来的微秒数」** —— 给**跨进程对齐**用（帧 ↔ IMU ↔ 舵机 ↔ ToF）。
//!
//! ── ⛔ 为什么不用墙钟 ─────────────────────────────────────────────
//!   这块板的 **RTC 是坏的**（读出来 2017 年）、NTP 还会**跳**它
//!   ⇒ 拿墙钟记的时刻**不能用来算两个进程之间差了多久**
//!   （🔁 [core::trace] 那条「绝不用墙钟」· [D-042]）。
//!   ⚠️ 而**状态文件里的 `ts=` 仍然是墙钟** —— 那是给**人**看「多久以前」用的 ✓。
//!   ⭐ 所以两件事分开：**给人看**用墙钟 · **给对齐**用单调 ⇒ 多一个 `mono_us=` 字段 ✓
//!
//! ── 怎么拿（⭐ 零依赖：不加 crate、不写 unsafe）──────────────────
//!   `std::time::Instant`（在 Linux 上就是 `CLOCK_MONOTONIC` ✓）
//!   + **启动时和 `/proc/uptime` 对一次表** ⇒ 得到一个「**全系统同一个原点**」的数。
//!   ⚠️ 那次对表把**原点**钉在 **10 ms** 粒度上（`/proc/uptime` 只到百分之一秒）——
//!      对「帧 47 ms / IMU 200 ms」这个尺度够用 ✓；
//!      要更准，得让所有进程直接取**同一个时钟**（见 [摄像头-方案] 0.2b 那个自持 fd 的小工具）。
//!   ⚠️ `/proc/uptime` 是 `CLOCK_BOOTTIME`，而 `Instant` 是 `CLOCK_MONOTONIC` ——
//!      两者只在**睡过**的时候差（这块板不睡 ⇒ 现在一样 ✓；睡眠态那轮要重新看）。
//!
//! 🔁 决策见 `cmemory/10-决策日志.md` 的 **D-042**；方案见 `docs/摄像头-方案.md` §四 0.1。

use std::sync::OnceLock;
use std::time::Instant;

static BASE: OnceLock<(Instant, u64)> = OnceLock::new();

/// 开机以来的微秒数（**单调**、**全系统同一个原点**）。
///
/// ⚠️ 它**不是**给人看的时刻 —— 人看的是 `ts=`（墙钟）。这个只用来**算差**。
pub fn mono_us() -> u64 {
    let (t0, up0) = BASE.get_or_init(|| {
        let up = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| {
                s.split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<f64>().ok())
            })
            .unwrap_or(0.0);
        (Instant::now(), (up * 1_000_000.0) as u64)
    });
    up0 + t0.elapsed().as_micros() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ⭐ ① 它会走 ② 它**不是墙钟**（判据就是按第 ② 条抓"拿墙钟当单调"那种错的）
    #[test]
    fn 单调戳会走_而且不是墙钟() {
        let a = mono_us();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let b = mono_us();
        assert!(b > a, "⭐ 单调钟必须往前走：{a} → {b}");
        assert!(b - a >= 15_000, "睡了 20 ms，至少该走 15 ms：走了 {} µs", b - a);
        // ⛔ 墙钟是 1.7e15 µs 那个量级 ⇒ 这里必须远小于它
        //    （1e14 µs ≈ 3.17 年的开机时长 ⇒ 阈值放这么宽也不会误伤 ✓）
        assert!(
            a < 100_000_000_000_000,
            "这个数太大，像**墙钟**而不是「开机以来」：{a}"
        );
    }

    /// ⭐ 和 `/proc/uptime` 一个量级（同一个原点的意思）
    #[test]
    fn 和开机秒数对得上() {
        let up = std::fs::read_to_string("/proc/uptime")
            .expect("这台机器该有 /proc/uptime")
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<f64>().ok())
            .expect("uptime 该有第一个字段、且是个数");
        let d = (mono_us() as f64 / 1e6 - up).abs();
        assert!(d < 5.0, "和 /proc/uptime 差了 {d} 秒 —— 原点不对？");
    }
}
