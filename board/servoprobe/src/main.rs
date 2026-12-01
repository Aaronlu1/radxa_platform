// servoprobe —— 飞特（Feetech）总线工具：探活 / 读写寄存器 / 读 IMU / 出面板 / 量时序
//
// ⭐ **这一层只做两件事：解析命令行 + 把结果打印出来。**
//    协议、寄存器、判据全在 `robot-device` 里（那个 crate 有测试，能在宿主机跑）。
//    所以这个文件**没有一行协议代码** —— 它是"薄壳"。
//
// 用法：
//     servoprobe <设备> [波特率] [ID…]                      探活（PING）
//     servoprobe read  <设备> <波特率> <ID> <地址> <字节数>
//     servoprobe poke  <设备> <波特率> <ID> <地址> <偏差>    ⚠️ 写测试（读→写→读→写回）
//     servoprobe nudge <设备> <波特率> <ID> <偏差>           ⚠️ 让它挪一点（只写 2 字节目标）
//     servoprobe move  <设备> <波特率> <ID> <偏差>           ⚠️ 同上，但写**7 字节块**（会真动）
//     servoprobe dump  <设备> <波特率> <ID>                  只看线上原始字节
//     servoprobe imu   <设备> <波特率> [ID]                  读机身 IMU
//     servoprobe scan  <设备> <波特率> [ID…]                 逐台读反馈（一台一行）
//     servoprobe panel <设备> <波特率> [ID…]                 ⭐ 出**面板契约**（给 busd）
//     servoprobe bench <设备> <波特率> <几拍> [ID…]          ⭐ 量"一拍有多久"
//
// ── 帧长什么样 / 半双工的坑 ──────────────────────────────────────
//     见 `robot-device/src/frame.rs`（那里有图 + 那三个坑的注释）。
//
// ── 波特率 ──────────────────────────────────────────────────────
//     飞特 STS/SCS/HD 系列常见是 **1000000**（1 Mbps），默认按这个来。

use robot_core::panel::{Group, Panel, Row};
use robot_core::{RobotIo, State};
use robot_device::{frame, servo, Bus, ACCEL, BUS_IMU_ID, GOAL_POSITION, TORQUE_ENABLE, TORQUE_LIMIT};

/// 默认的舵机 ID 表（这块 HAT：10-14 左腿 / 20-24 颈头嘴 / 30-34 右腿）
fn default_ids() -> Vec<u8> {
    let mut v: Vec<u8> = (10..=14).collect();
    v.extend(20..=24);
    v.extend(30..=34);
    v
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let sub = args.get(1).map(|s| s.as_str()).unwrap_or("");

    // 子命令不动原有的用法：`servoprobe <设备> [波特率] [ID…]` 还是探活
    let (mode, rest): (&str, &[String]) = match sub {
        "read" | "poke" | "dump" | "imu" | "scan" | "nudge" | "panel" | "bench" | "sync"
        | "bench-sync" | "bench-write" | "release" | "torque" | "move" => (sub, &args[2..]),
        _ => ("ping", &args[1..]),
    };

    let dev = rest.first().cloned().unwrap_or_else(|| "/dev/ttyS2".into());
    let baud: u32 = rest
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(1000000);

    // ⭐ 读超时：默认 3（= 0.3 s）。
    //    ⚠️ 控制循环里要把它降到 ~0.2（= 2 ms）—— 见 bus.rs 里 `timeout_ds` 的注释。
    let deadline_us: u64 = std::env::var("SERVOPROBE_DEADLINE_US")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(6000)   // 默认 6 ms：够一次单台事务（中位 0.44 ms），又不给 300 ms 那种尾巴
        ;
    #[allow(unused)]
    let _old_timeout_ds: u8 = std::env::var("SERVOPROBE_TIMEOUT_DS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);

    let mut bus = match Bus::open(&dev, baud, deadline_us) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("打不开 {dev}：{e}");
            std::process::exit(2);
        }
    };

    match mode {
        "read" => do_read(&mut bus, &dev, baud, rest),
        "poke" => do_poke(&mut bus, &dev, baud, rest),
        "nudge" => do_nudge(&mut bus, &dev, baud, rest),
        "dump" => do_dump(&mut bus, &dev, baud, rest),
        "imu" => do_imu(&mut bus, &dev, baud, rest),
        "scan" => do_scan(&mut bus, &dev, baud, rest),
        "panel" => do_panel(&mut bus, &dev, baud, rest),
        "bench" => do_bench(&mut bus, &dev, baud, rest),
        "sync" => do_sync(&mut bus, &dev, baud, rest),
        "bench-sync" => do_bench_sync(&mut bus, &dev, baud, rest),
        "bench-write" => do_bench_write(&mut bus, &dev, baud, rest),
        "move" => do_move(&mut bus, rest),
        "release" => do_torque(&mut bus, 0, rest),
        "torque" => do_torque(&mut bus, 1, rest),
        _ => do_ping(&mut bus, &dev, baud, rest),
    }
}

fn ids_from(rest: &[String], from: usize) -> Vec<u8> {
    if rest.len() > from {
        rest[from..].iter().filter_map(|s| s.parse().ok()).collect()
    } else {
        default_ids()
    }
}

