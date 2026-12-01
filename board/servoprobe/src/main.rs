// servoprobe —— 飞特（Feetech）总线工具：探活 + 读寄存器 + 小偏差写测试
//
// 用法：
//     servoprobe <设备> [波特率] [ID...]                    # 探活（PING）
//     servoprobe /dev/ttyS2 1000000 200                     # 只问 200 号在不在
//
//     servoprobe read  <设备> <波特率> <ID> <地址> <字节数>
//     servoprobe poke  <设备> <波特率> <ID> <地址> <偏差>    # ⚠️ 写测试，见下
//
// ── 飞特协议长什么样 ────────────────────────────────────────────
//     主机发：  FF FF <ID> <LEN> <INSTR> <参数…> <校验>
//     设备回：  FF FF <ID> <LEN> <错误码> <参数…> <校验>
//     校验 = ~(ID + LEN + INSTR + 参数…) & 0xFF
//     ⚠️ **LEN 数的是"LEN 之后的字节数"** = 指令(1) + 参数(n) + 校验(1)。
//        所以 PING 的 LEN 是 2，READ 两个参数的 LEN 是 4。
//
//     PING （0x01）探活     ：发 `FF FF ID 02 01 <校验>`
//     READ （0x02）读寄存器 ：发 `FF FF ID 04 02 <地址> <字节数> <校验>`
//                           回 `FF FF ID <n+2> <错误码> <数据…> <校验>`
//     WRITE（0x03）写寄存器 ：发 `FF FF ID <n+2> 03 <地址> <数据…> <校验>`
//
// ── 半双工的一个坑 ──────────────────────────────────────────────
//     这条线是【一根线双向】的，所以我们发出去的东西【自己也会听到】。
//     于是收到的字节流是：  [自己发的回声] + [设备回的应答]
//     所以不能"读第一个包就当应答" —— 要在字节流里【搜】目标模式。
//
// ── 波特率 ──────────────────────────────────────────────────────
//     飞特 STS/SCS 系列常见是 **1000000**（1 Mbps），默认按这个来。

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::process::Command;

const PING: u8 = 0x01;
const READ: u8 = 0x02;
const WRITE: u8 = 0x03;

/// ⚠️⚠️ **写操作的护栏：0x28（40）以下不是普通寄存器，是 EEPROM。**
/// 舵机的 **ID（地址 5）和波特率（地址 6）** 就在那里面 ——
/// 写坏了的后果不是"动一下"，是**这台舵机从总线上消失**（ID 变了 / 速率对不上），
/// 而机器现在**不在你身边**，拆下来重配的成本极高。
/// 所以 `poke` **拒绝**这个区间，只允许在 RAM 区（≥ 0x28）里写。
const EEPROM_END: u8 = 40;

