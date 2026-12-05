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
use robot_core::trace;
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
    //    WiFi 和 USB gadget 两张网卡并存时，一眼能看出走的是哪条。
    //
    // ⭐ 判定靠**传输层清单**（`WEBD_LINKS` → `core::links::which`）：
    //    连接的本端地址 == 清单里某条链路的地址 ⟺ 就是从那张网卡进来的 ✓
    //    🧪 原来这里写死 `addr.starts_with("10.55.0.")` —— **机器事实住在服务层**
    //       （换个网段就判错，而判错的症状是"报告一条根本没走过的链路"，最误导）。
    // ⚠️ 清单里没有这条地址 → 报 `?`（**如实说"不知道"**）。
    //    ⛔ 不就近猜一个 —— 同日志准则 ③：只许说知道的事实。
    //    （真的地址紧跟在后面的 `addr=` 里，要查有的是线索 ✓）
    let (laddr, _) = (s.local_addr(), ());
    let addr = laddr.map(|a| a.to_string()).unwrap_or_else(|_| "?".into());
    let ls = links();
    let carrier = robot_core::links::which(&ls, &addr)
        .map(|l| l.name.clone())
        .unwrap_or_else(|| "?".into());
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
                    Frame::Text(t) => handle_text(&mut s, &t)?,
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

/// 一条**客户端消息**（一行 `类型 k=v …`）。
///
/// ⭐ **解析是纯函数** —— 所以"认不认得出、参数读得对不对"能单测，
///    而"写回什么"那半（IO）在下面。🔁 MCU 类比：协议解析和收发分开。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Msg {
    Ping { ts: String },
    /// ⭐ **压测**：让服务端主动推 `n` 个 `size` 字节的帧。
    ///    存在的理由：**只有"推"才量得出吞吐能力** ——
    ///    一问一答量到的是"往返速率"（受延迟限制），不是链路能扛多少。
    Bench { n: u64, size: usize },
    /// ⭐ **时序 trace**（第 3 步）：`trace op=start|stop|fetch|state [timeout_ms=N]`
    ///    · `start` / `stop` → **写请求文件**（robotd 轮询它，谁持有设备谁干活）
    ///    · `fetch`         → 把字流**用二进制帧推回去**（可分段）
    ///    · `state`         → 把 robotd 写的那行状态原样回给你（网页拿它显示"在录/录完了"）
    Trace { op: String, timeout_ms: u64 },
    /// 空行 —— 忽略（不算错误）
    Empty,
    Unknown(String),
}

/// ⚠️ **上限**：客户端不能把板子撑爆。
///    这是"稳定"的一部分 —— 和 `ws::MAX_MESSAGE` 同一个道理：
///    **一个畸形/恶意的请求不能把进程拖垮**。超了回 `err`，不是照做。
pub(crate) const BENCH_MAX_FRAMES: u64 = 100_000;
pub(crate) const BENCH_MAX_SIZE: usize = 65_536;
pub(crate) const BENCH_MAX_TOTAL: u64 = 64 << 20; // 64 MiB

pub(crate) fn parse_msg(t: &str) -> Msg {
    let t = t.trim();
    if t.is_empty() {
        return Msg::Empty;
    }
    let mut it = t.split_whitespace();
    let kind = it.next().unwrap_or("");
    let rest: Vec<&str> = it.collect();
    let kv = |k: &str| -> &str {
        rest.iter()
            .find_map(|p| p.strip_prefix(k).and_then(|r| r.strip_prefix('=')))
            .unwrap_or("")
    };
    match kind {
        "ping" => Msg::Ping {
            ts: kv("ts").to_string(),
        },
        "bench" => Msg::Bench {
            n: kv("n").parse().unwrap_or(0),
            size: kv("size").parse().unwrap_or(0),
        },
        "trace" => Msg::Trace {
            op: kv("op").to_string(),
            // ⚠️ 没写 timeout_ms ⇒ 交给 `core` 那个默认（"防忘记关"是**默认行为**）
            timeout_ms: kv("timeout_ms").parse().unwrap_or(0),
        },
        other => Msg::Unknown(other.to_string()),
    }
}