fn do_ping(bus: &mut Bus, dev: &str, baud: u32, rest: &[String]) {
    let ids = ids_from(rest, 2);
    println!("扫 {dev} @ {baud} baud，{} 个 ID", ids.len());
    println!();

    let mut found = Vec::new();
    for &id in &ids {
        match bus.ping(id, 3) {
            Some(0) => {
                println!("  ✅ ID {id:>3}  应答了（正常）");
                found.push(id);
            }
            Some(err) => {
                // ⚠️ 状态位非 0 **不是"没应答"** —— 它应答得好好的，
                //    只是**在报告自己身上有不正常的事**。这两件事必须分开说。
                println!("  ⚠️ ID {id:>3}  应答了，但报：{}", servo::err_meaning(err));
                found.push(id);
            }
            None => { /* 没应答：静默跳过（扫 253 个 ID 时不该刷屏） */ }
        }
    }

    println!();
    println!("────────── 汇总 ──────────");
    if found.is_empty() {
        println!("  没扫到任何设备。");
        println!("  ⚠️ 排查顺序：");
        println!("     1. 总线上有没有设备上电");
        println!("     2. 波特率对不对（飞特常见 1000000，也有 115200 的）");
        println!("     3. 引脚对不对（换个 m0/m1 试试）");
        println!("     4. 地线接没接（只有 TX/RX 没 GND 是最常见的翻车）");
    } else {
        println!("  扫到 {} 个：{:?}", found.len(), found);
    }
}

fn do_read(bus: &mut Bus, dev: &str, baud: u32, rest: &[String]) {
    let (id, addr, len) = match (
        rest.get(2).and_then(|s| s.parse::<u8>().ok()),
        rest.get(3).and_then(|s| s.parse::<u8>().ok()),
        rest.get(4).and_then(|s| s.parse::<u8>().ok()),
    ) {
        (Some(a), Some(b), Some(c)) => (a, b, c),
        _ => {
            eprintln!("用法：servoprobe read {dev} {baud} <ID> <地址> <字节数>");
            std::process::exit(2);
        }
    };

    let pkt = frame::read_packet(id, addr, len);
    println!("读 ID {id} 地址 {addr}（0x{addr:02X}）{len} 字节 @ {dev} {baud}");
    println!("  发： {}", hex(&pkt));

    let (got, raw) = bus.exchange(&pkt, id, 3, len as usize + 6);
    println!("  线上原始： {} 字节  {}", raw.len(), hex(&raw));
    println!("    （⭐ 前面那一截通常是我们自己的回声 —— 半双工，发什么都自己听得到）");

    match got {
        Some((0, data)) => {
            println!("  ⭐ 数据（十进制）： {:?}", data);
            if let Some(txt) = decode_hint(addr, &data) {
                println!("{txt}");
            }
        }
        Some((err, data)) => {
            println!("  ⚠️ 错误码 {err}（0x{err:02X}）：{}", servo::err_meaning(err));
            if data.is_empty() {
                println!("     （这一帧没有数据段）");
            } else {
                println!("     （但这一帧带了 {} 字节数据：{:?}）", data.len(), data);
            }
        }
        None => println!("  ❌ 没有合法应答（3 次重试都失败）—— 看上面的原始字节"),
    }
}

fn do_dump(bus: &mut Bus, dev: &str, baud: u32, rest: &[String]) {
    let id = match rest.get(2).and_then(|s| s.parse::<u8>().ok()) {
        Some(v) => v,
        None => {
            eprintln!("用法：servoprobe dump {dev} {baud} <ID>");
            std::process::exit(2);
        }
    };
    let pkt = frame::ping_packet(id);
    println!("PING ID {id} @ {dev} {baud}");
    println!("  发：     {}", hex(&pkt));
    let (got, raw) = bus.exchange(&pkt, id, 1, 6);
    println!("  线上原始： {}", hex(&raw));
    println!("    ⭐ 前 {} 字节应当是我们的回声", pkt.len());
    match got {
        Some((err, _)) => println!("  解析出： ID {id} —— {}", servo::err_meaning(err)),
        None => println!("  解析出： 没有合法帧（⚠️ 和「没应答」不是一回事，看上面的字节）"),
    }
}

fn do_imu(bus: &mut Bus, _dev: &str, _baud: u32, rest: &[String]) {
    let id: u8 = rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(BUS_IMU_ID);
    let ts = now_ms();
    if id != BUS_IMU_ID {
        // 只支持总线上那颗 —— 换 ID 的话下面那 12 字节的布局就不成立了
        eprintln!("⚠️ 只支持总线上的 IMU（ID {BUS_IMU_ID}）");
        std::process::exit(2);
    }
    match bus.read_bus_imu(3) {
        Some(r) => {
            let g = r.gyro;
            let mut line = format!(
                "ts={ts} ok=1 id={id} gx={:.6} gy={:.6} gz={:.6}",
                g[0], g[1], g[2]
            );
            if r.quat_missing {
                // ⚠️ 如实说"没有"，**不编一个 identity 出来**
                line.push_str(" quat_zero=1");
            } else {
                let q = r.quat;
                line.push_str(&format!(
                    " quat_zero=0 qx={:.5} qy={:.5} qz={:.5} qw={:.5}",
                    q[0], q[1], q[2], q[3]
                ));
            }
            line.push_str(&format!(
                " gxb={:.4} gyb={:.4} gzb={:.4}",
                r.gravity[0], r.gravity[1], r.gravity[2]
            ));
            println!("{line}");
        }
        None => println!("ts={ts} ok=0 id={id} error=no-answer"),
    }
}

fn do_scan(bus: &mut Bus, _dev: &str, _baud: u32, rest: &[String]) {
    let ids = ids_from(rest, 2);
    let mut lines = Vec::new();
    let mut found = 0;
    for &id in &ids {
        let js = bus.read_joint(id, 2);
        if js.present {
            found += 1;
            lines.push(format!(
                "d={id} pos={} volt={} temp={} status=0x{:02X}",
                js.pos, js.volt, js.temp, js.status
            ));
        } else {
            lines.push(format!("d={id} present=0"));
        }
    }
    println!("ts={} asked={} found={}", now_ms(), ids.len(), found);
    for l in lines {
        println!("{l}");
    }
}

