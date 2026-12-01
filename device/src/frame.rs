//! 飞特（Feetech）**帧**：构造与解析。**全是纯函数** —— 不碰串口，所以能单测。
//!
//! ```text
//! 主机发：  FF FF <ID> <LEN> <INSTR> <参数…> <校验>
//! 设备回：  FF FF <ID> <LEN> <错误码> <参数…> <校验>
//! 校验 = ~(ID + LEN + INSTR + 参数…) & 0xFF        ← 一补数，**不是 CRC**
//! ```
//!
//! ⚠️ **LEN 数的是「LEN 之后的字节」** = 指令(1) + 参数(n) + 校验(1)。
//!    所以 PING 的 LEN 是 2，READ 两个参数的 LEN 是 4。**算错整条帧就散了。**

pub const PING: u8 = 0x01;
pub const READ: u8 = 0x02;
pub const WRITE: u8 = 0x03;

/// 一补数校验和。⚠️ 飞特 **HD1910（FT-HLS）是这一种**，不是 Dynamixel 那种 16 位 CRC。
///    （参考实现里日志的 "CRC error" 是 rustypot 对校验和失败的叫法 —— 别去查多项式。）
pub fn checksum(body: &[u8]) -> u8 {
    !body.iter().fold(0u8, |a, &b| a.wrapping_add(b))
}

/// 拼一个包。`params` 是指令后面的参数（READ 是 地址+字节数，WRITE 是 地址+数据）。
pub fn packet(id: u8, instr: u8, params: &[u8]) -> Vec<u8> {
    let mut body = vec![id, (params.len() + 2) as u8, instr];
    body.extend_from_slice(params);
    let chk = checksum(&body);
    let mut p = vec![0xFF, 0xFF];
    p.extend_from_slice(&body);
    p.push(chk);
    p
}

pub fn ping_packet(id: u8) -> Vec<u8> {
    packet(id, PING, &[])
}

pub fn read_packet(id: u8, addr: u8, len: u8) -> Vec<u8> {
    packet(id, READ, &[addr, len])
}

/// 写 2 字节（低字节在前）。
pub fn write_packet(id: u8, addr: u8, val: u16) -> Vec<u8> {
    packet(id, WRITE, &[addr, (val & 0xFF) as u8, (val >> 8) as u8])
}

