//! **一条 WebSocket 连接**：握手 + 收发循环。
//!
//! 协议本身（帧怎么编怎么解）在 `robot_core::ws` —— **那里能单测，这里只做 IO**。
//! 🔁 MCU 类比：`core::ws` 是"协议编解码"，这里是"把它接到串口/网卡上"。
//!
//! ── 载荷长什么样（⭐ **可扩展**：一行一条，`类型` 开头，后面 `key=value`）──
//!   和服务端另外几处的形状**一样**（`imu.txt` / `servo-panel` 都是这个风格）——
//!   于是"加一种消息"是**加一行类型**，不是改协议。
//!
//!   服务端 → 客户端：
//!     `hello v=1 carrier=<网卡> addr=<本端地址>`      连上就发一条
//!     `pong ts=<回显> srv=<本机毫秒>`                  回客户端的 ping
//!     `err t=<类型> note=unsupported`                  不认识的类型
//!   （以后：`trace ...` 那一类时序消息，加在这儿即可）
//!
//!   客户端 → 服务端：
//!     `ping ts=<毫秒>`      应用层心跳（**和 WS 自己的 Ping 帧是两回事**，两个都支持）
//!     （以后：`sub topic=…` 之类）
//!
//! ── 为什么要有"稳定"的那些动作 ────────────────────────────────────
//!   · **读超时**：不能一条连接卡死一个线程却不自知（WiFi 会静默断）
//!   · **服务端主动心跳**：静默 20 秒就发一个 WS `Ping`，60 秒没动静就断开
//!     —— 对端"看着还在、其实没了"是最难查的一类问题
//!   · **一连接一线程**：和 webd 其余部分一致（局域网单人面板，够用）
//!   · ⚠️ 写不出去（对端不读）**不能让服务端无限攒内存** —— 见下面 `write_frame`

use crate::*;
use robot_core::ws::{self, Decoder, Frame};
use std::time::{Duration, Instant};

/// 静默多久就发一个 WS Ping（keepalive）
const PING_AFTER: Duration = Duration::from_secs(20);
/// 超过这个时间一点动静都没有 → 认定对端没了
const DEAD_AFTER: Duration = Duration::from_secs(60);
/// 读的超时（用来周期性检查上面两条）
const READ_TICK: Duration = Duration::from_secs(5);