/// LEN 字段用哪种算法：默认 **B（飞特官方 SDK 那种）**，
/// 设 `SERVOPROBE_SYNC_A=1` 换成 A 试。（🧪 猜不如量 —— 哪种有用是试出来的。）
fn sync_len_mode() -> bool {
    std::env::var("SERVOPROBE_SYNC_A").is_err()
}

/// `sync`：**一条请求读多台**，把结果打出来。
///
/// ⚠️ **全有或全无** —— 少一台就什么都读不到（见 `Bus::read_joints_sync`）。
fn do_sync(bus: &mut Bus, _dev: &str, _baud: u32, rest: &[String]) {
    let ids = ids_from(rest, 2);
    let sdk = sync_len_mode();
    let pkt = frame::sync_read_packet(0x38, 15, &ids, sdk);
    println!(
        "同步读 {} 台（LEN 约定 {}）—— 一条请求，设备依次应答",
        ids.len(),
        if sdk { "B：官方 SDK" } else { "A：帧自身" }
    );
    println!("  发： {}", hex(&pkt));
    let t0 = std::time::Instant::now();
    let (got, raw) = bus.read_joints_sync(&ids, sdk);
    let us = t0.elapsed().as_micros();
    // ⭐ 结果反常时**先看线上有什么** —— 是设备没答，还是我们解析错了
    println!("  线上原始： {} 字节  {}", raw.len(), hex(&raw));
    match got {
        Some(states) => {
            println!("  ⏱  {} µs（{:.2} ms）", us, us as f64 / 1000.0);
            for js in states {
                println!(
                    "  d={} pos={} volt={} temp={} status=0x{:02X}",
                    js.id, js.pos, js.volt, js.temp, js.status
                );
            }
        }
        None => {
            println!("  ❌ 整条事务失败（⚠️ **全有或全无**：只要有一台没应答就什么都没有）");
            println!("     排查：① 是不是有 ID 真的不在总线上（ID 表要只放装着的）");
            println!("           ② 换个 LEN 约定再试：SERVOPROBE_SYNC_A=1 servoprobe sync …");
        }
    }
}

/// `bench-sync`：和 `bench` 一样量时序，但用**同步读** ——
/// 这两条数放在一起才说明问题（⭐ 控制循环的预算就是它们决定的）。
fn do_bench_sync(bus: &mut Bus, _dev: &str, _baud: u32, rest: &[String]) {
    let n: usize = rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(100);
    let ids = ids_from(rest, 3);
    let sdk = sync_len_mode();

    println!("跑 {n} 拍，每拍**同步读** {} 台（LEN 约定 {}）", ids.len(), if sdk { "B" } else { "A" });
    println!("  （等待预算 {} µs）", bus.deadline_us);
    let mut durs: Vec<u128> = Vec::with_capacity(n);
    let mut fails = 0usize;
    for _ in 0..n {
        let t0 = std::time::Instant::now();
        let (got, _) = bus.read_joints_sync(&ids, sdk);
        durs.push(t0.elapsed().as_micros());
        if got.is_none() {
            fails += 1;
        }
    }
    let mut sorted = durs.clone();
    sorted.sort_unstable();
    let pct = |p: f64| sorted[((sorted.len() as f64 - 1.0) * p) as usize];
    println!();
    println!("  一拍(min)   {:>7} µs", sorted[0]);
    println!("  一拍(中位)  {:>7} µs", pct(0.50));
    println!("  一拍(P99)   {:>7} µs", pct(0.99));
    println!("  一拍(max)   {:>7} µs   ← ⚠️ 最坏那一拍才是判据", sorted[sorted.len() - 1]);
    println!("  整拍失败    {fails} / {n} 次   ← ⚠️ 同步读是**全有或全无**");
    println!();
    let worst_ms = sorted[sorted.len() - 1] as f64 / 1000.0;
    println!("  → 按最坏那一拍算：{} Hz（{:0.2} ms）", (1000.0 / worst_ms) as u64, worst_ms);
}