/// 在收到的字节流里找设备的应答 `FF FF <id> <len> <err> <数据…> <chk>`，
/// 返回 `(错误码, 数据)`。
///
/// ⚠️ **两个坑叠在一起**：
///   1. 半双工 → 前面可能有【自己发出去的回声】，所以是"搜"不是"读第一个包"。
///   2. ⭐ 更要命：**PING 的回声本身就是个合法帧** ——
///      `FF FF C8 02 01 34` 和应答 `FF FF C8 02 00 35` 结构完全一样、校验和也都算得过。
///      所以光"找到一个合法帧"会把**自己的回声**当成应答（错误码读成 0x01 —— 那是 PING 的指令码）。
///      → 要把【原样等于我们发出去的包】的那一段跳过去。
pub fn find_frame(buf: &[u8], id: u8, sent: &[u8]) -> Option<(u8, Vec<u8>)> {
    let mut i = 0;
    while i + 4 < buf.len() {
        if buf[i] == 0xFF && buf[i + 1] == 0xFF && buf[i + 2] == id {
            let len = buf[i + 3] as usize;
            if len >= 2 {
                let end = i + 4 + len; // 帧尾（不含）
                if end <= buf.len() {
                    let body = &buf[i + 2..end - 1]; // ID, LEN, 错误码, 数据…
                    let chk = buf[end - 1];
                    if checksum(body) == chk {
                        if &buf[i..end] == sent {
                            i += 1; // 是我们自己的回声，继续往后找
                            continue;
                        }
                        return Some((buf[i + 4], buf[i + 5..end - 1].to_vec()));
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// 2 字节小端。
pub fn u16_le(b: &[u8]) -> u16 {
    (b[0] as u16) | ((b[1] as u16) << 8)
}

/// 有符号 16 位（小端）。⚠️ **忘了符号位，静止时的 -28 会变成 65508**。
pub fn i16_le(b: &[u8]) -> i16 {
    u16_le(b) as i16
}

/// ⭐ **半精度浮点（binary16）→ f32**。
/// 四元数的 x/y/z 三个分量是 **half**（各 2 字节），不是 i16 ——
/// 位布局：符号 1 位 · 阶码 5 位（偏移 15）· 尾数 10 位。
///
/// ⚠️ 别和定点 Q 格式搞混：`0x360F` = **0.3787**（浮点），当 i16 读就是 13839 ——
///    差 3 万倍，而且**看着仍然"有数"**。
pub fn half_to_f32(h: u16) -> f32 {
    let sign = (h >> 15) & 1;
    let exp = ((h >> 10) & 0x1F) as i32;
    let mant = (h & 0x3FF) as f32;
    let val = match exp {
        0 => mant * 2f32.powi(-24), // 次正规数
        31 => {
            if mant == 0.0 {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        _ => (1.0 + mant / 1024.0) * 2f32.powi(exp - 15),
    };
    if sign == 1 {
        -val
    } else {
        val
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 校验和按飞特的算法() {
        assert_eq!(checksum(&[0xC8, 0x02, 0x01]), 0x34); // ID=200
        assert_eq!(checksum(&[0x01, 0x02, 0x01]), 0xFB);
        assert_eq!(checksum(&[0xC8, 0x02, 0x00]), 0x35);
    }

    #[test]
    fn ping_包长得对() {
        assert_eq!(ping_packet(200), vec![0xFF, 0xFF, 0xC8, 0x02, 0x01, 0x34]);
        assert_eq!(ping_packet(1), vec![0xFF, 0xFF, 0x01, 0x02, 0x01, 0xFB]);
    }

    #[test]
    fn read_包长得对() {
        // LEN = 指令(1) + 参数(2) + 校验(1) = 4；校验 = ~(C8+04+02+03+02) = 0x2C
        assert_eq!(
            read_packet(200, 0x03, 2),
            vec![0xFF, 0xFF, 0xC8, 0x04, 0x02, 0x03, 0x02, 0x2C]
        );
    }

    #[test]
    fn write_包是低字节在前() {
        let p = write_packet(10, 0x2A, 0x1234);
        assert_eq!(&p[..3], &[0xFF, 0xFF, 0x0A]);
        assert_eq!(p[3], 5);
        assert_eq!(p[4], WRITE);
        assert_eq!(&p[5..8], &[0x2A, 0x34, 0x12]);
        assert_eq!(p[8], checksum(&p[2..8]));
    }

    #[test]
    fn 能认出干净的应答() {
        let buf = [0xFF, 0xFF, 0xC8, 0x02, 0x00, 0x35];
        assert_eq!(find_frame(&buf, 200, &ping_packet(200)), Some((0, vec![])));
    }

    #[test]
    fn 前面有自己的回声也能认出应答() {
        let mut buf = ping_packet(200);
        buf.extend_from_slice(&[0xFF, 0xFF, 0xC8, 0x02, 0x00, 0x35]);
        assert_eq!(find_frame(&buf, 200, &ping_packet(200)), Some((0, vec![])));
    }

    /// ⭐ 给一个真 bug 立的碑：加这条之前，解析会把【自己 PING 的回声】当成应答
    ///    （错误码被读成 0x01 —— 那其实是 PING 的指令码）。
    #[test]
    fn 只有回声时不能当成应答() {
        let echo = ping_packet(200);
        assert_eq!(find_frame(&echo, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 校验和不对就当没应答() {
        let buf = [0xFF, 0xFF, 0xC8, 0x02, 0x00, 0x00];
        assert_eq!(find_frame(&buf, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 别人的应答不算我的() {
        let buf = [0xFF, 0xFF, 0x01, 0x02, 0x00, 0xFC];
        assert_eq!(find_frame(&buf, 200, &ping_packet(200)), None);
    }

    #[test]
    fn 空的和乱码都不会误判() {
        let p = ping_packet(200);
        assert_eq!(find_frame(&[], 200, &p), None);
        assert_eq!(find_frame(&[0x00, 0x11, 0x22], 200, &p), None);
        let floaty: Vec<u8> = (0u8..64).collect();
        assert_eq!(find_frame(&floaty, 200, &p), None);
    }

    #[test]
    fn 读到的数据要原样取出来() {
        // LEN = 错误码(1) + 数据(2) + 校验(1) = 4；校验 = ~(C8+04+00+34+12) = 0xED
        let buf = [0xFF, 0xFF, 0xC8, 0x04, 0x00, 0x34, 0x12, 0xED];
        let sent = read_packet(200, 0x38, 2);
        let (err, data) = find_frame(&buf, 200, &sent).expect("应该认出来");
        assert_eq!(err, 0);
        assert_eq!(data, vec![0x34, 0x12]);
        assert_eq!(u16_le(&data), 0x1234);
    }

    #[test]
    fn read_的回声不会被当成应答() {
        let sent = read_packet(200, 0x38, 2);
        let mut buf = sent.clone();
        buf.extend_from_slice(&[0xFF, 0xFF, 0xC8, 0x04, 0x00, 0x34, 0x12, 0xED]);
        let (err, data) = find_frame(&buf, 200, &sent).expect("回声之后应该有应答");
        assert_eq!((err, data), (0, vec![0x34, 0x12]));
    }

    #[test]
    fn 设备回错误码也要把数据段取对() {
        let buf = [0xFF, 0xFF, 0x0A, 0x02, 0x08, 0xEB];
        let (err, data) = find_frame(&buf, 10, &ping_packet(10)).expect("应该认出来");
        assert_eq!(err, 0x08, "状态位");
        assert!(data.is_empty());
    }

    #[test]
    fn write_pos_ex_块长得对() {
        // ⚠️ 这个块的字段顺序是参考实现量出来的：acc | pos(2) | torque(2) | speed(2)
        let b = write_pos_ex(0x1234, 980);
        assert_eq!(b, [0x00, 0x34, 0x12, 0xD4, 0x03, 0x00, 0x00]);
        // 980 = 0x03D4 ✓（= 98% 扭矩上限）
        assert_eq!(u16_le(&b[3..5]), 980);
        // 多字节写的包：地址 + 7 字节数据
        let p = write_block_packet(10, 41, &b);
        assert_eq!(&p[..5], &[0xFF, 0xFF, 0x0A, 0x0A, 0x03], "LEN = 1+参数(8)+1");
        assert_eq!((p[5], p[6]), (41, 0x00), "地址 41、acc=0");
    }

    #[test]
    fn 同步写的包长得对() {
        let items = vec![(10u8, vec![0x91, 0x06]), (11, vec![0x14, 0x07])];
        let p = sync_write_packet(0x2A, 2, &items);
        assert_eq!(&p[..5], &[0xFF, 0xFF, 0xFE, 10, 0x83], "广播 ID + 指令码 0x83");
        assert_eq!((p[5], p[6]), (0x2A, 2), "地址 + 每台 2 字节");
        // ⚠️ ID 和数据是**交错**排的（ID1 数据1 ID2 数据2），不是"ID 表 + 数据表"
        assert_eq!(&p[7..], &[10, 0x91, 0x06, 11, 0x14, 0x07, checksum(&p[2..p.len() - 1])]);
        // LEN = (2 + 1) × 2 + 4 = 10
        assert_eq!(p[3], 10);
    }

    #[test]
    fn 同步读的两种长度约定() {
        let ids = [10u8, 11, 12];
        let a = sync_read_packet(0x38, 15, &ids, false);
        assert_eq!(&a[..3], &[0xFF, 0xFF, 0xFE], "广播 ID 是 0xFE");
        assert_eq!(a[4], 0x82, "同步读的指令码");
        assert_eq!((a[5], a[6]), (0x38, 15), "地址 + 每台读几字节");
        assert_eq!(&a[7..10], &[10, 11, 12], "后面跟 ID 表");
        assert_eq!(checksum(&a[2..a.len() - 1]), a[a.len() - 1], "校验要自洽");
        assert_eq!(a[3], 7, "A 约定：台数 + 4");
        let b = sync_read_packet(0x38, 15, &ids, true);
        assert_eq!(b[3] as usize, (15 + 1) * 3 + 4, "B 约定（官方 SDK）");
        assert_eq!(checksum(&b[2..b.len() - 1]), b[b.len() - 1]);
    }

    #[test]
    fn 半精度解码_边界值() {
        assert_eq!(half_to_f32(0x0000), 0.0);
        assert_eq!(half_to_f32(0x3C00), 1.0);
        assert_eq!(half_to_f32(0xBC00), -1.0);
        assert_eq!(half_to_f32(0xB800), -0.5);
        assert_eq!(half_to_f32(0x3555), 0.333251953125);
        let v = half_to_f32(0x360F);
        assert!((v - 0.378662109375).abs() < 1e-9, "实际 {v}");
    }

    #[test]
    fn 陀螺仪是有符号的() {
        assert_eq!(i16_le(&[0xE4, 0xFF]), -28);
        assert_eq!(i16_le(&[0x0F, 0x00]), 15);
        assert_eq!(i16_le(&[0xFC, 0xFF]), -4);
    }
}

/// **同步读**（`0x82`）：**一条请求读多台** —— 这才是控制循环能省时间的地方。
///
/// ```text
/// 主机发：FF FF FE <LEN> 82 <地址> <每台读几字节> <ID1> <ID2> … <校验>
///         ⚠️ ID 位是 **0xFE（广播）**，不是某一台
/// 设备回：**依次**各回一帧：FF FF <ID> <LEN> <错误码> <数据…> <校验>
/// ```
///
/// ⚠️ **它是"全有或全无"的**（参考实现量过）：**只要有一台没应答，整条事务就算失败** ——
///    它不会给"短答复"。所以调用方**必须能容忍失败**（拿上一拍的值），
///    而且**ID 表里只能放真的装着的那些**（少一台就整拍读不到）。
pub fn sync_read_packet(addr: u8, len: u8, ids: &[u8], sdk_len: bool) -> Vec<u8> {
    let mut body = vec![0xFE, 0, 0x82, addr, len];
    body.extend_from_slice(ids);
    // ⚠️ LEN 有两种算法，**飞特官方 SDK 用的是后者**（把"预期应答长度"也算进去）：
    //    A) 按帧本身的约定：ID(1)+指令(1)+地址(1)+长度(1)+台数 + 校验(1) = 台数 + 4
    //    B) 官方 SDK：`(每台读几字节 + 1) × 台数 + 4`
    //    🧪 两种都实现，**上板试哪个有用** —— 猜不如量。
    body[1] = if sdk_len {
        ((len as usize + 1) * ids.len() + 4) as u8
    } else {
        (ids.len() + 4) as u8
    };
    let chk = checksum(&body);
    let mut p = vec![0xFF, 0xFF];
    p.extend_from_slice(&body);
    p.push(chk);
    p
}

/// 写**多字节块**（寄存器表左边那一列，按地址顺序连着写）。和 `write_packet` 的区别只是长度。
pub fn write_block_packet(id: u8, addr: u8, data: &[u8]) -> Vec<u8> {
    let mut params = vec![addr];
    params.extend_from_slice(data);
    packet(id, WRITE, &params)
}

/// HD1910 的 `WritePosEx` 块：`acc | pos(2) | torque(2) | speed(2)`（7 字节，写在 `ACCEL(41)`）。
///
/// ⚠️ `acc = 0` 和 `speed = 0` 都表示**最大**（不是"零"）—— 这点反直觉，别按字面读。
pub fn write_pos_ex(pos: u16, torque: u16) -> [u8; 7] {
    let p = pos.to_le_bytes();
    let t = torque.to_le_bytes();
    // speed = 0 = 最大速度（参考实现的常量）；acc = 0 = 最大加速度
    [0, p[0], p[1], t[0], t[1], 0, 0]
}

/// **同步写**（`0x83`）：**一条请求写多台** —— 写目标就靠它。
///
/// ```text
/// 主机发：FF FF FE <LEN> 83 <地址> <每台写几字节> <ID1> <数据1…> <ID2> <数据2…> <校验>
/// ```
///
/// ⭐ 和同步读不同：写请求**自己带着数据**，所以
///    "帧自身的约定"和"官方 SDK 的算法"**恰好是同一个** ——
///    `LEN = (每台字节数 + 1) × 台数 + 4`。（同步读那边两种算法不一致，实测才知道该用哪个。）
pub fn sync_write_packet(addr: u8, len: u8, items: &[(u8, Vec<u8>)]) -> Vec<u8> {
    let mut body = vec![0xFE, 0, 0x83, addr, len];
    for (id, data) in items {
        body.push(*id);
        body.extend_from_slice(data);
    }
    body[1] = ((len as usize + 1) * items.len() + 4) as u8;
    let chk = checksum(&body);
    let mut p = vec![0xFF, 0xFF];
    p.extend_from_slice(&body);
    p.push(chk);
    p
}

/// 在字节流里找**所有**合法帧（同步读的应答是**连着来**的一串）。
/// 返回 `(ID, 错误码, 数据)` 的列表 —— 顺序就是设备应答的顺序。
pub fn find_all_frames(buf: &[u8], sent: &[u8]) -> Vec<(u8, u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 4 < buf.len() {
        if buf[i] == 0xFF && buf[i + 1] == 0xFF && buf[i + 2] != 0xFF {
            let id = buf[i + 2];
            let len = buf[i + 3] as usize;
            if len >= 2 {
                let end = i + 4 + len;
                if end <= buf.len() && checksum(&buf[i + 2..end - 1]) == buf[end - 1] {
                    if &buf[i..end] == sent {
                        i += 1;
                        continue; // 自己的回声
                    }
                    out.push((id, buf[i + 4], buf[i + 5..end - 1].to_vec()));
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}