pub(crate) fn serve(mut s: TcpStream, key: &str) -> std::io::Result<()> {
    // ── 握手：101 + Sec-WebSocket-Accept ──
    let accept = ws::accept_key(key);
    write!(
        s,
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;
    s.flush()?;
    s.set_read_timeout(Some(READ_TICK))?;

    // ⭐ `carrier` 报的是**这条连接从哪个网卡进来的** ——
    //    将来 WiFi 和 USB gadget 两张网卡并存时，一眼能看出走的是哪条。
    let (laddr, _) = (s.local_addr(), ());
    let addr = laddr
        .map(|a| a.to_string())
        .unwrap_or_else(|_| "?".into());
    let carrier = if addr.starts_with("10.55.0.") {
        "usb" // ⚠️ 这个网段是 USB gadget 那个（约定，见 board/ota/… 和 04-实测数字）
    } else {
        "wifi"
    };
    write_frame(&mut s, &Frame::Text(format!(
        "hello v=1 carrier={carrier} addr={addr}"
    )))?;

    let mut dec = Decoder::new();
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut last_rx = Instant::now();
    let mut pinged_at: Option<Instant> = None;

    loop {
        // ── ① 先看"是不是该心跳 / 该放弃了"（读超时就是为这个回来的）──
        let idle = last_rx.elapsed();
        if idle > PING_AFTER && pinged_at.is_none() {
            write_frame(&mut s, &Frame::Ping(b"keepalive".to_vec()))?;
            pinged_at = Some(Instant::now());
        }
        if idle > DEAD_AFTER {
            eprintln!("webd/ws: {addr} 静默 {} 秒，断开", idle.as_secs());
            let _ = write_frame(&mut s, &Frame::Close(1001, "idle".into()));
            return Ok(());
        }

        // ── ② 读（超时是**正常**的，回去做 ①）──
        match s.read(&mut chunk) {
            Ok(0) => return Ok(()),                       // 对端关了
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                last_rx = Instant::now();
                pinged_at = None;
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => {
                // ⚠️ 对端粗暴断开（RST）在这儿是**常态**（WiFi 上尤其），不当错误刷屏
                if e.kind() != std::io::ErrorKind::ConnectionReset {
                    eprintln!("webd/ws: {addr} 读失败：{e}");
                }
                return Ok(());
            }
        }

        // ── ③ 把缓冲里能解的帧都解出来 ──
        loop {
            match dec.decode(&mut buf) {
                Ok(None) => break, // 还没读全，继续读
                Ok(Some(f)) => match f {
                    Frame::Ping(p) => write_frame(&mut s, &Frame::Pong(p))?,
                    Frame::Pong(_) => {}
                    Frame::Close(code, _) => {
                        // ⭐ 回一个 Close 再走（RFC：不该单方面消失）
                        let _ = write_frame(&mut s, &Frame::Close(code, String::new()));
                        return Ok(());
                    }
                    Frame::Text(t) => {
                        if let Some(reply) = handle_text(&t) {
                            write_frame(&mut s, &Frame::Text(reply))?;
                        }
                    }
                    Frame::Binary(_) => {
                        // ⚠️ 现在用不上二进制；**明确回一句**，别装作收下了
                        write_frame(&mut s, &Frame::Text(
                            "err t=binary note=unsupported".into(),
                        ))?;
                    }
                },
                Err(e) => {
                    // ⭐ 协议错误 → 回 Close(1002) 然后断开（RFC 5.5.1）
                    eprintln!("webd/ws: {addr} 协议错误 {e:?}");
                    let _ = write_frame(&mut s, &Frame::Close(1002, format!("{e:?}")));
                    return Ok(());
                }
            }
        }
    }
}

/// 处理一条**文本消息**（一行 `类型 k=v …`）。返回 `Some(回复)` 时回一条。
///
/// ⭐ **可扩展**：加一种消息 = 在这儿加一个 `match` 分支。
/// ⚠️ 不认识的类型**明确回 `err`**，不是静默吞掉 ——
///    "发了没反应"和"发了但对面不认识"是两件事（这个仓库反复踩的那条）。
fn handle_text(t: &str) -> Option<String> {
    let t = t.trim();
    let mut it = t.split_whitespace();
    let kind = it.next().unwrap_or("");
    let kv = |k: &str| {
        it.clone()
            .find_map(|p| p.strip_prefix(k).and_then(|r| r.strip_prefix('=')))
            .unwrap_or("")
    };
    match kind {
        "ping" => {
            let ts = kv("ts");
            Some(format!("pong ts={ts} srv={}", now_ms()))
        }
        "" => None, // 空行：忽略（不是错误）
        other => Some(format!("err t={other} note=unsupported")),
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// 发一个帧。
///
/// ⚠️ **写失败要当场返回错误、让上层断开** —— 不能"再试一次"：
///    对端不读的时候，攒在 socket 缓冲里的东西会把服务端拖住。
///    ⭐ 这是"稳定"里最容易被忽略的一半：**读的健壮性和写的一样重要**。
fn write_frame(s: &mut TcpStream, f: &Frame) -> std::io::Result<()> {
    let bytes = ws::encode(f);
    s.write_all(&bytes)?;
    s.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_回_pong_并带回显() {
        let r = handle_text("ping ts=12345").unwrap();
        assert!(r.starts_with("pong ts=12345 srv="), "实际：{r}");
    }

    /// ⭐ 不认识的类型要**明确回错**，不能静默吞
    #[test]
    fn 不认识的类型要回错() {
        assert_eq!(handle_text("banana x=1").unwrap(), "err t=banana note=unsupported");
    }

    #[test]
    fn 空行不算错() {
        assert_eq!(handle_text("   "), None);
    }
}