/// `move`：**真的让它动一下** —— 按参考实现量出来的做法（7 字节块）。
///
/// ⚠️⚠️ **和 `nudge` 的区别只有一处**，但那一处就是参考实现的关键主张：
///    `nudge` 只写 2 字节目标位置（42）；`move` 写 **7 字节块 @ `ACCEL(41)`**
///    （`acc | pos(2) | cur(2) | spd(2)`）—— 因为它说**只戳 42 不够**，
///    HD1910 的固件**不"武装"这次运动**。
///
/// 🧪 **2026-12-01 实测（ID 10）：块写进去了，但一步没走。**
///    `move … 10 +20` → 回读 `addr 42` = **`1134`**（= 位置 1114 + 20 ✓），
///    实际位置停在 `1113`。⭐ 12 台里只有这一台的目标寄存器不是 `0`。
///    → 所以**"块没写进去"排除了**；至于那台为什么不动，**还缺对照组**：
///      同一条命令打一台**已知能动**的舵机（ID 11）—— 它动 = 那台坏了；
///      它不动 = **问题在我们这边**。📌 2026-12-01 决定先搁置。
///
/// ⚠️ 这是**会真的让它动**的操作。所以：读当前位置 → 相对它 + 小偏差 →
///    写完**卸力**（回到"软"的状态）。偏差上限 ±200 计数（≈17.6°）。
fn do_move(bus: &mut Bus, rest: &[String]) {
    let (id, delta) = match (
        rest.get(2).and_then(|s| s.parse::<u8>().ok()),
        rest.get(3).and_then(|s| s.parse::<i32>().ok()),
    ) {
        (Some(a), Some(b)) if b.abs() <= 200 && b != 0 => (a, b),
        (Some(_), Some(b)) => {
            eprintln!("⚠️ 偏差 {b} 超出范围（±200 计数以内，且不为 0）");
            std::process::exit(2);
        }
        _ => {
            eprintln!("用法：servoprobe move <设备> <波特率> <ID> <偏差>");
            std::process::exit(2);
        }
    };

    let before = bus.read_joint(id, 2);
    if !before.present {
        eprintln!("❌ 读不到 ID {id} —— 先确认它在");
        std::process::exit(1);
    }
    let tq = bus.torque(id).unwrap_or(255);
    println!(
        "① 现状： pos={} · {} °C · {:.1} V · 力矩={} · 状态位 0x{:02X}",
        before.pos, before.temp, before.volt as f64 / 10.0, tq, before.status
    );

    let target = (before.pos as i32 + delta).clamp(0, 4095) as u16;
    println!("② 开力矩（addr 40 = 1）→ {}", if bus.write_reg(id, TORQUE_ENABLE, 1, 2) == Some(0) { "它收下了" } else { "⚠️ 没应答" });
    println!("③ ⭐ 写 **7 字节块** @ addr {ACCEL}： acc=0 · pos={target} · torque={TORQUE_LIMIT} · speed=0");
    println!("    （⚠️ 这是「启动一次运动」，和只写目标位置 2 字节【不是一回事】）");
    match bus.arm_move(id, target, TORQUE_LIMIT) {
        Some(0) => {}
        other => {
            eprintln!("   ⚠️ 写块返回 {other:?} —— 可能没武装起来");
        }
    }

    // ④ 采样 2 秒看它走没走
    let mut last = before;
    for _ in 0..8 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        let s = bus.read_joint(id, 2);
        if s.present {
            last = s;
        }
    }

    // ⑤ **卸力**（回到"软"的状态，也和进来时一致）
    let _ = bus.write_reg(id, TORQUE_ENABLE, 0, 2);
    let after = {
        let s = bus.read_joint(id, 2);
        if s.present {
            s
        } else {
            last
        }
    };
    let moved = after.pos as i32 - before.pos as i32;
    println!(
        "④ 结果： pos {} → {} （动了 {moved:+}，目标是 {delta:+}）· 温度 {} → {} °C · 力矩已回 {}",
        before.pos,
        after.pos,
        before.temp,
        after.temp,
        bus.torque(id).unwrap_or(255)
    );
    println!();
    if moved.abs() >= 5 {
        println!("  ✅ **它会动** —— 电机、齿轮、驱动都是好的。");
        println!("     ⭐ 那它之前「推不动」就只是【力矩开着】，不是坏了。");
    } else {
        println!("  ❌ **写 7 字节块也没能让它动** —— 这次真的不像「没武装」，更像【它不动了】：");
        println!("     · 电机/齿轮损坏，或者");
        println!("     · 它被机械卡住（那个关节现在是什么状态？）");
        println!("     ⚠️ 两种都要人看一眼才能分。");
    }
}

/// `release` / `torque`：**卸力** / 上力（写 `addr 40`）。
///
/// ⭐⭐ 为什么这条命令必须存在：它是**安全出口** ——
///    急停、看门狗、出异常时都要走它（`RobotIo::release_all` 就是干这个的）。
///    ⚠️ 而且**只有它能写绝对值**：`poke` 的语义是"写当前值 + 偏差"，
///       **偏差给 0 写下去的还是原值** —— 🧪 我就这么白试了一轮，误判成"写不动"。
///
/// ⚠️ 写 `addr 40 = 0` 会让关节**变软**（重力下会松）——
///    机器是散件时无所谓，**装好之后卸力意味着它会塌**。
fn do_torque(bus: &mut Bus, on: u16, rest: &[String]) {
    let ids = ids_from(rest, 2);
    let what = if on == 1 { "上力（addr 40 = 1）" } else { "卸力（addr 40 = 0）" };
    println!("{what}，{} 台", ids.len());
    let mut ok = 0;
    let mut before_on = 0;
    for &id in &ids {
        if bus.torque(id).unwrap_or(0) != 0 {
            before_on += 1;
        }
        if bus.write_reg(id, TORQUE_ENABLE, on, 2) == Some(0) {
            ok += 1;
        }
    }
    println!("  写之前：{} 台的力矩是开着的", before_on);
    println!("  写入成功 {ok}/{} 台", ids.len());
    // ⭐ **回读核对** —— 写了不算，读回来才算（这也是"服务 active ≠ 能用"那条）
    let mut now_on = 0;
    for &id in &ids {
        if bus.torque(id).unwrap_or(0) != 0 {
            now_on += 1;
        }
    }
    println!("  回读：现在 {} 台的力矩是开着的", now_on);
    if (on == 0 && now_on == 0) || (on == 1 && now_on == ids.len()) {
        println!("  ✅ 到位了");
    } else {
        println!("  ⚠️ 没到位 —— 这个寄存器可能不是力矩开关（或者写它需要别的前置）");
    }
}

