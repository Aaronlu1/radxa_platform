//! robotd —— **唯一碰 `/dev/ttyS2` 的进程**。
//!
//! 它是从 `busd` 长出来的：**干的是同一件事**（周期读机身 IMU + 舵机面板，
//! 写成 `/run` 下的文件给网页看），但换了三点：
//!
//! | | `busd`（bash） | `robotd` |
//! |---|---|---|
//! | 形状 | 每 2 秒 **spawn 两个 `servoprobe` 子进程** | ⭐ **一个常驻进程** |
//! | 总线的锁 | 只在每次读的那几毫秒里持有 | ⭐ **常年持有** → 独占从"大多时候"变成"**一直**" |
//! | 页面的数据 | 靠解析子进程的 stdout | ⭐ 直接调 `robot-device`（**判据和排版只有一份**） |
//!
//! ⭐ 前两条是**低功耗**（不再每秒 fork、不再每次 `stty`）和**所有权**（README 三条规矩 #2）。
//!
//! ⚠️ **今天只有【监控模式】：一条写操作都没有。**
//!    控制模式（50 Hz 循环）是下一步 —— 那时监控会**降级成"每 N 拍抽一次"**，
//!    但**跑在同一个进程里**（控制层方案 §2：**主人始终只有一个**）。
//!
//! ── 输出（和 `tofd` / `audiod` 一个形状：一行 key=value，原子写）──────
//!   `/run/robotd/imu.txt`      机身 IMU 一行（格式见 `robot_device::imu::imu_line`）
//!   `/run/robotd/servo-panel`  舵机总线面板（契约见 `robot_core::panel`）

use robot_device::{imu, servo, Bus, BUS_IMU_ID};
use std::time::Duration;

fn env_str(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn env_num<T: std::str::FromStr>(key: &str, default: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// ⭐ **原子写**：读者永远看不到写了一半的行（同 `tofd` / `audiod`）。
///
/// ⚠️ 先写 `.tmp` 再 `rename` —— 同一个文件系统里的 rename 是原子的，
///    所以 webd 要么看到旧的完整内容，要么看到新的完整内容，**不会看到半行**。
fn put(path: &str, content: &str) -> std::io::Result<()> {
    let tmp = format!("{path}.tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

fn main() {
    let dev = env_str("ROBOTD_DEV", "/dev/ttyS2");
    let baud: u32 = env_num("ROBOTD_BAUD", 1_000_000);
    let imu_id: u8 = env_num("ROBOTD_IMU_ID", BUS_IMU_ID);
    let sleep_ms: u64 = env_num("ROBOTD_SLEEP_MS", 200); // ⭐ 5 Hz —— 低功耗准则
    let scan_every: u64 = env_num("ROBOTD_SCAN_EVERY", 10); // 0.5 Hz
    let imu_out = env_str("ROBOTD_IMU_OUT", "/run/robotd/imu.txt");
    let panel_out = env_str("ROBOTD_PANEL_OUT", "/run/robotd/servo-panel");
    // ⭐ **这台机器现在应该有哪些舵机** —— 是【配置事实】，由 machine.conf 的 drop-in 给。
    //    ⚠️ 拆掉的要从这份单子里去掉，否则网页报"缺 N 台"（**误报**：
    //       "不在"和"坏了"是两件事）。
    let ids: Vec<u8> = env_str("ROBOTD_SERVO_IDS", "")
        .split_whitespace()
        .filter_map(|s| s.parse().ok())
        .collect();
    let bus_label: String = dev
        .rsplit('/')
        .next()
        .unwrap_or(dev.as_str())
        .to_string();

    // ⭐⭐ **开总线 = 拿独占锁**（`Bus::open` 里那把）。
    //    拿不到就**明确退出**，由 systemd 拉起重试 —— 绝不去跟别人交错。
    let mut bus = match Bus::open(&dev, baud, 6000) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("打不开 {dev}：{e}");
            std::process::exit(1);
        }
    };

    eprintln!(
        "robotd 起来了： {dev} @ {baud} · IMU {imu_id} · {} 台舵机 · {} ms/拍 · 面板每 {scan_every} 拍",
        ids.len(),
        sleep_ms
    );

    // ⚠️ `ok_once`：**只在从来没成功过的时候**才写错误行。
    //    成功过之后再失败 → 保留上次好值（ts 会变旧，网页据此显示"数据 N 秒前"）。
    let mut ok_once = false;
    let mut n: u64 = 0;

    loop {
        // ── ① 机身 IMU ────────────────────────────────────────────
        let reading = bus.read_bus_imu(3);
        match &reading {
            // ⚠️⚠️ SFLP 还没写表（三个 half 全 0）→ **不是"姿态是原点"** → 什么都不做，
            //     保留上次好值。页面上宁可显示"3 秒前的读数"，
            //     也不能显示一个**编出来的"直立"**。
            Some(r) if r.quat_missing => {}
            _ => {
                let line = imu::imu_line(now_ms(), imu_id, reading.as_ref());
                if reading.is_some() {
                    ok_once = true;
                }
                if reading.is_some() || !ok_once {
                    if let Err(e) = put(&imu_out, &line) {
                        eprintln!("写 {imu_out} 失败：{e}");
                    }
                }
            }
        }

        // ── ② 每 N 拍扫一次舵机（默认 0.5 Hz）──────────────────────
        // ⚠️ **不能跟 IMU 一样 5 Hz**：一轮是 N 次事务，半双工线上这就是在抢带宽。
        n += 1;
        if scan_every > 0 && n % scan_every == 0 {
            let panel = servo::servo_panel(&mut bus, &ids, &bus_label);
            if let Err(e) = put(&panel_out, &robot_core::panel::to_text(&panel)) {
                eprintln!("写 {panel_out} 失败：{e}");
            }
        }

        std::thread::sleep(Duration::from_millis(sleep_ms));
    }
}

/// 给 `cargo test` 用的一点点：`put` 的原子性（不半行）。
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn 原子写不会留下半行() {
        let dir = std::env::temp_dir().join(format!("robotd-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.txt");
        let ps = p.to_str().unwrap();
        put(ps, "第一行\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "第一行\n");
        put(ps, "第二行\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "第二行\n");
        // ⚠️ `.tmp` 不许留下（留下的会被下一次 put 覆盖，但那说明 rename 没成功）
        assert!(!Path::new(&format!("{ps}.tmp")).exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