/// 校验和：一补数 —— `~(ID + LEN + INSTR + 参数…) & 0xFF`。
/// ⚠️ 飞特 **HD1910（FT-HLS）是这一种**，不是 Dynamixel 那种 16 位 CRC。
///    （参考实现里日志的 "CRC error" 是 rustypot 对校验和失败的叫法 —— 别去查多项式。）
fn checksum(body: &[u8]) -> u8 {
    // body = ID, LEN, INSTR, 参数…
    !body.iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

/// 拼一个包。`params` 是指令后面的参数（READ 是 地址+字节数，WRITE 是 地址+数据）。
fn packet(id: u8, instr: u8, params: &[u8]) -> Vec<u8> {
    let mut body = vec![id, (params.len() + 2) as u8, instr];
    body.extend_from_slice(params);
    let chk = checksum(&body);
    let mut p = vec![0xFF, 0xFF];
    p.extend_from_slice(&body);
    p.push(chk);
    p
}

fn ping_packet(id: u8) -> Vec<u8> {
    packet(id, PING, &[])
}

fn read_packet(id: u8, addr: u8, len: u8) -> Vec<u8> {
    packet(id, READ, &[addr, len])
}

/// 写 2 字节（`poke` 用；舵机的目标位置之类都是 16 位，低字节在前）。
fn write_packet(id: u8, addr: u8, val: u16) -> Vec<u8> {
    packet(id, WRITE, &[addr, (val & 0xFF) as u8, (val >> 8) as u8])
}

/// 在收到的字节流里找设备的应答 `FF FF <id> <len> <err> <数据…> <chk>`，
/// 返回 `(错误码, 数据)`。
///
/// ⚠️ **两个坑叠在一起**：
///   1. 半双工 → 前面可能有【自己发出去的回声】，所以是"搜"不是"读第一个包"。
///   2. ⭐ 更要命：**PING 的回声本身就是个合法帧** ——
///      `FF FF C8 02 01 34` 和应答 `FF FF C8 02 00 35` 结构完全一样，
///      校验和也都算得过。所以光"找到一个合法帧"会把**自己的回声**当成应答
///      （错误码会读成 0x01 —— 那是 PING 的指令码！）。
///      → 所以要把【原样等于我们发出去的包】的那一段跳过去。
///
/// `sent` 就是我们刚写出去的那个包，用来识别回声。
fn find_frame(buf: &[u8], id: u8, sent: &[u8]) -> Option<(u8, Vec<u8>)> {
    let mut i = 0;
    while i + 4 < buf.len() {
        if buf[i] == 0xFF && buf[i + 1] == 0xFF && buf[i + 2] == id {
            let len = buf[i + 3] as usize;
            // len 含 错误码 + 校验，最小 2
            if len >= 2 {
                let end = i + 4 + len; // 帧尾（不含）
                if end <= buf.len() {
                    let body = &buf[i + 2..end - 1]; // ID, LEN, 错误码, 数据…
                    let chk = buf[end - 1];
                    if checksum(body) == chk {
                        if &buf[i..end] == sent {
                            // 是我们自己的回声，继续往后找
                            i += 1;
                            continue;
                        }
                        // 数据 = 错误码之后、校验之前的那一段
                        return Some((buf[i + 4], buf[i + 5..end - 1].to_vec()));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// 发一个包，把**收到的全部字节**原样返回（不解析）。
///
/// ⭐ 存在的理由：解析器只会告诉我们"它认出来的那一帧"。
///    当结果**反常**时（比如某台舵机突然一直回错误码），
///    需要看到**线上到底有什么** —— 是设备的真实应答，还是我们自己回声的残渣、
///    或是别的东西在说话。**"看不懂结果"的时候，退回到原始字节。**
fn raw_exchange(f: &mut std::fs::File, pkt: &[u8]) -> Vec<u8> {
    if f.write_all(pkt).is_err() || f.flush().is_err() {
        return Vec::new();
    }
    let mut buf = [0u8; 256];
    let n = f.read(&mut buf).unwrap_or(0);
    buf[..n].to_vec()
}

/// 舵机反馈区（`addr 0x38` 起）里**已经核实过**的那几个字段。
///
/// ⚠️ 只放核实过的：位置、电压、温度 ——
///    位置对得上（写测试那次它跟着变）、电压落在 2S 窗口里、温度是室温量级，
///    而且参考实现也写「电压 @62、温度 @63」（= 这里的偏移 6 / 7）。
///    **其余字节还没核实，就不往里塞** —— 宁可少给，不要编。
struct ServoFeedback {
    pos: u16,
    /// 单位 0.1 V
    volt: u8,
    /// °C
    temp: u8,
}

fn servo_feedback(data: &[u8]) -> Option<ServoFeedback> {
    if data.len() < 8 {
        return None;
    }
    Some(ServoFeedback {
        pos: u16_le(&data[0..2]),
        volt: data[6],
        temp: data[7],
    })
}

/// 发一个包、收一次应答。返回 `(错误码, 数据)`。
///
/// ⚠️ **重试是必要的**：这条总线上还挂着 15 个舵机，
///    而且参考实现记过一次「R33 / imu_to_servo 共读的校验和问题调查」——
///    总线上别的东西说话时，我们可能收到半截帧。**一次读不到不代表设备不在。**
/// （⭐ 这正对应 F.7 的第 2 条教训：**"没扫到"和"不存在"是两件事**。）
fn transact(f: &mut std::fs::File, pkt: &[u8], id: u8, tries: usize) -> Option<(u8, Vec<u8>)> {
    for _ in 0..tries {
        if f.write_all(pkt).is_err() || f.flush().is_err() {
            return None;
        }
        let mut buf = [0u8; 256];
        let n = f.read(&mut buf).unwrap_or(0);
        if let Some(got) = find_frame(&buf[..n], id, pkt) {
            return Some(got);
        }
    }
    None
}

/// 重试若干次，返回 `(解析结果, 最后一次的原始字节)`。
/// ⭐ 把"原始字节"一起带出来，是为了**反常时看得见现场** —— 见 `raw_exchange`。
fn exchange_parsed(
    f: &mut std::fs::File,
    pkt: &[u8],
    id: u8,
    tries: usize,
) -> (Option<(u8, Vec<u8>)>, Vec<u8>) {
    let mut last = Vec::new();
    for _ in 0..tries {
        last = raw_exchange(f, pkt);
        if let Some(frame) = find_frame(&last, id, pkt) {
            return (Some(frame), last);
        }
    }
    (None, last)
}

/// ⚠️ **写操作的护栏**放在这里，单独一个函数好测：
/// 只允许写 RAM 区（≥ `EEPROM_END`）。
fn poke_guard(addr: u8) -> Result<(), String> {
    if addr < EEPROM_END {
        return Err(format!(
            "拒绝：地址 {addr}（0x{addr:02X}）在 EEPROM 区（< {EEPROM_END} / 0x{EEPROM_END:02X}）。\n\
             ⚠️ 舵机的 **ID（地址 5）和波特率（地址 6）** 就在 EEPROM 里 ——\n\
             写错不会「动一下」，而是让这台舵机**从总线上消失**。\n\
             poke 只在 RAM 区（≥ {EEPROM_END}）里做写测试。"
        ));
    }
    Ok(())
}

/// 读 2 字节小端。
fn u16_le(b: &[u8]) -> u16 {
    (b[0] as u16) | ((b[1] as u16) << 8)
}

/// 有符号 16 位（小端）。陀螺仪是 i16 —— ⚠️ **忘了符号位，静止时的 -28 会变成 65508**。
fn i16_le(b: &[u8]) -> i16 {
    u16_le(b) as i16
}

// ── 机身 IMU（ID 200）：12 字节 = 3 × 陀螺仪 + 3 × 半个四元数 ────────
/// 陀螺仪一个 LSB 是多少 rad/s。
///
/// 参考实现写的是 **17.5 mdps/LSB**（LSM6DSV16X 在 **±500 dps** 量程下的灵敏度）：
/// `0.0175 × π/180`。⚠️ 这是**抄来的常数**，我们还没有独立验证过它 ——
/// 要验证得有"已知角速度"（转台 / 匀速转一圈），现在没有。
const GYRO_RAD_PER_LSB: f64 = 0.0175 * std::f64::consts::PI / 180.0;

/// ⭐ **半精度浮点（binary16）→ f32**。
/// 四元数的 x/y/z 三个分量是 **half**（各 2 字节），不是 i16 ——
/// 位布局：符号 1 位 · 阶码 5 位（偏移 15）· 尾数 10 位。
///
/// ⚠️ 别和定点 Q 格式搞混：这里 `0x360F` = **0.3787**（浮点），
///    要是当成 i16 就是 13839 —— 差 3 万倍，而且**看着仍然"有数"**。
fn half_to_f32(h: u16) -> f32 {
    let sign = (h >> 15) & 1;
    let exp = ((h >> 10) & 0x1F) as i32;
    let mant = (h & 0x3FF) as f32;
    let val = match exp {
        0 => mant * 2f32.powi(-24),                      // 次正规数
        31 => {
            if mant == 0.0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => (1.0 + mant / 1024.0) * 2f32.powi(exp - 15), // 正规数
    };
    if sign == 1 {
        -val
    } else {
        val
    }
}

/// 机身 IMU 的一次读数。
struct BodyImu {
    /// 传感器系角速度（rad/s）
    gyro: [f64; 3],
    /// 四元数 (x, y, z) —— 三个 half。`w` 不在这 12 字节里。
    quat_xyz: [f32; 3],
}

impl BodyImu {
    /// ⭐ **三个 half 全 0 = SFLP 还没写表** —— 这不是"姿态是原点"。
    ///    参考实现的注释说得很硬：这时候回落 identity，会让下游收到
    ///    「**明明姿势未知却报直立**」这种最坏的谎。所以这里**如实报"没有"**。
    fn quat_missing(&self) -> bool {
        self.quat_xyz.iter().all(|v| *v == 0.0)
    }
    /// 把 (x,y,z) 补成单位四元数。⚠️ w **只能反解**（`sqrt(1-x²-y²-z²)`，取正），
    ///    因为转子只写了三个 half。所以**姿态的符号（上半球/下半球）是猜的** ——
    ///    对我们"看它转没转"够用，做控制不够用。
    fn quat_w(&self) -> f64 {
        let s: f32 = self.quat_xyz.iter().map(|v| v * v).sum();
        ((1.0 - s as f64).max(0.0)).sqrt()
    }
    /// 把「世界系竖直向下」反旋回**传感器系** → 得到重力方向。
    /// ⭐ 这样机身和头部就能用**同一个判据**比：静止时模长必须是 1。
    fn gravity_in_body(&self) -> [f64; 3] {
        // 用四元数转一个向量：v' = q v q*（这里 q 是从传感器系到世界系的旋转，取逆）
        let (w, x, y, z) = (self.quat_w(), self.quat_xyz[0] as f64, self.quat_xyz[1] as f64, self.quat_xyz[2] as f64);
        // 旋转四元数的逆（单位四元数 = 共轭）
        let (w, x, y, z) = (w, -x, -y, -z);
        let v = [0.0, 0.0, -1.0]; // 世界系"竖直向下"
        // q * v * q^-1 的展开（v 的 w 分量为 0）
        let t = [
            2.0 * (y * v[2] - z * v[1]),
            2.0 * (z * v[0] - x * v[2]),
            2.0 * (x * v[1] - y * v[0]),
        ];
        [
            v[0] + w * t[0] + (y * t[2] - z * t[1]),
            v[1] + w * t[1] + (z * t[0] - x * t[2]),
            v[2] + w * t[2] + (x * t[1] - y * t[0]),
        ]
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// `nudge`：**最小的"让它动一下"测试** —— 相对【当前位置】挪一点点，然后**自动关力矩**。
///
/// `servoprobe nudge <设备> <波特率> <ID> <偏移>`
///
/// ⚠️⚠️ **为什么必须是"相对当前位置"**（这是被一次事故逼出来的）：
///   这台舵机的**目标位置寄存器现在是 0**（陈旧的）。如果我直接写一个绝对值，
///   比如"目标 = 30"，它会以为要走到 30 —— 那是一次**跨越大半个行程**的狂奔，
///   正好撞进上次把它憋住的那个方向。
///   → 所以只允许写 **`当前位置 + 偏移`**，而且偏移封顶 ±200 计数（≈17.6°）。
///
/// ⚠️ 力矩**开完必关**（恢复成进来时的状态）：
///   留着力矩开着 = 它一直使劲顶在那儿 = 就是上次发热的原因。
///
/// 它回答的问题：**电机和齿轮还活着吗？**
///   · 位置跟着动了       → 电机/齿轮是好的（那卡住的就是外面的东西）
///   · 一点没动 + 有负载  → 内部憋住了（或顶死了）
fn do_nudge(f: &mut std::fs::File, _dev: &str, _baud: &str, rest: &[String]) {
    let (id, delta) = match (
        rest.get(2).and_then(|s| s.parse::<u8>().ok()),
        rest.get(3).and_then(|s| s.parse::<i32>().ok()),
    ) {
        (Some(a), Some(b)) if b.abs() <= 200 && b != 0 => (a, b),
        (Some(_), Some(b)) if b == 0 => {
            eprintln!("偏移不能是 0 —— 那是「什么都不做」");
            std::process::exit(2);
        }
        (Some(_), Some(b)) => {
            eprintln!("⚠️ 偏移 {b} 太大（上限 ±200 计数 ≈ 17.6°）—— 这是**测试**，不是控制。");
            std::process::exit(2);
        }
        _ => {
            eprintln!("用法：servoprobe nudge <设备> <波特率> <ID> <偏移(±200 以内)>");
            std::process::exit(2);
        }
    };

    let read_pos = |f: &mut std::fs::File| -> Option<(u16, u8, u8, u16)> {
        let (err, d) = transact(f, &read_packet(id, 0x38, 15), id, 2)?;
        if err != 0 {
            return None;
        }
        let fb = servo_feedback(&d)?;
        Some((fb.pos, fb.volt, fb.temp, u16_le(&d[4..6]))) // 最后那个是"负载"（⚠️ 未核实）
    };
    // 力矩：addr 40，1 字节
    let read_torque = |f: &mut std::fs::File| -> Option<u8> {
        let (err, d) = transact(f, &read_packet(id, 40, 1), id, 2)?;
        if err != 0 || d.is_empty() {
            return None;
        }
        Some(d[0])
    };

    let before = match read_pos(f) {
        Some(v) => v,
        None => {
            eprintln!("❌ 读不到 ID {id} 的位置 —— 先确认它在（servoprobe ping）");
            std::process::exit(1);
        }
    };
    let tq0 = read_torque(f).unwrap_or(255);
    println!("① 现状： pos={} · {} °C · {:.1} V · 力矩={}", before.0, before.2, before.1 as f64 / 10.0, tq0);

    let target = (before.0 as i32 + delta).clamp(0, 4095) as u16;
    println!("② 开力矩（addr 40 = 1）");
    let _ = transact(f, &write_packet(id, 40, 1), id, 2);
    println!("③ 目标 = 当前位置 {delta:+} = {target}（写 addr 42）");
    if transact(f, &write_packet(id, 42, target), id, 2).is_none() {
        eprintln!("❌ 写目标失败 —— 保险起见把力矩关回去");
        let _ = transact(f, &write_packet(id, 40, tq0 as u16), id, 2);
        std::process::exit(1);
    }

    // ④ 采样 ~1.2 秒（**不长时间堵转**：这是上次发热的教训）
    let mut peak_load = 0u16;
    let mut last = before;
    for _ in 0..4 {
        std::thread::sleep(std::time::Duration::from_millis(300));
        if let Some(v) = read_pos(f) {
            peak_load = peak_load.max(v.3);
            last = v;
        }
    }

    // ⑤ 力矩关回去（**恢复成进来时的状态**）—— 不让它一直顶在那儿
    println!("④ 关力矩（写回 addr 40 = {tq0}）");
    let _ = transact(f, &write_packet(id, 40, tq0 as u16), id, 2);
    let after = read_pos(f).unwrap_or(last);

    let moved = after.0 as i32 - before.0 as i32;
    println!(
        "⑤ 结果： pos {} → {}  （实际动了 {moved:+}，目标是 {delta:+}）· 峰值负载 {peak_load} · 温度 {} → {} °C",
        before.0, after.0, before.2, after.2
    );
    println!();
    if (moved as i32 - delta).abs() <= 2 {
        println!("  ✅ **电机和齿轮是好的** —— 它照指令走完了。");
        println!("     → 那之前「转不动」就是【外面】的东西卡着（连杆/关节），不是舵机本身。");
    } else if moved != 0 {
        println!("  ⚠️ **动了一部分**（{moved:+} / {delta:+}）—— 中途被什么东西挡住了。");
        println!("     → 大概率是【外部】的机械限位，但也可能是齿轮在打滑。");
    } else if peak_load > 0 {
        println!("  ❌ **一点没动，而且有负载** —— 它在使劲但顶住了。");
        println!("     → 内憋住（齿轮/轴承）或者外面顶死，两者都可能。用手拆开连杆再单独试。");
    } else {
        println!("  ❌ **一点没动，负载也是 0** —— 更像是【没在驱动】。");
        println!("     → 要么 addr 40 不是力矩开关（我们那张表错了），要么电机没通上电。");
    }
}

/// 面板状态 —— 契约里的取值（**和 webd 那边同名同义**：
/// 这边按枚举产出，那边按字符串解析；两边共用的就这几个词）。
#[derive(Clone, Copy, PartialEq, Debug)]
#[allow(dead_code)] // ⚠️ 这是"两边共用的词汇表"：`Serious` 现在没人用，但**要留着** ——
                    //    缺一个词，以后想用它的人就会自己造一个近义词，词汇就散了。
enum State {
    Good,
    Warning,
    Serious,
    Critical,
    Muted,
}

impl State {
    fn cls(self) -> &'static str {
        match self {
            State::Good => "good",
            State::Warning => "warning",
            State::Serious => "serious",
            State::Critical => "critical",
            State::Muted => "muted",
        }
    }
}

/// 舵机总线这块面板的**判据**：汇总 → (状态, 一句话)。
///
/// ⭐⭐ 抽成纯函数是为了**能在宿主机上测**（`cargo test`，不上板）。
///    这也是"契约"那套设计的关键一条：**契约只解决"怎么描述"，
///    "怎么判"必须留在懂它、而且能单测的地方** —— 不搬进配置文件。
fn servo_panel_verdict(asked: usize, found: usize, volts: &[u8], max_temp: u8, bad: usize) -> (State, String) {
    if asked == 0 {
        return (State::Muted, "没问任何设备".into());
    }
    let vmin = volts.iter().min().copied().unwrap_or(0);
    let vmax = volts.iter().max().copied().unwrap_or(0);
    let missing = asked - found;
    if missing > 0 {
        (State::Critical, format!("{found}/{asked} 在 —— 缺 {missing} 台"))
    } else if bad > 0 {
        (State::Warning, format!("{found}/{asked} 在 · {bad} 台报状态位"))
    } else if vmin > 0 && vmin < 60 {
        // ⚠️ 4.0–8.4 V 是这颗 HD1910 的固件窗口（EEPROM 里读出来的）；低于 6.0 V 该警觉
        (State::Warning, format!("{found}/{asked} 在 · 电压偏低 {:.1} V", vmin as f64 / 10.0))
    } else {
        (
            State::Good,
            format!(
                "{found}/{asked} 在 · {:.1}–{:.1} V · 最高 {max_temp} °C",
                vmin as f64 / 10.0,
                vmax as f64 / 10.0
            ),
        )
    }
}

/// `bench`：量**一拍要多久** —— 控制循环的预算就是从这儿来的。
///
/// `servoprobe bench <设备> <波特率> <跑几拍> [ID…]`
///
/// ⭐⭐ 为什么要在**进程内**量：控制循环是**常驻**的，
///    而"每次起一个 `servoprobe`"要 65–100 ms（进程启动 + `stty` + 开串口）——
///    **那个数跟总线无关**，拿它设计循环会得出完全错的结论。
///    🧪 2026-12-01 第一次就是这么量的，差点把结论带偏。
///
/// 输出的三个数对应架构文档附录 C 说的"上真机要量三个数"：
/// **周期分布（不只平均值）· 最坏那一拍 · 有没有漏拍**。
fn do_bench(f: &mut std::fs::File, _dev: &str, _baud: &str, rest: &[String]) {
    let n: usize = rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(100);
    let ids: Vec<u8> = if rest.len() > 3 {
        rest[3..].iter().filter_map(|s| s.parse().ok()).collect()
    } else {
        let mut v: Vec<u8> = (10..=14).collect();
        v.extend(20..=24);
        v.extend(30..=34);
        v
    };

    println!("跑 {n} 拍，每拍读 {} 台（各 15 字节反馈）", ids.len());
    let mut durs: Vec<u128> = Vec::with_capacity(n);
    let mut missed_total = 0usize;
    for _ in 0..n {
        let t0 = std::time::Instant::now();
        let mut got = 0;
        for &id in &ids {
            if let Some((_, d)) = transact(f, &read_packet(id, 0x38, 15), id, 1) {
                if d.len() >= 15 {
                    got += 1;
                }
            }
        }
        let us = t0.elapsed().as_micros();
        durs.push(us);
        missed_total += ids.len() - got;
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

/// `panel`：把这条总线读一遍，**按契约格式打出一块面板**（给 `busd` 用）。
///
/// ⭐⭐ 这是"模块自描述"那一侧的样板：
///   判据在**这里**（Rust，有测试），webd 那边**一行硬件知识都没有** ——
///   它只会把 `group/title/state/summary/row/note` 渲染出来。
///   于是"加一个模块"在 webd 那儿只需要**加一行注册**。
fn do_panel(f: &mut std::fs::File, _dev: &str, _baud: &str, rest: &[String]) {
    let ids: Vec<u8> = if rest.len() > 2 {
        rest[2..].iter().filter_map(|s| s.parse().ok()).collect()
    } else {
        let mut v: Vec<u8> = (10..=14).collect();
        v.extend(20..=24);
        v.extend(30..=34);
        v
    };

    let mut found = 0usize;
    let mut volts: Vec<u8> = Vec::new();
    let mut max_temp = 0u8;
    let mut bad = 0usize;
    let mut rows: Vec<String> = Vec::new();

    for &id in &ids {
        let pkt = read_packet(id, 0x38, 15);
        match transact(f, &pkt, id, 2) {
            Some((err, data)) => match servo_feedback(&data) {
                Some(fb) => {
                    found += 1;
                    volts.push(fb.volt);
                    max_temp = max_temp.max(fb.temp);
                    if err != 0 {
                        bad += 1;
                    }
                    let st = if err == 0 { "good" } else { "warning" };
                    rows.push(format!(
                        "row=ID {id}|pos {} · {:.1} V · {} °C|{st}",
                        fb.pos,
                        fb.volt as f64 / 10.0,
                        fb.temp
                    ));
                }
                None => {
                    bad += 1;
                    rows.push(format!("row=ID {id}|应答太短|warning"));
                }
            },
            None => rows.push(format!("row=ID {id}|没应答|critical")),
        }
    }

    let (state, summary) = servo_panel_verdict(ids.len(), found, &volts, max_temp, bad);
    let max_temp_st = if max_temp >= 60 { "warning" } else { "good" };
    let vmin = volts.iter().min().copied().unwrap_or(0);
    let vmax = volts.iter().max().copied().unwrap_or(0);

    println!("group=bus");
    println!("title=舵机总线");
    println!("bus=ttyS2");
    println!("state={}", state.cls());
    println!("summary={summary}");
    println!(
        "row=在 / 问|{}/{}|{}",
        found,
        ids.len(),
        if found == ids.len() { "good" } else { "critical" }
    );
    println!(
        "row=电压|{}",
        if volts.is_empty() {
            "—".to_string()
        } else {
            format!("{:.1}–{:.1} V", vmin as f64 / 10.0, vmax as f64 / 10.0)
        }
    );
    println!("row=最高温度|{max_temp} °C|{max_temp_st}");
    for r in rows {
        println!("{r}");
    }
    println!("note=读得到反馈 = 它在（不用先 ping）；和机身 IMU 同一条线");
}

/// `scan`：把总线上的设备**逐个读一遍**，一台一行（给 `busd` 用）。
///
/// ⭐⭐ **不用先 PING** —— **能读出反馈本身就是"它在"的证明**。
///    这样一趟省掉一半事务（15 台就是 15 次读，不是 15 ping + 15 读）。
///    ⭐ 「读得到」比「ping 得到」还强：ping 只说"有个东西在那儿"，
///      读出来的位置/电压/温度才说明**它是活的舵机**。
///
/// 输出（第一行是汇总，后面每台一行）：
///   ts=<毫秒> asked=<问了几台> found=<应答几台>
///   d=<ID> pos=<计数> volt=<0.1V> temp=<°C> status=<0x..>
/// ⚠️ `status` 是**状态位图**（0 = 正常），不是错误编号 —— 见 `err_meaning`。
fn do_scan(f: &mut std::fs::File, _dev: &str, _baud: &str, rest: &[String]) {
    let ids: Vec<u8> = if rest.len() > 2 {
        rest[2..].iter().filter_map(|s| s.parse().ok()).collect()
    } else {
        // 默认就是这块 HAT 上那 15 个舵机（10-14 左腿 / 20-24 颈头嘴 / 30-34 右腿）
        let mut v: Vec<u8> = (10..=14).collect();
        v.extend(20..=24);
        v.extend(30..=34);
        v
    };

    let mut lines = Vec::new();
    let mut found = 0;
    for &id in &ids {
        let pkt = read_packet(id, 0x38, 15);
        match transact(f, &pkt, id, 2) {
            Some((err, data)) => match servo_feedback(&data) {
                Some(fb) => {
                    found += 1;
                    lines.push(format!(
                        "d={id} pos={} volt={} temp={} status=0x{err:02X}",
                        fb.pos, fb.volt, fb.temp
                    ));
                }
                // 应答了但数据不够 —— 不能算"在"（宁可说它不在，也别给半个数）
                None => lines.push(format!("d={id} present=0 note=short-frame")),
            },
            None => lines.push(format!("d={id} present=0")),
        }
    }
    println!("ts={} asked={} found={}", now_ms(), ids.len(), found);
    for l in lines {
        println!("{l}");
    }
}

/// `imu`：读一次机身 IMU，打**一行 key=value**（给 `busd` 用，格式同 tofd/audiod）。
///
/// ⭐ 为什么是"打一行"而不是"常驻"：协议和换算留在**这一个**工具里（能离线测），
///    守护进程那边只是个循环 —— 形状和 `audiod.sh` 一样。
fn do_imu(f: &mut std::fs::File, _dev: &str, _baud: &str, rest: &[String]) {
    let id: u8 = rest.get(2).and_then(|s| s.parse().ok()).unwrap_or(200);
    let ts = now_ms();
    let pkt = read_packet(id, 0x38, 12);

    let (got, _) = exchange_parsed(f, &pkt, id, 3);
    match got {
        Some((0, d)) if d.len() >= 12 => {
            let imu = BodyImu {
                gyro: [
                    i16_le(&d[0..2]) as f64 * GYRO_RAD_PER_LSB,
                    i16_le(&d[2..4]) as f64 * GYRO_RAD_PER_LSB,
                    i16_le(&d[4..6]) as f64 * GYRO_RAD_PER_LSB,
                ],
                quat_xyz: [half_to_f32(u16_le(&d[6..8])), half_to_f32(u16_le(&d[8..10])), half_to_f32(u16_le(&d[10..12]))],
            };
            let g = &imu.gyro;
            // ⭐ 顺手把「重力方向（传感器系）」也算出来 —— 这样**机身和头部就能用同一个判据**：
            //    静止时它必须是单位向量，而且和头部那颗算出来的倾角应当**接近但不同**
            //    （头会跟着脖子转）。webd 拿这三个数就能套用头部那套倾角公式。
            let gv = imu.gravity_in_body();
            let mut line = format!(
                "ts={ts} ok=1 id={id} gx={:.6} gy={:.6} gz={:.6}",
                g[0], g[1], g[2]
            );
            if imu.quat_missing() {
                // ⚠️ 如实说"没有"，**不编一个 identity 出来**（见 quat_missing 的注释）
                line.push_str(" quat_zero=1");
            } else {
                let q = &imu.quat_xyz;
                line.push_str(&format!(
                    " quat_zero=0 qx={:.5} qy={:.5} qz={:.5} qw={:.5}",
                    q[0], q[1], q[2], imu.quat_w()
                ));
            }
            line.push_str(&format!(" gxb={:.4} gyb={:.4} gzb={:.4}", gv[0], gv[1], gv[2]));
            println!("{line}");
        }
        Some((err, _)) => println!("ts={ts} ok=0 id={id} error=status-0x{err:02X}"),
        None => println!("ts={ts} ok=0 id={id} error=no-answer"),
    }
}

/// 顺带认一下"这是什么设备"。
///
/// ⭐ 这是把「**PING 通了**」升级成「**知道它自报是谁**」的关键一步：
///    总线上一个 ID 应答，只说明**有个东西在那儿**，不说明它是什么。
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(" ")
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let sub = args.get(1).map(|s| s.as_str()).unwrap_or("");

    // 子命令不动原有的用法：`servoprobe <设备> [波特率] [ID…]` 还是探活
    let (mode, rest): (&str, &[String]) = match sub {
        "read" | "poke" | "dump" | "imu" | "scan" | "nudge" | "panel" | "bench" => (sub, &args[2..]),
        _ => ("ping", &args[1..]),
    };

    let dev = rest.first().cloned().unwrap_or_else(|| "/dev/ttyS2".into());
    let baud = rest.get(1).cloned().unwrap_or_else(|| "1000000".into());

    // ── 用 stty 设串口 ──
    //   raw     : 不做任何行处理
    //   -echo   : 不回显（我们只在线上听）
    //   min 0   : 没有数据就立刻返回
    //   time 3  : 或等 0.3 秒（单位是 1/10 秒）—— 这就是我们的"读超时"
    let st = Command::new("stty")
        .args(["-F", &dev, &baud, "raw", "-echo", "min", "0", "time", "3"])
        .status();
    match st {
        Ok(s) if s.success() => {}
        _ => {
            eprintln!("设 {dev} 失败（stty 要能打开这个设备；试试 sudo）");
            std::process::exit(2);
        }
    }

    let mut f = match OpenOptions::new().read(true).write(true).open(&dev) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("打不开 {dev}: {e}");
            std::process::exit(2);
        }
    };

    match mode {
        "read" => do_read(&mut f, &dev, &baud, rest),
        "poke" => do_poke(&mut f, &dev, &baud, rest),
        "dump" => do_dump(&mut f, &dev, &baud, rest),
        "imu" => do_imu(&mut f, &dev, &baud, rest),
        "scan" => do_scan(&mut f, &dev, &baud, rest),
        "nudge" => do_nudge(&mut f, &dev, &baud, rest),
        "panel" => do_panel(&mut f, &dev, &baud, rest),
        "bench" => do_bench(&mut f, &dev, &baud, rest),
        _ => do_ping(&mut f, &dev, &baud, rest),
    }
}

fn do_ping(f: &mut std::fs::File, dev: &str, baud: &str, rest: &[String]) {
    let ids: Vec<u8> = if rest.len() > 2 {
        rest[2..].iter().filter_map(|s| s.parse().ok()).collect()
    } else {
        (1..=253).collect()
    };

    println!("扫 {dev} @ {baud} baud，{} 个 ID", ids.len());
    println!();

    let mut found = Vec::new();

    for &id in &ids {
        match transact(f, &ping_packet(id), id, 3) {
            Some((err, _)) => {
                if err == 0 {
                    println!("  ✅ ID {id:>3}  应答了（正常）");
                } else {
                    // ⚠️ 状态位非 0 **不是"没应答"** —— 它应答得好好的，
                    //    只是**在报告自己身上有不正常的事**。这两件事必须分开说。
                    println!("  ⚠️ ID {id:>3}  应答了，但报：{}", err_meaning(err));
                }
                found.push(id);
            }
            None => {
                // 收到东西但不是这个 ID 的合法应答 —— 可能是回声或别的设备
                // （静默跳过；扫 253 个 ID 时不该刷屏）
            }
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

fn do_read(f: &mut std::fs::File, dev: &str, baud: &str, rest: &[String]) {
    // read <设备> <波特率> <ID> <地址> <字节数>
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

    let pkt = read_packet(id, addr, len);
    println!(
        "读 ID {id} 地址 {addr}（0x{addr:02X}）{len} 字节 @ {dev} {baud}",
    );
    println!("  发： {}", hex(&pkt));

    let (got, raw) = exchange_parsed(f, &pkt, id, 3);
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
            println!("  ⚠️ 错误码 {err}（0x{err:02X}）：{}", err_meaning(err));
            // ⚠️ 错误时**也要把数据段打出来**（如果有）—— 有些设备会带一部分数据回来
            if data.is_empty() {
                println!("     （这一帧没有数据段）");
            } else {
                println!("     （但这一帧带了 {} 字节数据：{:?}）", data.len(), data);
            }
        }
        None => println!("  ❌ 没有合法应答（3 次重试都失败）—— 看上面的原始字节"),
    }
}

/// 错误码 → 人话。
///
/// ⚠️ **这是「状态位图」，不是「错误编号」** —— 它是**按位或**出来的：
///    0x0C = 0x08 | 0x04，意思是"同时有两件事"。
///
/// ⚠️⚠️ **下面这套位名是「候选」，不是「已核实」** —— 所以每条都要带上这句警告。
///    来由：位名抄自飞特 SCServo SDK 的 `ERRBIT_*`（`ERRBIT_OVERHEAT = 0x04`
///    在 SO-101 那篇报文分析里对得上），**但没在 HD1910 上核对过**。
///    🧪 而且 2026-11-30 的实测**和它矛盾**：ID 10 报 `0x08`，
///    按这套表该是「角度限位」，可它的角度限位是 **0–4095**（EEPROM 里读到的），
///    当时位置 **1474**，在范围内 —— 反而是它当时正**堵在机械限位上发热 53 °C**。
///    → 所以 `0x08` 更可能是**过载/堵转**。**这张表在 HD1910 上还没定论。**
///
/// ⭐ **它说的是「设备此刻的自我报告」，不是「我们做错了什么」** ——
///    PING 也会带上它（PING 根本没有参数可错）。
fn err_meaning(err: u8) -> String {
    const BITS: [(u8, &str); 7] = [
        (0x01, "输入电压"),
        (0x02, "角度传感器"),
        (0x04, "过热"),
        (0x08, "限位/过载（⚠️ 见函数注释：这台机器上更像过载）"),
        (0x10, "校验和"),
        (0x20, "指令"),
        (0x40, "过载?"),
    ];
    if err == 0 {
        return "正常".into();
    }
    let hits: Vec<&str> = BITS
        .iter()
        .filter(|(b, _)| err & b != 0)
        .map(|(_, s)| *s)
        .collect();
    let rest = err & !BITS.iter().fold(0u8, |a, (b, _)| a | b);
    let mut s = hits.join(" + ");
    if rest != 0 {
        s.push_str(&format!(" + 未知位 0x{rest:02X}"));
    }
    format!("状态位 0x{err:02X} = {s}（⚠️ 位名未在 HD1910 上核实）")
}

/// `dump`：发一个 PING，把**线上原始字节**和解析结果都打出来。
///
/// ⭐ 用途：结果反常时（"这台怎么突然一直报错"）先看线上到底有什么，
///    再决定是**设备的状态**问题，还是**我们的解析**问题。
fn do_dump(f: &mut std::fs::File, dev: &str, baud: &str, rest: &[String]) {
    let id = match rest.get(2).and_then(|s| s.parse::<u8>().ok()) {
        Some(v) => v,
        None => {
            eprintln!("用法：servoprobe dump {dev} {baud} <ID>");
            std::process::exit(2);
        }
    };
    let pkt = ping_packet(id);
    println!("PING ID {id} @ {dev} {baud}");
    println!("  发：     {}", hex(&pkt));
    let (got, raw) = exchange_parsed(f, &pkt, id, 1);
    println!("  线上原始： {}", hex(&raw));
    println!("    ⭐ 前 {} 字节应当是我们的回声", pkt.len());
    match got {
        Some((err, _)) => println!("  解析出： ID {id} 状态位 0x{err:02X} —— {}", err_meaning(err)),
        None => println!("  解析出： 没有合法帧（⚠️ 和「没应答」不是一回事，看上面的字节）"),
    }
}

/// `poke`：**读 → 写（值 + 偏差）→ 再读 → 写回原值**，用来证明"这条总线能写"。
///
/// ⭐ 为什么是"值 + 微小偏差"而不是"随便写个值"：
///    **写前写后两次读一对比，就能认出这个偏差** —— 这就是"能识别出来"，
///    而偏差小则意味着**万一它真的动了，也只动一点点**。
///
/// ⭐⭐ 而且目标位置（地址 42 / 0x2A）是**特意挑的**：参考实现的注释写着
///    「**只写 2 字节目标位置在 HD1910 上不会启动一次运动**」——
///    真正启动运动的是写在 **ACCEL(41)** 的那个 **7 字节块**（`acc│pos│torque│speed`）。
///    所以这个测试**改得动寄存器、却触发不了动作**。
///    ⚠️ 反过来说：**这条路一旦确认了，下一条命令就得小心** —— 一旦按 7 字节块写，
///       舵机是真的会走过去的。
///
/// ⭐ 最后一定要**把原值写回去**：见函数末尾的注释（不留痕迹）。
fn do_poke(f: &mut std::fs::File, dev: &str, baud: &str, rest: &[String]) {
    // poke <设备> <波特率> <ID> <地址> <偏差>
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

    if let Err(msg) = poke_guard(addr) {
        eprintln!("{msg}");
        std::process::exit(2);
    }

    println!("⚠️ 写测试：ID {id} 地址 {addr}（0x{addr:02X}），偏差 {delta:+} 计数");
    println!("   护栏：只写 RAM 区（≥ {EEPROM_END} / 0x{EEPROM_END:02X}），偏差上限 ±200");

    // 1) 读原值
    let pkt = read_packet(id, addr, 2);
    let before = match transact(f, &pkt, id, 3) {
        Some((0, d)) if d.len() >= 2 => u16_le(&d),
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

    // 2) 写 值 + 偏差
    let want = (before as i32 + delta).clamp(0, 65535) as u16;
    let wpkt = write_packet(id, addr, want);
    println!("  ② 发：   {}", hex(&wpkt));
    match transact(f, &wpkt, id, 3) {
        Some((0, _)) => println!("     写应答：错误码 0（它收下了）"),
        Some((e, _)) => {
            eprintln!("     ⚠️ 写被拒：错误码 {e} —— **没写进去**，别往下看");
            std::process::exit(1);
        }
        None => {
            eprintln!("     ⚠️ 写没有应答 —— **不确定写没写进去**");
            std::process::exit(1);
        }
    }

    // 3) 再读，看偏差在不在
    let after = match transact(f, &pkt, id, 3) {
        Some((0, d)) if d.len() >= 2 => u16_le(&d),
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
        println!("\n  ⚠️ 值**变了但不是我们要的偏差**（要 {delta:+}，实得 {got_delta:+}）——");
        println!("     可能是设备对写入做了钳位/换算。**别当成功**。");
    } else {
        println!("\n  ❌ 值**没变** —— 写没生效（设备收了但没写进去？地址不对？）");
    }

    // 4) ⭐ **把原值写回去** —— 测试不该留下痕迹。
    //    现在舵机没在动，不代表以后不动：**留一个被改过的目标位置在寄存器里，
    //    等于给下一次"正常控制"埋一个跳变**（下次写 7 字节块时它会照着这个值走）。
    let rpkt = write_packet(id, addr, before);
    println!("\n  ④ 恢复：写回原值 {before}（0x{before:04X}）");
    match transact(f, &rpkt, id, 3) {
        Some((0, _)) => {}
        Some((e, _)) => println!("     ⚠️ 恢复被拒：错误码 {e} —— **寄存器现在停在 {want}，请记下**"),
        None => println!("     ⚠️ 恢复没应答 —— **寄存器可能停在 {want}，请记下**"),
    }
    match transact(f, &pkt, id, 3) {
        Some((0, d)) if d.len() >= 2 => {
            let now = u16_le(&d);
            if now == before {
                println!("     回读 {now} —— ✅ 和原值一致，**没留下痕迹**");
            } else {
                println!("     ⚠️ 回读 {now} ≠ 原值 {before} —— **寄存器没恢复**");
            }
        }
        _ => println!("     ⚠️ 回读失败 —— 无法确认恢复到没有"),
    }
}

/// 顺手认一下这个字节块像什么。
///
/// ⚠️ **这是"猜"不是"认"** —— 布局来自参考实现那句「读飞特反馈区 0x38（15 字节）：
///    位置/速度/负载/电压/温度/状态/moving/目标/电流」，**我们还没核实过**。
///    所以这里只把**有独立旁证**的项标出来（电压有电池窗口、温度有合理区间），
///    其余只给位置不给定论。
fn decode_hint(addr: u8, data: &[u8]) -> Option<String> {
    if addr != 0x38 || data.len() < 15 {
        return None;
    }
    let pos = u16_le(&data[0..2]);
    let speed = u16_le(&data[2..4]);
    let load = u16_le(&data[4..6]);
    let volt = data[6];
    let temp = data[7];
    let mut s = String::new();
    s.push_str("  ── 猜的布局（⚠️ 未核实，仅作参考）──\n");
    s.push_str(&format!("     位置 {pos}（0x{pos:04X}） 速度 {speed} 负载 {load}\n"));
    // ⭐ 电压有独立旁证：HD1910 是 2S 7.4 V，工作窗口 4.0–8.4 V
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
// ⭐ 同 webd 的教训：协议解析是【纯函数】，在宿主机 `cargo test` 一秒就能验，
//    没必要烧到板子上才发现校验和算错了。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 校验和按飞特的算法() {
        // ~(ID + LEN + INSTR) & 0xFF
        assert_eq!(checksum(&[0xC8, 0x02, 0x01]), 0x34); // ID=200
        assert_eq!(checksum(&[0x01, 0x02, 0x01]), 0xFB); // ID=1
        assert_eq!(checksum(&[0xC8, 0x02, 0x00]), 0x35); // 应答，错误码 0
    }

    #[test]
    fn ping_包长得对() {
        assert_eq!(ping_packet(200), vec![0xFF, 0xFF, 0xC8, 0x02, 0x01, 0x34]);
        assert_eq!(ping_packet(1), vec![0xFF, 0xFF, 0x01, 0x02, 0x01, 0xFB]);
    }

    #[test]
    fn 能认出干净的应答() {
        let buf = [0xFF, 0xFF, 0xC8, 0x02, 0x00, 0x35];
        assert_eq!(find_frame(&buf, 200, &ping_packet(200)), Some((0, vec![])));
    }

    #[test]
    fn 前面有自己的回声也能认出应答() {
        // 半双工：字节流 = 【回声】+【应答】
        let mut buf = ping_packet(200);
        buf.extend_from_slice(&[0xFF, 0xFF, 0xC8, 0x02, 0x00, 0x35]);
        assert_eq!(find_frame(&buf, 200, &ping_packet(200)), Some((0, vec![])));
    }

    /// ⭐ 这条是给一个真 bug 立的碑。
    ///    加这条测试之前，解析会把【自己 PING 的回声】当成应答 ——
    ///    因为 `FF FF C8 02 01 34` 和应答 `FF FF C8 02 00 35` 结构一模一样，
    ///    校验和也都算得过，于是错误码被读成 0x01（那其实是 PING 的指令码）。
    ///    测试当时报的就是 `left: Some(1), right: Some(0)`。
    #[test]
    fn 只有回声时不能当成应答() {
        let echo = ping_packet(200); // 只收到自己的回声
        assert_eq!(find_frame(&echo, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 校验和不对就当没应答() {
        let buf = [0xFF, 0xFF, 0xC8, 0x02, 0x00, 0x00]; // 校验和故意写错
        assert_eq!(find_frame(&buf, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 别人的应答不算我的() {
        // 收到的是 1 号舵机的应答，我们问的是 200 号
        let buf = [0xFF, 0xFF, 0x01, 0x02, 0x00, 0xFC];
        assert_eq!(find_frame(&buf, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 空的和乱码都不会误判() {
        let p = ping_packet(200);
        assert_eq!(find_frame(&[], 200, &p), None);
        assert_eq!(find_frame(&[0x00, 0x11, 0x22], 200, &p), None);
        // ⚠️ 悬空总线读回来就是这种：一大堆看似有值的字节
        let floaty: Vec<u8> = (0u8..64).collect();
        assert_eq!(find_frame(&floaty, 200, &p), None);
    }

    // ── READ / WRITE ─────────────────────────────────────────────
    #[test]
    fn read_包长得对() {
        // LEN 数的是"LEN 之后的字节" = 指令(1) + 参数(2) + 校验(1) = 4
        // 校验 = ~(C8 + 04 + 02 + 03 + 02) = ~0xD3 = 0x2C
        assert_eq!(
            read_packet(200, 0x03, 2),
            vec![0xFF, 0xFF, 0xC8, 0x04, 0x02, 0x03, 0x02, 0x2C]
        );
    }

    #[test]
    fn write_包是低字节在前() {
        // 写 0x1234 → 数据字节 34 12
        let p = write_packet(10, 0x2A, 0x1234);
        assert_eq!(&p[..3], &[0xFF, 0xFF, 0x0A]); // 头 + ID
        assert_eq!(p[3], 5); // LEN = 1 + 参数(3) + 1
        assert_eq!(p[4], WRITE);
        assert_eq!(&p[5..8], &[0x2A, 0x34, 0x12]);
        assert_eq!(p[8], checksum(&p[2..8])); // 校验覆盖 ID…参数
    }

    #[test]
    fn 读到的数据要原样取出来() {
        // 应答 LEN = 错误码(1) + 数据(2) + 校验(1) = 4
        // 校验 = ~(C8 + 04 + 00 + 34 + 12) = ~0x12 = 0xED
        let buf = [0xFF, 0xFF, 0xC8, 0x04, 0x00, 0x34, 0x12, 0xED];
        let sent = read_packet(200, 0x38, 2);
        let (err, data) = find_frame(&buf, 200, &sent).expect("应该认出来");
        assert_eq!(err, 0);
        assert_eq!(data, vec![0x34, 0x12]);
        assert_eq!(u16_le(&data), 0x1234);
    }

    #[test]
    fn read_的回声不会被当成应答() {
        // ⭐ READ 的请求和应答长度不同，但**回声照样要在字节流里被跳过**
        let sent = read_packet(200, 0x38, 2);
        let mut buf = sent.clone();
        buf.extend_from_slice(&[0xFF, 0xFF, 0xC8, 0x04, 0x00, 0x34, 0x12, 0xED]);
        let (err, data) = find_frame(&buf, 200, &sent).expect("回声之后应该有应答");
        assert_eq!((err, data), (0, vec![0x34, 0x12]));
    }

    #[test]
    fn 设备回错误码也要把数据段取对() {
        // 错误码非 0 时数据段可能为空；不能因此把整个帧丢掉
        // FF FF 0A 02 08 <chk>：LEN=2 → 只有错误码和校验
        let buf = [0xFF, 0xFF, 0x0A, 0x02, 0x08, 0xEB];
        let (err, data) = find_frame(&buf, 10, &ping_packet(10)).expect("应该认出来");
        assert_eq!(err, 0x08, "指令错");
        assert!(data.is_empty());
    }

    /// ⭐⭐ 这条测试是**安全规则**的碑，不是功能的碑。
    /// 写测试只能落在 RAM 区：EEPROM 里有 ID（地址 5）和波特率（地址 6），
    /// 写错了那台舵机就从总线上消失 —— 而机器现在不在用户身边。
    #[test]
    fn poke_拒绝_eeprom_区() {
        assert!(poke_guard(0x05).is_err(), "ID 寄存器（5）必须被拒");
        assert!(poke_guard(0x06).is_err(), "波特率寄存器（6）必须被拒");
        assert!(poke_guard(0x03).is_err(), "型号寄存器（3）必须被拒");
        assert!(poke_guard(0).is_err());
        assert!(poke_guard(EEPROM_END - 1).is_err());
        // RAM 区放行
        assert!(poke_guard(EEPROM_END).is_ok());
        assert!(poke_guard(0x2A).is_ok()); // 目标位置
        assert!(poke_guard(0x38).is_ok()); // 反馈区起点
    }

    /// ⭐ 错误码是**位图**不是编号 —— 这条测试防止有人把它当"编号"去查表。
    #[test]
    fn 错误码是位图不是编号() {
        assert_eq!(err_meaning(0), "正常");
        assert!(err_meaning(0x04).contains("过热"));
        // 0x0C = 0x08 | 0x04 —— 两件事同时，两条都要说出来
        let s = err_meaning(0x0C);
        assert!(s.contains("过热"), "{s}");
        assert!(s.contains("限位/过载"), "{s}");
        // 不认识的位不能吞掉
        assert!(err_meaning(0x80).contains("未知位"), "{s}");
        // ⚠️ 必须**带上"没核实"的警告** —— 这张表是候选，不是定论
        assert!(err_meaning(0x08).contains("未在 HD1910 上核实"), "{s}");
    }

    // ── 机身 IMU（12 字节块）─────────────────────────────────────
    /// ⭐⭐ 半精度解码 —— 这条测试是**给"看着有数"立的碑**。
    /// 把 half 当成 i16 读，`0x360F` 会变成 **13839**；它其实是个浮点数 **0.3787**。
    /// 两者都"像个数"，页面上都显示得出来 —— **差了 3 万倍也不会报错**。
    #[test]
    fn 半精度解码_边界值() {
        assert_eq!(half_to_f32(0x0000), 0.0);
        assert_eq!(half_to_f32(0x3C00), 1.0); // 1.0
        assert_eq!(half_to_f32(0xBC00), -1.0); // -1.0
        assert_eq!(half_to_f32(0x3800), 0.5); // 0.5
        assert_eq!(half_to_f32(0xB800), -0.5); // -0.5
        assert_eq!(half_to_f32(0x4000), 2.0); // 2.0
        assert_eq!(half_to_f32(0x3555), 0.333251953125); // 1/3 的近似
        // 实测从板上读到的那个值
        let v = half_to_f32(0x360F);
        assert!((v - 0.378662109375).abs() < 1e-9, "实际 {v}");
    }

    #[test]
    fn 陀螺仪是有符号的() {
        // ⚠️ 忘了符号位，静止时的 -28 会变成 65508
        assert_eq!(i16_le(&[0xE4, 0xFF]), -28);
        assert_eq!(i16_le(&[0x0F, 0x00]), 15);
        assert_eq!(i16_le(&[0xFC, 0xFF]), -4);
    }

    #[test]
    fn 四元数三个_half_全零要认出来是没数据() {
        // ⭐ 参考实现的硬规矩：全 0 = SFLP 还没写表 → 绝不能回落 identity
        let missing = BodyImu { gyro: [0.0; 3], quat_xyz: [0.0, 0.0, 0.0] };
        assert!(missing.quat_missing(), "全 0 必须被认成「没数据」");
        let ok = BodyImu { gyro: [0.0; 3], quat_xyz: [0.003, 0.004, 0.379] };
        assert!(!ok.quat_missing());
    }

    #[test]
    fn 四元数_w_反解成单位长度() {
        // w 只能反解（转子只写了三个 half）—— 反解出来必须是单位四元数
        let imu = BodyImu { gyro: [0.0; 3], quat_xyz: [0.003, 0.004, 0.379] };
        let w = imu.quat_w();
        let norm = (w * w
            + (imu.quat_xyz[0] as f64).powi(2)
            + (imu.quat_xyz[1] as f64).powi(2)
            + (imu.quat_xyz[2] as f64).powi(2))
        .sqrt();
        assert!((norm - 1.0).abs() < 1e-6, "模长应是 1，实际 {norm}");
        // ⚠️ 分量和超过 1（数值毛刺）不能让 w 变 NaN —— 要夹到 0
        let bad = BodyImu { gyro: [0.0; 3], quat_xyz: [0.9, 0.9, 0.9] };
        assert!(bad.quat_w().is_finite(), "不能出 NaN");
    }

    /// ⭐ 重力方向是"有已知答案"的判据：**静止时它必须是单位向量**。
    #[test]
    fn 反解出的重力方向是单位向量() {
        // 绕 z 转 90°：q = (0, 0, sin45°, cos45°)
        let s = (0.5f32).sqrt();
        let imu = BodyImu { gyro: [0.0; 3], quat_xyz: [0.0, 0.0, s] };
        let g = imu.gravity_in_body();
        let m = (g[0] * g[0] + g[1] * g[1] + g[2] * g[2]).sqrt();
        assert!((m - 1.0).abs() < 1e-5, "模长应为 1，实际 {m}");
        // 绕竖直轴转，重力方向不该变（还是朝下）
        assert!((g[2] + 1.0).abs() < 1e-5, "绕 z 转不该改变重力方向：{g:?}");
        // 单位四元数（没转）→ 重力就是 [0,0,-1]
        let id = BodyImu { gyro: [0.0; 3], quat_xyz: [0.0, 0.0, 0.0] };
        assert_eq!(id.gravity_in_body(), [0.0, 0.0, -1.0]);
    }

    #[test]
    fn 陀螺仪换算成_rad_s_的量级要对() {
        // 17.5 mdps/LSB：raw 1 = 0.0175 °/s = 3.054e-4 rad/s
        let one = 1.0 * GYRO_RAD_PER_LSB;
        assert!((one - 3.0543e-4).abs() < 1e-8, "实际 {one}");
        // 实测静止读数 -28 → 约 -0.5 °/s 量级（不是几百度）
        let imu = BodyImu { gyro: [-28.0 * GYRO_RAD_PER_LSB, 0.0, 0.0], quat_xyz: [0.0; 3] };
        let dps = imu.gyro[0].abs() * 180.0 / std::f64::consts::PI;
        assert!(dps < 1.0, "静止读数应该远小于 1 °/s，实际 {dps}");
    }

    // ── 面板判据（契约那一侧的样板）────────────────────────────────
    #[test]
    fn 舵机面板判据_缺一台就是故障() {
        // ⭐ 少报一台比多报一台危险得多 —— 缺一台必须落到 Critical
        let (st, s) = servo_panel_verdict(15, 14, &[75, 75, 74], 28, 0);
        assert_eq!(st, State::Critical);
        assert!(s.contains("缺 1 台"), "{s}");
        // 全在、没状态位、电压正常 → 好
        let (st, s) = servo_panel_verdict(10, 10, &[75, 74, 76], 27, 0);
        assert_eq!(st, State::Good);
        assert!(s.contains("10/10 在"), "{s}");
        // 有状态位 → 警告（不是故障）
        let (st, _) = servo_panel_verdict(10, 10, &[75], 27, 1);
        assert_eq!(st, State::Warning);
        // 电压偏低 → 警告（4.0–8.4 V 是这颗的固件窗口，低于 6.0 V 要警觉）
        let (st, s) = servo_panel_verdict(10, 10, &[58], 27, 0);
        assert_eq!(st, State::Warning);
        assert!(s.contains("电压偏低"), "{s}");
        // 一台都没问 → 未接入（⚠️ 不能报"正常"）
        let (st, _) = servo_panel_verdict(0, 0, &[], 0, 0);
        assert_eq!(st, State::Muted);
        // ⚠️ 温度高只影响那一行，不改整块的状态（现在没做 —— 但别让它悄悄变）
        let (st, _) = servo_panel_verdict(10, 10, &[75], 65, 0);
        assert_eq!(st, State::Good);
    }

    #[test]
    fn 面板契约的取值和_webd_那边是同一套词() {
        // ⭐ 两边共用的词汇表 —— 改这里就要改 webd 的 state_from_str
        for (s, want) in [
            (State::Good, "good"),
            (State::Warning, "warning"),
            (State::Serious, "serious"),
            (State::Critical, "critical"),
            (State::Muted, "muted"),
        ] {
            assert_eq!(s.cls(), want);
        }
    }

    #[test]
    fn 舵机反馈只取核实过的那几个字节() {
        // 板上实测的那一帧：[145,6, 0,0, 0,0, 75, 30, 0, 0, 0, 145,6, 8,0]
        let d = [
            145u8, 6, 0, 0, 0, 0, 75, 30, 0, 0, 0, 145, 6, 8, 0,
        ];
        let fb = servo_feedback(&d).expect("15 字节应该解析得出来");
        assert_eq!(fb.pos, 0x0691); // 1681
        assert_eq!(fb.volt, 75); // 7.5 V（0.1 V 单位）
        assert_eq!(fb.temp, 30); // 30 °C
        // ⚠️ 短帧必须拒绝 —— 宁可说"它不在"，也不要给半个数
        assert!(servo_feedback(&d[..7]).is_none());
        assert!(servo_feedback(&[]).is_none());
    }

    #[test]
    fn 解码_电压对得上两节电池窗口() {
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
}