/// `bench-write`：量**写目标**要多久 —— 顺序写 vs 同步写。
///
/// ⚠️⚠️ **它会真的写目标位置**（那是"会真动"的寄存器）——
///    所以这里写的是**每台自己的当前位置**（值 + 0 偏差）：
///    即便力矩开着，它也是"别动"✓；
///    ⚠️ 而且**写之前会把力矩状态打出来**（架构文档 F.7 的规矩）。
fn do_bench_write(bus: &mut Bus, _dev: &str, _baud: u32, rest: &[String]) {
    let n: usize = rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(100);
    let ids = ids_from(rest, 3);

    // ① 先读一遍当前位置 + 力矩状态（**写之前必须知道力矩**）
    let cur = bus.read_joints(&ids);
    let mut targets: Vec<(u8, u16)> = Vec::new();
    let mut on = 0;
    for js in &cur {
        if !js.present {
            continue;
        }
        targets.push((js.id, js.pos));
        if bus.torque(js.id).unwrap_or(0) != 0 {
            on += 1;
        }
    }
    if targets.is_empty() {
        eprintln!("❌ 一台都没读到");
        std::process::exit(1);
    }
    println!("写 {} 台，写的是**各台自己的当前位置**（值 + 0 偏差）", targets.len());
    println!(
        "  ⚠️ 力矩使能 = 1 的有 {} 台{}",
        on,
        if on > 0 { " ← 写下去可能让它动（但写的是它现在的位置，等于叫它别动）" } else { "（全是关着的）" }
    );

    // ② 顺序写
    let mut durs = Vec::new();
    for _ in 0..n {
        let t0 = std::time::Instant::now();
        for (id, pos) in &targets {
            let _ = bus.write_goal(*id, *pos);
        }
        durs.push(t0.elapsed().as_micros());
    }
    report("顺序写（每台一次事务）", &durs);

    // ③ 同步写
    let mut durs = Vec::new();
    let mut got_min = usize::MAX;
    for _ in 0..n {
        let t0 = std::time::Instant::now();
        got_min = got_min.min(bus.write_goals_sync(&targets));
        durs.push(t0.elapsed().as_micros());
    }
    report("同步写（一条请求写全部）", &durs);
    println!("  （同步写最少一次收到 {got_min} 台的应答 / 共 {} 台）", targets.len());

    // ④ ⭐ **证明同步写真的写进去了**：值 + 微小偏差 → **读目标寄存器**认出它 → 恢复。
    //
    //    ⚠️⚠️ **判据读哪个寄存器很要紧**（我第一版读错了）：
    //       · 读 `addr 42`（目标位置）= 我刚才写进去的东西 → **这才是在验"写通路"**
    //       · 读"当前位置" = 它**有没有动** → 那是另一件事（力矩关着就不会动）
    //       我第一版拿"当前位置"当"写进去没有"，于是把"写成功但没动"误判成"没写进去"。
    if let Some((id, pos)) = targets.first().copied() {
        println!();
        println!("  ── 同步写**生效吗**（只动 ID {id} 的目标寄存器，偏差 +20，完了恢复）──");
        let read_goal = |bus: &mut Bus| -> Option<u16> {
            match bus.read_reg(id, GOAL_POSITION, 2, 2) {
                Some((0, d)) if d.len() >= 2 => Some(frame::u16_le(&d)),
                _ => None,
            }
        };
        let g0 = read_goal(bus);
        let want = (pos as i32 + 20).clamp(0, 4095) as u16;
        bus.write_goals_sync(&[(id, want)]);
        let g1 = read_goal(bus);
        let pos_after = bus.read_joint(id, 2);
        println!("     目标寄存器： {:?} → 写 {want} → 回读 {:?}", g0, g1);
        if g1 == Some(want) {
            println!("     ✅ **同步写是通的**：写下去的值原样读回来了");
        } else {
            println!("     ⚠️ 目标寄存器没变成 {want} —— 同步写**没生效**");
        }
        println!(
            "     （实际位置： {} → {}  {}）",
            pos,
            pos_after.pos,
            if pos_after.pos == pos { "✅ 没动" } else { "⚠️ 动了 —— 看力矩" }
        );
        if let Some(g) = g0 {
            bus.write_goals_sync(&[(id, g)]); // 恢复原目标
            println!("     恢复目标回 {:?} → 回读 {:?}", g, read_goal(bus));
        }
    }

    // ⑤ 收尾核对：位置**不该变**（写的是它们自己的位置）
    let after = bus.read_joints(&ids);
    let moved: Vec<i32> = cur
        .iter()
        .zip(after.iter())
        .filter(|(a, b)| a.present && b.present && a.pos != b.pos)
        .map(|(a, b)| b.pos as i32 - a.pos as i32)
        .collect();
    if moved.is_empty() {
        println!("  ✅ 写完回读：位置一台都没变（写的是它们自己的位置，符合预期）");
    } else {
        println!("  ⚠️ 有 {} 台位置变了：{:?} —— 看一眼是不是别的原因", moved.len(), moved);
    }
}

fn report(title: &str, durs: &[u128]) {
    let mut s = durs.to_vec();
    s.sort_unstable();
    let pct = |p: f64| s[((s.len() as f64 - 1.0) * p) as usize];
    println!();
    println!("  ── {title} ──");
    println!("     中位 {:>7} µs · P99 {:>7} µs · 最坏 {:>7} µs", pct(0.50), pct(0.99), s[s.len() - 1]);
}

