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
//!   ⭐ `/run/robotd/trace.words` / `trace.state`  **时序 trace**（见 `robot_core::trace`）——
//!      ⚠️ **默认不录**：只有 [`trace_req`] 那个请求文件里来了「开始」才录（低功耗）
//!
//! ── ⭐ trace 怎么工作的（🔁 同 `audio-req`：webd 只写请求，谁持有设备谁干活）──
//!   `/run/webd/trace-req`   webd 写：`ts=<毫秒> cmd=start timeout_ms=N` / `cmd=stop`
//!   `/run/robotd/trace.state` 本进程写：`state=… records=… bytes=… trace_us_max=…`
//!   `/run/robotd/trace.words` 本进程写：**真录完了才写一次**（fetch 模式）
//!   ⭐ `ts` 当请求号：只处理没见过的 `ts` ⇒ **谁都不用删那个文件**

use robot_core::trace::{self, Recorder, RecState, Req, Status};
use robot_device::{imu, servo, Bus, BUS_IMU_ID};
use std::time::{Duration, Instant};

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

/// ⭐ **原子写字节**（trace 的字流是二进制，`put` 只收字符串）
fn put_bytes(path: &str, content: &[u8]) -> std::io::Result<()> {
    let tmp = format!("{path}.tmp");
    std::fs::write(&tmp, content)?;
    std::fs::rename(&tmp, path)
}

