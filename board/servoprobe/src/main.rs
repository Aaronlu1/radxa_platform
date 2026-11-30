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
        "read" | "poke" | "dump" => (sub, &args[2..]),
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
    fn poke_拒绝_EEPROM_区() {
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