/// `panel`：把这条总线读一遍，**按契约格式打出一块面板**（给 `busd` 用）。
///
/// ⭐⭐ **契约的格式不在这里维护** —— `to_text()` 在 `robot-core` 里，
///    和解析它的那半边（`parse()`）住在一起。所以不可能出现
///    "产出侧和解析侧悄悄漂开"这种事故（round-trip 测试钉着）。
///    ⚠️ 以前这里是**手写的一串 println!** —— 那就是第二份实现。
fn do_panel(bus: &mut Bus, _dev: &str, _baud: u32, rest: &[String]) {
    let ids = ids_from(rest, 2);
    let states = bus.read_joints(&ids);

    let found = states.iter().filter(|s| s.present).count();
    let volts: Vec<u8> = states.iter().filter(|s| s.present).map(|s| s.volt).collect();
    let max_temp = states.iter().filter(|s| s.present).map(|s| s.temp).max().unwrap_or(0);
    let bad = states.iter().filter(|s| s.present && s.status != 0).count();
    let vmin = volts.iter().min().copied().unwrap_or(0);
    let vmax = volts.iter().max().copied().unwrap_or(0);

    // 判据也来自 device 层（`bus_verdict` 是纯函数，那边有测试）
    let (state, summary) = servo::bus_verdict(ids.len(), found, &volts, max_temp, bad);
    let max_temp_st = if max_temp >= 60 { State::Warning } else { State::Good };

    let mut rows = vec![
        Row::new("在 / 问", format!("{found}/{}", ids.len()))
            .st(if found == ids.len() { State::Good } else { State::Critical }),
        Row::new(
            "电压",
            if volts.is_empty() {
                "—".to_string()
            } else {
                format!("{:.1}–{:.1} V", vmin as f64 / 10.0, vmax as f64 / 10.0)
            },
        ),
        Row::new("最高温度", format!("{max_temp} °C")).st(max_temp_st),
    ];
    for js in &states {
        if !js.present {
            rows.push(Row::new(format!("ID {}", js.id), "没应答").st(State::Critical));
            continue;
        }
        rows.push(
            Row::new(
                format!("ID {}", js.id),
                format!("pos {} · {:.1} V · {} °C", js.pos, js.volt as f64 / 10.0, js.temp),
            )
            .st(if js.status == 0 { State::Good } else { State::Warning }),
        );
    }

    let panel = Panel {
        group: Group::Bus,
        title: "舵机总线".into(),
        bus: "ttyS2".into(),
        state,
        summary,
        rows,
        actions: Vec::new(),
        body: None,
        note: Some("读得到反馈 = 它在（不用先 ping）；和机身 IMU 同一条线".into()),
    };
    print!("{}", robot_core::panel::to_text(&panel));
}

fn do_bench(bus: &mut Bus, _dev: &str, _baud: u32, rest: &[String]) {
    let n: usize = rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(100);
    let ids = ids_from(rest, 3);

    println!("跑 {n} 拍，每拍读 {} 台（各 15 字节反馈）", ids.len());
    println!("  （等待预算 {} µs —— ⚠️ 这个数一变，「最坏那一拍」就跟着变）", bus.deadline_us);
    let mut durs: Vec<u128> = Vec::with_capacity(n);
    let mut missed_total = 0usize;
    for _ in 0..n {
        let t0 = std::time::Instant::now();
        let states = bus.read_joints(&ids);
        let us = t0.elapsed().as_micros();
        durs.push(us);
        missed_total += states.iter().filter(|s| !s.present).count();
    }

    let mut sorted = durs.clone();
    sorted.sort_unstable();
    let pct = |p: f64| sorted[((sorted.len() as f64 - 1.0) * p) as usize];
    let avg: u128 = durs.iter().sum::<u128>() / durs.len() as u128;
    println!();
    println!("  一拍(min)   {:>7} µs", sorted[0]);
    println!("  一拍(中位)  {:>7} µs", pct(0.50));
    println!("  一拍(P99)   {:>7} µs", pct(0.99));
    println!("  一拍(max)   {:>7} µs   ← ⚠️ **最坏那一拍**才是能不能用的判据", sorted[sorted.len() - 1]);
    println!("  平均        {:>7} µs", avg);
    println!("  漏读        {missed_total} 次 / {} 次机会", n * ids.len());
    println!();
    let worst_ms = sorted[sorted.len() - 1] as f64 / 1000.0;
    println!("  → 按**最坏那一拍**算，能稳住 {} Hz（{:0.1} ms）", (1000.0 / worst_ms) as u64, worst_ms);
    if worst_ms < 20.0 {
        println!("  → 50 Hz（20 ms）有 {:.1} ms 余量给计算/抖动/写目标", 20.0 - worst_ms);
    } else {
        println!("  ⚠️ **单是读就超了 20 ms** —— 50 Hz 不成立，得先减读的量（sync read / 降频 / 少读）");
    }
}