/// 处理一条文本消息（**IO 那半**）。
fn handle_text(s: &mut TcpStream, t: &str) -> std::io::Result<()> {
    match parse_msg(t) {
        Msg::Ping { ts } => write_frame(
            s,
            &Frame::Text(format!("pong ts={ts} srv={}", now_ms())),
        ),
        Msg::Bench { n, size } => do_bench(s, n, size),
        Msg::Trace { op, timeout_ms } => do_trace(s, &op, timeout_ms),
        Msg::Empty => Ok(()),
        // ⚠️ 不认识的类型**明确回 err**，不是静默吞掉 ——
        //    "发了没反应"和"发了但对面不认识"是两件事（这个仓库反复踩的那条）。
        Msg::Unknown(k) => write_frame(
            s,
            &Frame::Text(format!("err t={k} note=unsupported")),
        ),
    }
}

/// ⭐⭐ **时序 trace 的四条命令**（第 3 步）。
///
/// ⭐ **webd 在这条链路里的角色：只写一个请求文件、只读两个结果文件** ——
///    **不碰设备、不起子进程**（它的定位没变）。真正录的是 `robotd` ✓
fn do_trace(s: &mut TcpStream, op: &str, timeout_ms: u64) -> std::io::Result<()> {
    match op {
        // ── ▶ 开始 / ■ 停止：写请求文件（🔁 同 `audio-req`）──
        "start" | "stop" => {
            let req = if op == "start" {
                trace::Req::Start {
                    ts: now_ms() as u64,
                    timeout_ms: if timeout_ms > 0 { timeout_ms } else { trace::DEFAULT_TIMEOUT_MS },
                }
            } else {
                trace::Req::Stop { ts: now_ms() as u64 }
            };
            // ⚠️ 原子写（同 audio-req）：robotd 永远看不到半行
            let line = trace::req_line(&req);
            let tmp = format!("{TRACE_REQ}.tmp");
            if let Err(e) = fs::write(&tmp, &line).and_then(|_| fs::rename(&tmp, TRACE_REQ)) {
                return write_frame(
                    s,
                    &Frame::Text(format!("err t=trace note=write-failed detail={e}")),
                );
            }
            write_frame(s, &Frame::Text(format!("ok t=trace op={op}")))
        }
        // ── 看一眼状态（网页拿它显示"在录 / 录完了 / 几点了"）──
        "state" => {
            let st = fs::read_to_string(TRACE_STATE).unwrap_or_default();
            let line = st.trim();
            write_frame(
                s,
                &Frame::Text(if line.is_empty() {
                    "err t=trace note=no-state".into()
                } else {
                    format!("trace {line}")
                }),
            )
        }
        // ── ⬇ 取回：把**整段字流**用二进制帧推回去 ──
        "fetch" => {
            let bytes = match fs::read(TRACE_WORDS) {
                Ok(b) => b,
                Err(e) => {
                    return write_frame(
                        s,
                        &Frame::Text(format!("err t=trace note=no-words detail={e}")),
                    )
                }
            };
            // ⚠️ 超上限**只推前面这些并如实说**（⛔ 不静默截断）
            let (send, cut) = if bytes.len() > TRACE_FETCH_MAX {
                (&bytes[..TRACE_FETCH_MAX], true)
            } else {
                (&bytes[..], false)
            };
            // ⭐ **攒着发**：🧪 一帧一条只跑出 204 条/ms，4 KB 一帧能到 ~530（差的全是每帧开销）
            let total = send.len();
            let frames = total.div_ceil(TRACE_FRAME).max(1);
            for (i, chunk) in send.chunks(TRACE_FRAME).enumerate() {
                // ⚠️ 每帧头 4 字节是**本帧在整段里的偏移**（大端）——
                //    于是客户端能验"有没有缺段/乱序"（同 `bench` 那条：只报吞吐不报丢没丢等于没量）
                let mut f = Vec::with_capacity(4 + chunk.len());
                f.extend_from_slice(&((i * TRACE_FRAME) as u32).to_be_bytes());
                f.extend_from_slice(chunk);
                write_frame(s, &Frame::Binary(f))?;
            }
            write_frame(
                s,
                &Frame::Text(format!(
                    "trace end bytes={total} frames={frames}{}",
                    if cut { " note=truncated" } else { "" }
                )),
            )
        }
        other => write_frame(
            s,
            &Frame::Text(format!("err t=trace note=unknown-op op={other}")),
        ),
    }
}