/// 看一眼 trace 请求文件（⚠️ 读不到/拆不出来就是 `None` —— ⛔ 不猜）
fn read_req(path: &str) -> Option<Req> {
    let s = std::fs::read_to_string(path).ok()?;
    trace::parse_req(&s)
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

    // ── trace（第 2 步）:请求文件 · 字流 · 状态 ──────────────────────
    let trace_req = env_str("ROBOTD_TRACE_REQ", "/run/webd/trace-req");
    let trace_out = env_str("ROBOTD_TRACE_OUT", "/run/robotd/trace.words");
    let trace_state = env_str("ROBOTD_TRACE_STATE", "/run/robotd/trace.state");
    // ⚠️ **按名字取信号号** —— ⛔ 别手抄数字
    //    （🧪 手抄过一次，把值发给了另一根信号，被 `ValueTooWide` 当场逮住）
    const NAMES: [&str; 12] = [
        "period_us", "work_us", "read_us", "calc_us", "write_us", "idle_us", "all_missing",
        "release", "writes", "missed", "suspended", "suspend_ms",
    ];
    let sids: Vec<u16> = NAMES
        .iter()
        .map(|n| trace::sid_of(n).expect("trace 的信号名写错了"))
        .collect();
    let tick_sid = trace::sid_of("tick").expect("tick");

    /// 上一拍的测量 —— ⭐ **下一拍的开头**才把它发出去
    /// （因为"这一拍睡了多久"要等**睡完**才知道 ⇒ 只能事后发）
    struct Meas {
        t_us: u64,
        work_us: u64,
        read_us: u64,
        missing: bool,
        missed: u64,
    }

    // ⚠️ `ok_once`：**只在从来没成功过的时候**才写错误行。
    let mut ok_once = false;
    let mut n: u64 = 0;

    // ── trace 的运行状态 ──
    let mut last_req_ts: u64 = 0;
    let mut rec: Option<Recorder> = None;
    let mut rec_t0: Option<Instant> = None;
    let mut rec_timeout_ms: u64 = trace::DEFAULT_TIMEOUT_MS;
    let mut trace_us_max: u64 = 0;
    let mut vals: Vec<(u16, u64)> = Vec::with_capacity(NAMES.len());
    let mut prev_top: Option<Instant> = None;
    let mut last: Option<Meas> = None;
    let mut missed: u64 = 0;

    // 开机先写一次状态 —— 网页一打开就知道"没在录"
    let idle = Status {
        state: RecState::Idle,
        records: 0,
        bytes: 0,
        timeout: false,
        full: false,
        saturated: false,
        elapsed_ms: 0,
        trace_us_max: 0,
    };
    if let Err(e) = put(&trace_state, &trace::status_line(&idle)) {
        eprintln!("写 {trace_state} 失败：{e}");
    }

    loop {
        let t_top = Instant::now();
        let period_us = prev_top
            .map(|p| t_top.duration_since(p).as_micros() as u64)
            .unwrap_or(0);
        prev_top = Some(t_top);

        // ── ⓪ 看一眼 trace 请求（⭐ 每拍都看：文件就一行，代价可忽略）────
        let mut want_stop = false;
        if let Some(req) = read_req(&trace_req) {
            if req.ts() != last_req_ts {
                last_req_ts = req.ts();
                match req {
                    Req::Start { timeout_ms, .. } => {
                        // ⭐ **上限 = 超时 × 每拍条数**（**算出来的**，不是拍的 —— 方案 §3.3）
                        let per_tick = 2 + NAMES.len(); // 时间锚 + 时间戳 + 各值
                        let mut r = Recorder::new(req.max_records(sleep_ms, per_tick));
                        r.begin(); // ⚠️ **每次开始都从零**（两次采集不能混）
                        rec = Some(r);
                        rec_t0 = Some(Instant::now());
                        rec_timeout_ms = timeout_ms;
                        trace_us_max = 0;
                        eprintln!("robotd/trace: ▶ 开始（超时上限 {timeout_ms} ms）");
                    }
                    Req::Stop { .. } => want_stop = true,
                }
            }
        }

        // ── ① 把【刚结束的那一拍】发出去 ──────────────────────────
        //    ⭐ 在这儿发（而不是在拍尾）是因为 `idle_us = period - work`
        //      —— **这一拍睡了多久，要等睡完才知道**
        if let (Some(r), Some(m)) = (rec.as_mut(), last.as_ref()) {
            let t3 = Instant::now();
            vals.clear();
            vals.push((sids[0], period_us));
            vals.push((sids[1], m.work_us));
            vals.push((sids[2], m.read_us));
            vals.push((sids[3], 0)); // calc —— ⚠️ 监控模式没有这一段（控制模式才有）
            vals.push((sids[4], 0)); // write —— 同上
            vals.push((sids[5], period_us.saturating_sub(m.work_us))); // idle = 剩下的
            vals.push((sids[6], u64::from(m.missing)));
            vals.push((sids[7], 0)); // release —— 现在没有控制环
            vals.push((sids[8], 0)); // writes —— 现在没有写操作
            vals.push((sids[9], m.missed));
            vals.push((sids[10], 0)); // suspended
            vals.push((sids[11], 0)); // suspend_ms
            r.tick(tick_sid, m.t_us, &vals);
            trace_us_max = trace_us_max.max(t3.elapsed().as_micros() as u64);
        }
        last = None;

        // ── ② 机身 IMU ────────────────────────────────────────────
        let reading = bus.read_bus_imu(3);
        let read_us = t_top.elapsed().as_micros() as u64;
        let missing = reading.is_none();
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

        // ── ③ 每 N 拍扫一次舵机（默认 0.5 Hz）──────────────────────
        // ⚠️ **不能跟 IMU 一样 5 Hz**：一轮是 N 次事务，半双工线上这就是在抢带宽。
        n += 1;
        if scan_every > 0 && n % scan_every == 0 {
            let (panel, stats) = servo::servo_panel_stats(&mut bus, &ids, &bus_label);
            // ⭐ 顺手把"几台没应答"留下来给 trace（**不额外读一次总线**）
            missed = stats.missed() as u64;
            if let Err(e) = put(&panel_out, &robot_core::panel::to_text(&panel)) {
                eprintln!("写 {panel_out} 失败：{e}");
            }
        }
        let work_us = t_top.elapsed().as_micros() as u64;

        // ── ④ 收尾 / 写状态 ───────────────────────────────────────
        if let Some(r) = rec.as_mut() {
            let elapsed_ms = rec_t0.map(|t| t.elapsed().as_millis() as u64).unwrap_or(0);
            // ⭐ **超时**：防忘记关（用户点名的）—— 到点自己停
            let timeout = rec_timeout_ms > 0 && elapsed_ms >= rec_timeout_ms;
            let why = if want_stop {
                Some("人按的停止")
            } else if timeout {
                Some("到超时上限")
            } else if r.full() {
                Some("到缓冲上限")
            } else {
                None
            };
            if let Some(why) = why {
                r.finish(timeout);
                // ⭐ **真录完了才写一次字流**（fetch 模式）——
                //    每拍都写整个缓冲是 O(n²) 的 I/O，没必要
                if let Err(e) = put_bytes(&trace_out, r.bytes()) {
                    eprintln!("写 {trace_out} 失败：{e}");
                }
                let st = Status {
                    state: RecState::Done,
                    records: r.records(),
                    bytes: r.bytes().len(),
                    timeout,
                    full: r.full(),
                    saturated: r.saturated() > 0,
                    elapsed_ms,
                    trace_us_max,
                };
                if let Err(e) = put(&trace_state, &trace::status_line(&st)) {
                    eprintln!("写 {trace_state} 失败：{e}");
                }
                eprintln!(
                    "robotd/trace: ■ 停（{why}）· {} 条 / {} 字节 / {} ms · 每拍最多花 {trace_us_max} µs",
                    r.records(),
                    r.bytes().len(),
                    elapsed_ms
                );
                rec = None;
                rec_t0 = None;
            } else {
                let st = Status {
                    state: RecState::Recording,
                    records: r.records(),
                    bytes: r.bytes().len(),
                    timeout: false,
                    full: r.full(),
                    saturated: r.saturated() > 0,
                    elapsed_ms,
                    trace_us_max,
                };
                if let Err(e) = put(&trace_state, &trace::status_line(&st)) {
                    eprintln!("写 {trace_state} 失败：{e}");
                }
            }
        }

        // ── ⑤ 这一拍的测量留给**下一拍的开头**去发 ──
        if let Some(t0) = rec_t0 {
            last = Some(Meas {
                t_us: t_top.duration_since(t0).as_micros() as u64,
                work_us,
                read_us,
                missing,
                missed,
            });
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
