// servoprobe —— 飞特（Feetech）总线探测：这条线上都有谁
//
// 用法：
//     servoprobe <设备> [波特率] [ID...]
//     servoprobe /dev/ttyS2 1000000 200          # 只问 200 号在不在
//     servoprobe /dev/ttyS2 1000000 1 2 3 4 5    # 问一串
//     servoprobe /dev/ttyS2 1000000              # 不指定就到 253（慢）
//
// ── 飞特协议长什么样 ────────────────────────────────────────────
//     主机发：  FF FF <ID> <LEN> <INSTR> <参数…> <校验>
//     设备回：  FF FF <ID> <LEN> <错误码> <参数…> <校验>
//     校验 = ~(ID + LEN + INSTR + 参数…) & 0xFF
//
//     PING（0x01）是最省事的探活手段：发 `FF FF ID 02 01 <校验>`，
//     设备在的话会回 `FF FF ID 02 <错误码> <校验>`。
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

fn checksum(body: &[u8]) -> u8 {
    // body = ID, LEN, INSTR, 参数…
    !body.iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

fn ping_packet(id: u8) -> Vec<u8> {
    let body = [id, 0x02, PING];
    let chk = checksum(&body);
    vec![0xFF, 0xFF, id, 0x02, PING, chk]
}

/// 在收到的字节流里找设备的应答 `FF FF <id> <len> <err> … <chk>`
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
fn find_response(buf: &[u8], id: u8, sent: &[u8]) -> Option<u8> {
    let mut i = 0;
    while i + 4 < buf.len() {
        if buf[i] == 0xFF && buf[i + 1] == 0xFF && buf[i + 2] == id {
            let len = buf[i + 3] as usize;
            // len 含 错误码 + 校验，最小 2
            if len >= 2 {
                let end = i + 4 + len; // 帧尾（不含）
                if end <= buf.len() {
                    let body = &buf[i + 2..end - 1]; // ID, LEN, 错误码
                    let chk = buf[end - 1];
                    if checksum(body) == chk {
                        if &buf[i..end] == sent {
                            // 是我们自己的回声，继续往后找
                            i += 1;
                            continue;
                        }
                        return Some(buf[i + 4]); // 错误码
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dev = args.get(1).cloned().unwrap_or_else(|| "/dev/ttyS2".into());
    let baud = args.get(2).cloned().unwrap_or_else(|| "1000000".into());

    let ids: Vec<u8> = if args.len() > 3 {
        args[3..].iter().filter_map(|s| s.parse().ok()).collect()
    } else {
        (1..=253).collect()
    };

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

    println!("扫 {dev} @ {baud} baud，{} 个 ID", ids.len());
    println!();

    let mut found = Vec::new();
    let mut raw_seen = 0usize;

    for &id in &ids {
        let pkt = ping_packet(id);
        if f.write_all(&pkt).is_err() || f.flush().is_err() {
            eprintln!("写失败（ID {id}）");
            break;
        }

        let mut buf = [0u8; 128];
        let n = f.read(&mut buf).unwrap_or(0);
        if n == 0 {
            continue;
        }
        raw_seen += n;

        match find_response(&buf[..n], id, &pkt) {
            Some(err) => {
                println!("  ✅ ID {id:>3}  应答了（错误码 {err}）");
                found.push(id);
            }
            None => {
                // 收到东西但不是这个 ID 的合法应答 —— 可能是回声或别的设备
                println!("  ?  ID {id:>3}  收到 {n} 字节，但不是它的合法应答");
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
    println!("  （收到过 {raw_seen} 字节原始数据）");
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
        assert_eq!(find_response(&buf, 200, &ping_packet(200)), Some(0));
    }

    #[test]
    fn 前面有自己的回声也能认出应答() {
        // 半双工：字节流 = 【回声】+【应答】
        let mut buf = ping_packet(200);
        buf.extend_from_slice(&[0xFF, 0xFF, 0xC8, 0x02, 0x00, 0x35]);
        assert_eq!(find_response(&buf, 200, &ping_packet(200)), Some(0));
    }

    /// ⭐ 这条是给一个真 bug 立的碑。
    ///    加这条测试之前，`find_response` 会把【自己 PING 的回声】当成应答 ——
    ///    因为 `FF FF C8 02 01 34` 和应答 `FF FF C8 02 00 35` 结构一模一样，
    ///    校验和也都算得过，于是错误码被读成 0x01（那其实是 PING 的指令码）。
    ///    测试当时报的就是 `left: Some(1), right: Some(0)`。
    #[test]
    fn 只有回声时不能当成应答() {
        let echo = ping_packet(200); // 只收到自己的回声
        assert_eq!(find_response(&echo, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 校验和不对就当没应答() {
        let buf = [0xFF, 0xFF, 0xC8, 0x02, 0x00, 0x00]; // 校验和故意写错
        assert_eq!(find_response(&buf, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 别人的应答不算我的() {
        // 收到的是 1 号舵机的应答，我们问的是 200 号
        let buf = [0xFF, 0xFF, 0x01, 0x02, 0x00, 0xFC];
        assert_eq!(find_response(&buf, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 空的和乱码都不会误判() {
        let p = ping_packet(200);
        assert_eq!(find_response(&[], 200, &p), None);
        assert_eq!(find_response(&[0x00, 0x11, 0x22], 200, &p), None);
        // ⚠️ 悬空总线读回来就是这种：一大堆看似有值的字节
        let floaty: Vec<u8> = (0u8..64).collect();
        assert_eq!(find_response(&floaty, 200, &p), None);
    }
}