/// `poke`：**读 → 写（值 + 偏差）→ 再读 → 写回原值**，用来证明"这条总线能写"。
///
/// ⭐ 为什么是"值 + 微小偏差"：写前写后两次读一对比，就能认出这个偏差；
///    而偏差小则意味着**万一它真的动了，也只动一点点**。
///
/// ⭐⭐ 目标位置（地址 42）是**特意挑的**：参考实现的注释写着
///    「**只写 2 字节目标位置在 HD1910 上不会启动一次运动**」——
///    ⚠️ 但 2026-11-30 实测**这句话在我们这台 ID 10 上不成立**（它动了 18°）。
///    → 所以这个写测试**必须先看力矩**，别当它是安全的。
fn do_poke(bus: &mut Bus, dev: &str, baud: u32, rest: &[String]) {
    let (id, addr, delta) = match (
        rest.get(2).and_then(|s| s.parse::<u8>().ok()),
        rest.get(3).and_then(|s| s.parse::<u8>().ok()),
        rest.get(4).and_then(|s| s.parse::<i32>().ok()),
    ) {
        (Some(a), Some(b), Some(c)) if c.abs() <= 200 => (a, b, c),
        (Some(_), Some(_), Some(c)) => {
            eprintln!("⚠️ 偏差 {c} 太大（上限 ±200 计数）。这是**测试**，不是控制。");
            std::process::exit(2);
        }
        _ => {
            eprintln!("用法：servoprobe poke {dev} {baud} <ID> <地址> <偏差(±200 以内)>");
            std::process::exit(2);
        }
    };

    if let Err(msg) = servo::poke_guard(addr) {
        eprintln!("{msg}");
        std::process::exit(2);
    }

    println!("⚠️ 写测试：ID {id} 地址 {addr}（0x{addr:02X}），偏差 {delta:+} 计数");
    println!("   护栏：只写 RAM 区（≥ {} / 0x{:02X}），偏差上限 ±200", servo::EEPROM_END, servo::EEPROM_END);
    if let Some(t) = bus.torque(id) {
        println!("   ⚠️ 力矩使能（addr 40）= {t} {}", if t != 0 { "← **开着**，写下去它可能会动！" } else { "（关着）" });
    }

    let before = match bus.read_reg(id, addr, 2, 3) {
        Some((0, d)) if d.len() >= 2 => frame::u16_le(&d),
        Some((e, _)) => {
            eprintln!("  读失败：错误码 {e}");
            std::process::exit(1);
        }
        None => {
            eprintln!("  读失败：没有应答");
            std::process::exit(1);
        }
    };
    println!("  ① 写前： {before}（0x{before:04X}）");

    let want = (before as i32 + delta).clamp(0, 65535) as u16;
    let wpkt = frame::write_packet(id, addr, want);
    println!("  ② 发：   {}", hex(&wpkt));
    match bus.write_reg(id, addr, want, 3) {
        Some(0) => println!("     写应答：错误码 0（它收下了）"),
        Some(e) => {
            eprintln!("     ⚠️ 写被拒：错误码 {e} —— **没写进去**，别往下看");
            std::process::exit(1);
        }
        None => {
            eprintln!("     ⚠️ 写没有应答 —— **不确定写没写进去**");
            std::process::exit(1);
        }
    }

    let after = match bus.read_reg(id, addr, 2, 3) {
        Some((0, d)) if d.len() >= 2 => frame::u16_le(&d),
        _ => {
            eprintln!("  ③ 回读失败 —— 无法确认，别当成功");
            std::process::exit(1);
        }
    };
    let got_delta = after as i32 - before as i32;
    println!("  ③ 写后： {after}（0x{after:04X}）  → 实际偏差 {got_delta:+}");

    if got_delta == delta {
        println!("\n  ✅ **写通路是通的**：写下去的偏差原样读回来了。");
    } else if got_delta != 0 {
        println!("\n  ⚠️ 值**变了但不是我们要的偏差**（要 {delta:+}，实得 {got_delta:+}）—— 别当成功。");
    } else {
        println!("\n  ❌ 值**没变** —— 写没生效（设备收了但没写进去？地址不对？）");
    }

    // ④ 把原值写回去 —— 测试不该留下痕迹（留一个被改过的目标位置 = 给下一次控制埋跳变）
    println!("\n  ④ 恢复：写回原值 {before}（0x{before:04X}）");
    let _ = bus.write_reg(id, addr, before, 3);
    match bus.read_reg(id, addr, 2, 3) {
        Some((0, d)) if d.len() >= 2 => {
            let now = frame::u16_le(&d);
            if now == before {
                println!("     回读 {now} —— ✅ 和原值一致，**没留下痕迹**");
            } else {
                println!("     ⚠️ 回读 {now} ≠ 原值 {before} —— **寄存器没恢复**");
            }
        }
        _ => println!("     ⚠️ 回读失败 —— 无法确认恢复到没有"),
    }
}