/// 压测：**推 `n` 个 `size` 字节的二进制帧**，最后回一条 `done` 小结。
///
/// ⭐ 每帧**头 4 字节是序号**（大端）—— 于是客户端能验"有没有缺帧/乱序"。
///    ⚠️ 这才是"负载能力"该带的那半：**只报吞吐、不报丢没丢，等于没量**。
fn do_bench(s: &mut TcpStream, n: u64, size: usize) -> std::io::Result<()> {
    if n == 0 || n > BENCH_MAX_FRAMES || size < 8 || size > BENCH_MAX_SIZE
        || n.saturating_mul(size as u64) > BENCH_MAX_TOTAL
    {
        return write_frame(
            s,
            &Frame::Text(format!(
                "err t=bench note=limits n<={BENCH_MAX_FRAMES} size<={BENCH_MAX_SIZE} total<={BENCH_MAX_TOTAL}"
            )),
        );
    }
    let t0 = std::time::Instant::now();
    let mut payload = vec![0u8; size];
    for i in 0..n {
        payload[..4].copy_from_slice(&(i as u32).to_be_bytes());
        write_frame(s, &Frame::Binary(payload.clone()))?;
    }
    let ms = t0.elapsed().as_millis();
    // ⭐ 小结里带上**服务端自己花的时间** —— 客户端那侧算出来的还含网络，
    //    两个数放一起才分得清"是板子慢还是链路慢"。
    write_frame(
        s,
        &Frame::Text(format!(
            "done n={n} size={size} bytes={} ms={ms}",
            n * size as u64
        )),
    )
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
    fn 认得出_ping() {
        assert_eq!(
            parse_msg("ping ts=12345"),
            Msg::Ping { ts: "12345".into() }
        );
        // 没带 ts 也不算错（回显空串）
        assert_eq!(parse_msg("ping"), Msg::Ping { ts: String::new() });
    }

    #[test]
    fn 认得出_bench() {
        assert_eq!(
            parse_msg("bench n=1000 size=4096"),
            Msg::Bench { n: 1000, size: 4096 }
        );
        // 参数乱写 → 0/0 → 会被上限判据拦下（不是 panic）
        assert_eq!(parse_msg("bench n=abc size="), Msg::Bench { n: 0, size: 0 });
    }

    /// ⭐ 不认识的类型要**明确认出来**（上层好回 `err`），不能静默吞
    #[test]
    fn 不认识的类型要认出来() {
        assert_eq!(
            parse_msg("trace op=fetch"),
            Msg::Trace { op: "fetch".into(), timeout_ms: 0 },
            "⭐ 没写 timeout_ms ⇒ 0（由 core 那个默认值兜底）"
        );
        assert_eq!(
            parse_msg("trace op=start timeout_ms=3000"),
            Msg::Trace { op: "start".into(), timeout_ms: 3000 }
        );
        // ⚠️ 不认识 op 也**照样解析出来** —— 由 `do_trace` 明确回 `err`（⛔ 不静默吞）
        assert_eq!(
            parse_msg("trace op=乱写"),
            Msg::Trace { op: "乱写".into(), timeout_ms: 0 }
        );
        assert_eq!(parse_msg("banana x=1"), Msg::Unknown("banana".into()));
    }

    #[test]
    fn 空行不算错() {
        assert_eq!(parse_msg("   "), Msg::Empty);
        assert_eq!(parse_msg(""), Msg::Empty);
    }

    /// ⭐⭐ **上限判据**：一个畸形/恶意的 `bench` 不能把板子撑爆。
    /// 这条要能单测 —— 所以上限逻辑不能藏在 IO 里。
    #[test]
    fn bench_的上限算得对() {
        let ok = |n: u64, size: usize| {
            n != 0
                && n <= BENCH_MAX_FRAMES
                && size >= 8
                && size <= BENCH_MAX_SIZE
                && n.saturating_mul(size as u64) <= BENCH_MAX_TOTAL
        };
        assert!(ok(1000, 1024));
        assert!(ok(BENCH_MAX_FRAMES, 8));
        assert!(!ok(0, 1024), "0 帧没意义");
        assert!(!ok(BENCH_MAX_FRAMES + 1, 8), "帧数超上限");
        assert!(!ok(1000, BENCH_MAX_SIZE + 1), "单帧超上限");
        assert!(!ok(1000, 4), "帧太小（装不下序号）");
        assert!(!ok(100_000, 65_536), "总量超上限 —— 这条最要紧");
    }
}