/// `nudge`：**最小的"让它动一下"测试** —— 相对【当前位置】挪一点点，然后**自动关力矩**。
///
/// ⚠️⚠️ **为什么必须是"相对当前位置"**（被一次事故逼出来的）：
///   目标位置寄存器可能是**陈旧的 0**。写绝对值（比如"目标 = 30"）
///   等于命令它跨越大半个行程狂奔 —— 2026-11-30 就是这样把 ID 10 憋坏的。
///   → 只允许写 `当前位置 + 偏移`，偏移封顶 ±200 计数（≈17.6°）。
///
/// ⚠️ 力矩**开完必关**：留着力矩开着 = 它一直使劲顶在那儿 = 那次发热的原因。
fn do_nudge(bus: &mut Bus, dev: &str, baud: u32, rest: &[String]) {
    let (id, delta) = match (
        rest.get(2).and_then(|s| s.parse::<u8>().ok()),
        rest.get(3).and_then(|s| s.parse::<i32>().ok()),
    ) {
        (Some(a), Some(b)) if b.abs() <= 200 && b != 0 => (a, b),
        (Some(_), Some(0)) => {
            eprintln!("偏移不能是 0 —— 那是「什么都不做」");
            std::process::exit(2);
        }
        (Some(_), Some(b)) => {
            eprintln!("⚠️ 偏移 {b} 太大（上限 ±200 计数 ≈ 17.6°）—— 这是**测试**，不是控制。");
            std::process::exit(2);
        }
        _ => {
            eprintln!("用法：servoprobe nudge {dev} {baud} <ID> <偏移(±200 以内)>");
            std::process::exit(2);
        }
    };

    let before = bus.read_joint(id, 2);
    if !before.present {
        eprintln!("❌ 读不到 ID {id} 的位置 —— 先确认它在（servoprobe ping）");
        std::process::exit(1);
    }
    let tq0 = bus.torque(id).unwrap_or(255);
    println!(
        "① 现状： pos={} · {} °C · {:.1} V · 力矩={}",
        before.pos, before.temp, before.volt as f64 / 10.0, tq0
    );

    let target = (before.pos as i32 + delta).clamp(0, 4095) as u16;
    println!("② 开力矩（addr {TORQUE_ENABLE} = 1）");
    let _ = bus.write_reg(id, TORQUE_ENABLE, 1, 2);
    println!("③ 目标 = 当前位置 {delta:+} = {target}（写 addr {GOAL_POSITION}）");
    if bus.write_reg(id, GOAL_POSITION, target, 2).map(|e| e != 0).unwrap_or(true) {
        eprintln!("❌ 写目标失败 —— 保险起见把力矩关回去");
        let _ = bus.write_reg(id, TORQUE_ENABLE, tq0 as u16, 2);
        std::process::exit(1);
    }

    // ④ 采样 ~1.2 秒（**不长时间堵转**：这是那次发热的教训）
    let mut last = before;
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let s = bus.read_joint(id, 2);
        if s.present {
            last = s;
        }
    }

    // ⑤ 力矩关回去（**恢复成进来时的状态**）—— 不让它一直顶在那儿
    println!("④ 关力矩（写回 addr {TORQUE_ENABLE} = {tq0}）");
    let _ = bus.write_reg(id, TORQUE_ENABLE, tq0 as u16, 2);
    let after = {
        let s = bus.read_joint(id, 2);
        if s.present {
            s
        } else {
            last
        }
    };

    let moved = after.pos as i32 - before.pos as i32;
    println!(
        "⑤ 结果： pos {} → {}  （实际动了 {moved:+}，目标是 {delta:+}）· 温度 {} → {} °C · 状态位 0x{:02X}",
        before.pos, after.pos, before.temp, after.temp, after.status
    );
    println!();
    if (moved - delta).abs() <= 2 {
        println!("  ✅ **电机和齿轮是好的** —— 它照指令走完了。");
        println!("     → 那之前「转不动」就是【外面】的东西卡着（连杆/关节），不是舵机本身。");
    } else if moved != 0 {
        println!("  ⚠️ **动了一部分**（{moved:+} / {delta:+}）—— 中途被什么东西挡住了。");
    } else {
        println!("  ❌ **一点没动** —— 要么堵死，要么根本没在驱动。");
        println!("     ⚠️ 注意：位置模式下「力∝误差」，偏移给小了它本来就不使劲（30 计数 ≈ 24%）。");
    }
}

/// 顺手认一下这个字节块像什么。
///
/// ⚠️ **这是"猜"不是"认"** —— 布局来自参考实现那句「反馈区 0x38（15 字节）：
///    位置/速度/负载/电压/温度/状态/moving/目标/电流」，**我们只核实了位置和电压温度**。
///    所以这里只把**有独立旁证**的项标出来（电压有电池窗口、温度有合理区间）。
fn decode_hint(addr: u8, data: &[u8]) -> Option<String> {
    if addr != 0x38 || data.len() < 15 {
        return None;
    }
    let pos = frame::u16_le(&data[0..2]);
    let speed = frame::u16_le(&data[2..4]);
    let load = frame::u16_le(&data[4..6]);
    let volt = data[6];
    let temp = data[7];
    let mut s = String::new();
    s.push_str("  ── 猜的布局（⚠️ 未核实，仅作参考）──\n");
    s.push_str(&format!("     位置 {pos}（0x{pos:04X}） 速度 {speed} 负载 {load}\n"));
    let v_ok = (40..=84).contains(&(volt as u16));
    s.push_str(&format!(
        "     电压 {volt} → 若单位 0.1 V 则是 {:.1} V {}\n",
        volt as f64 / 10.0,
        if v_ok { "⭐ 落在 4.0–8.4 V 窗口里，对得上 2S 电池" } else { "⚠️ 不在 2S 窗口里 —— 单位可能不是 0.1 V" }
    ));
    let t_ok = (10..=70).contains(&temp);
    s.push_str(&format!(
        "     温度 {temp} °C {}\n",
        if t_ok { "⭐ 是室温量级，合理" } else { "⚠️ 不像室温" }
    ));
    Some(s)
}

// ── 测试 ────────────────────────────────────────────────────────
// ⭐ 协议、寄存器、判据的测试**搬到 `robot-device`** 去了（那层才有那些代码）。
//    这里只剩"打印给人看"的那点东西 —— 所以测试也只有它。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 电压提示对得上两节电池窗口() {
        // 位置 0x0800 · 速度 0 · 负载 0 · 电压 74(7.4 V) · 温度 30
        let mut d = vec![0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 74, 30];
        d.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0]);
        let s = decode_hint(0x38, &d).expect("应该给提示");
        assert!(s.contains("7.4 V"), "要把 74 认成 7.4 V：{s}");
        assert!(s.contains("2S"), "电压落在窗口里时说得出理由：{s}");
        // ⚠️ 地址不对 / 长度不够就【不要瞎猜】
        assert!(decode_hint(0x2A, &d).is_none());
        assert!(decode_hint(0x38, &d[..8]).is_none());
    }

    #[test]
    fn 默认舵机表就是这块_hat_的十五个() {
        let ids = default_ids();
        assert_eq!(ids.len(), 15);
        assert!(ids.contains(&10) && ids.contains(&34) && ids.contains(&24));
    }
}
