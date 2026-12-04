//! **WebSocket 协议**（RFC 6455）—— 只管"帧怎么编、怎么解"，不碰网络。
//!
//! ⭐ **为什么自己写**：`webd` 是**零依赖**的（只用 `std`）——
//!    这是整套东西的一个取舍（见 [09-软件架构]）：**不为一个功能去引一个生态**。
//!    而 WebSocket 的服务端其实只要三样：**SHA-1 · base64 · 帧的编解码**。
//!    ⚠️ `std` 里没有 SHA-1，所以这里手写一个（有 RFC 的测试向量钉着）。
//!
//! ⭐⭐ **为什么这一层值得单独放 `core/`**：
//!    它**在宿主机上跑得完**（纯字节进、纯字节出），所以帧的边界、掩码、
//!    分片、超长这些**最容易写错的地方能单测**，不用上板。
//!    🔁 MCU 类比：这就是"协议编解码"那一层 —— 和串口/网卡无关，只和字节有关。
//!
//! ── 这条协议将来要**跑在两个载体上**（同一段代码、不同网卡）──────────
//!    · WiFi 上：`ws://<板子的 WiFi IP>:8080/ws`
//!    · USB gadget 网卡上：`ws://<板子的 USB IP>:8080/ws`（同一个 webd、同一个端口）
//!    ⭐ 于是"两套兼容"不是靠约定，是**因为它们本来就是同一条路**。
//!
//! ── 服务端要守的规矩（RFC 6455，⛔ 违反哪条都会被对端判成协议错误）──
//!    ① **客户端发来的帧必须带掩码**，服务端要解掉；服务端发出去的**不许带掩码**
//!    ② **控制帧**（ping/pong/close）不许分片，载荷 ≤ 125 字节
//!    ③ `RSV1/2/3` 必须是 0（我们不用扩展）
//!    ④ 长度有三种编法：≤125 直接写、126 → 后跟 u16、127 → 后跟 u64

/// RFC 6455 §1.3 钉死的那个 GUID（拼在 client key 后面再 SHA-1）
pub const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// 一条消息的**上限**。超过就报错，**不是**继续吃到内存满。
///
/// ⭐ 这是"**稳定**"的一部分：一条畸形/恶意的长度字段不能把进程拖垮。
///    （我们自己的载荷是"一行 key=value"，1 MiB 富余得多。）
pub const MAX_MESSAGE: usize = 1 << 20;

/// 解析/校验失败。
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum WsError {
    /// `RSV1/2/3` 不是 0（我们不协商任何扩展）
    ReservedBits,
    /// 客户端帧**没带掩码** —— RFC 规定必须带
    NotMasked,
    /// 控制帧不许分片
    FragmentedControl,
    /// 控制帧载荷 > 125
    ControlTooLong,
    /// 长度超过 [`MAX_MESSAGE`]
    TooLarge,
    /// 不认识的 opcode
    BadOpcode(u8),
    /// 文本帧不是合法 UTF-8
    BadUtf8,
    /// 分片序列乱了（没开头就收到 continuation）
    BadFragment,
}

/// 一个 WebSocket 帧（我们关心的那几种）。
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Frame {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    /// 关闭，带状态码和原因（RFC 的 close 帧载荷就是这个）
    Close(u16, String),
}

impl Frame {
    /// 关帧的状态码（close 里没有载荷时按 RFC 当 1005 "没状态"）
    pub fn close_code(&self) -> u16 {
        match self {
            Frame::Close(c, _) => *c,
            _ => 1005,
        }
    }
    fn opcode(&self) -> u8 {
        match self {
            Frame::Text(_) => 0x1,
            Frame::Binary(_) => 0x2,
            Frame::Close(..) => 0x8,
            Frame::Ping(_) => 0x9,
            Frame::Pong(_) => 0xA,
        }
    }
    fn payload(&self) -> Vec<u8> {
        match self {
            Frame::Text(s) => s.as_bytes().to_vec(),
            Frame::Binary(b) | Frame::Ping(b) | Frame::Pong(b) => b.clone(),
            Frame::Close(code, reason) => {
                let mut v = code.to_be_bytes().to_vec();
                v.extend_from_slice(reason.as_bytes());
                v
            }
        }
    }
    // ⚠️ 这里原来有个 `fn is_control(&self)`（判 Close/Ping/Pong）—— **2026-12-04 删了**：
    //    **一次都没被调用过**（解码那边判的是 `opcode & 0x08`，见下面的 `Decoder`）。
    //    ⛔ 一个没人用的"判据"比没有更坏：它看着像在管事，其实什么都没管。
}

/// **服务端 → 客户端**：编码一个帧。⚠️ **不带掩码**（RFC：服务端不许加掩码）。
pub fn encode(f: &Frame) -> Vec<u8> {
    encode_maybe_masked(f, None)
}

/// **客户端 → 服务端**：编码一个带掩码的帧。
///
/// ⭐ 存在的理由有两个：**单测要用它**（服务端解的是带掩码的帧），
/// 而将来要写客户端（比如宿主机侧的采集程序）也用它。
pub fn encode_client(f: &Frame, mask: [u8; 4]) -> Vec<u8> {
    encode_maybe_masked(f, Some(mask))
}

fn encode_maybe_masked(f: &Frame, mask: Option<[u8; 4]>) -> Vec<u8> {
    let payload = f.payload();
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | f.opcode()); // FIN=1（我们不分片发）
    let mbit = if mask.is_some() { 0x80u8 } else { 0 };
    match payload.len() {
        n if n <= 125 => out.push(mbit | n as u8),
        n if n <= 0xFFFF => {
            out.push(mbit | 126);
            out.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            out.push(mbit | 127);
            out.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    match mask {
        Some(m) => {
            out.extend_from_slice(&m);
            for (i, b) in payload.iter().enumerate() {
                out.push(b ^ m[i % 4]);
            }
        }
        None => out.extend_from_slice(&payload),
    }
    out
}

/// 解帧的**进行中状态**：分片要跨帧拼起来，所以要留一点状态。
#[derive(Default)]
pub struct Decoder {
    /// 分片消息拼到一半的内容（`Some` = 正在拼）
    frag: Option<(u8, Vec<u8>)>, // (opcode, 累计载荷)
}

impl Decoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// 从 `buf` 里**尽力**取一个完整的帧。
    ///
    /// * `Ok(None)` —— 还不够一个完整帧（**继续读**，`buf` 里的字节原样留着）
    /// * `Ok(Some(f))` —— 取到了，**已从 `buf` 里消费掉**那些字节
    /// * `Err(e)` —— 协议错误（调用方应该回一个 close 然后断开）
    ///
    /// ⚠️⚠️ **"没读全"和"读错了"必须分开**（这个仓库反复踩的那条）：
    ///    前者是 `Ok(None)`（正常，等着就行），后者是 `Err`（**不能当没事**）。
    pub fn decode(&mut self, buf: &mut Vec<u8>) -> Result<Option<Frame>, WsError> {
        if buf.len() < 2 {
            return Ok(None);
        }
        let b0 = buf[0];
        let fin = b0 & 0x80 != 0;
        if b0 & 0x70 != 0 {
            return Err(WsError::ReservedBits);
        }
        let opcode = b0 & 0x0F;
        let masked = buf[1] & 0x80 != 0;
        // ① 客户端发来的**必须带掩码**（RFC 5.1）
        if !masked {
            return Err(WsError::NotMasked);
        }
        let len7 = (buf[1] & 0x7F) as usize;
        let mut off = 2;
        let payload_len: usize = match len7 {
            126 => {
                if buf.len() < off + 2 {
                    return Ok(None);
                }
                let v = u16::from_be_bytes([buf[off], buf[off + 1]]) as usize;
                off += 2;
                v
            }
            127 => {
                if buf.len() < off + 8 {
                    return Ok(None);
                }
                let mut a = [0u8; 8];
                a.copy_from_slice(&buf[off..off + 8]);
                let v = u64::from_be_bytes(a);
                off += 8;
                if v > MAX_MESSAGE as u64 {
                    return Err(WsError::TooLarge);
                }
                v as usize
            }
            n => n,
        };
        if payload_len > MAX_MESSAGE {
            return Err(WsError::TooLarge);
        }
        let is_control = opcode & 0x08 != 0;
        // ② 控制帧不许分片、载荷 ≤ 125
        if is_control {
            if !fin {
                return Err(WsError::FragmentedControl);
            }
            if payload_len > 125 {
                return Err(WsError::ControlTooLong);
            }
        }
        if buf.len() < off + 4 + payload_len {
            return Ok(None); // 还没读全（掩码键 4 字节 + 载荷）
        }
        let mask = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
        off += 4;
        let mut payload = buf[off..off + payload_len].to_vec();
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        buf.drain(..off + payload_len);

        // ③ 控制帧：直接交付（可以插在分片中间）
        match opcode {
            0x8 => {
                let (code, reason) = if payload.len() >= 2 {
                    (u16::from_be_bytes([payload[0], payload[1]]),
                     String::from_utf8_lossy(&payload[2..]).to_string())
                } else {
                    (1005, String::new())
                };
                return Ok(Some(Frame::Close(code, reason)));
            }
            0x9 => return Ok(Some(Frame::Ping(payload))),
            0xA => return Ok(Some(Frame::Pong(payload))),
            _ => {}
        }

        // ④ 数据帧：可能分片
        match opcode {
            0x0 => {
                // continuation：必须有一个开了头的分片
                let (op, mut acc) = self.frag.take().ok_or(WsError::BadFragment)?;
                acc.extend_from_slice(&payload);
                if acc.len() > MAX_MESSAGE {
                    return Err(WsError::TooLarge);
                }
                if fin {
                    return self.finish(op, acc).map(Some);
                }
                self.frag = Some((op, acc));
                Ok(None)
            }
            0x1 | 0x2 => {
                if self.frag.is_some() {
                    return Err(WsError::BadFragment); // 上一段还没拼完又来一个开头
                }
                if fin {
                    return self.finish(opcode, payload).map(Some);
                }
                self.frag = Some((opcode, payload));
                Ok(None)
            }
            other => Err(WsError::BadOpcode(other)),
        }
    }

    fn finish(&self, opcode: u8, payload: Vec<u8>) -> Result<Frame, WsError> {
        match opcode {
            0x1 => String::from_utf8(payload)
                .map(Frame::Text)
                .map_err(|_| WsError::BadUtf8),
            _ => Ok(Frame::Binary(payload)),
        }
    }
}

// ── 握手 ────────────────────────────────────────────────────────────

/// 算出 `Sec-WebSocket-Accept`：`base64(sha1(client_key + GUID))`。
///
/// 🧪 RFC 6455 §1.3 那个例子钉在测试里：
///    `dGhlIHNhbXBsZSBub25jZQ==` → `s3pPLMBiTxaQ9kYGzzhZRbK+xOo=`
pub fn accept_key(client_key: &str) -> String {
    let mut s = String::with_capacity(client_key.len() + WS_GUID.len());
    s.push_str(client_key);
    s.push_str(WS_GUID);
    b64_encode(&sha1(s.as_bytes()))
}

// ── SHA-1（`std` 里没有，自己写；有 RFC 向量钉着）────────────────────

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut msg = data.to_vec();
    let bitlen = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());

    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for i in 0..5 {
        out[i * 4..i * 4 + 4].copy_from_slice(&h[i].to_be_bytes());
    }
    out
}

/// 标准 base64（带 `=` 填充）。`webd` 那边已有解码，这里补一个编码。
///
/// ⚠️ 公开它有个具体用处：**浏览器的 `new WebSocket()` 不许加请求头**，
///    所以 WS 的鉴权只能走查询串 —— 服务端要用它把凭据编成 `token=`。
pub fn b64_encode(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let x = ((c[0] as u32) << 16)
            | ((*c.get(1).unwrap_or(&0) as u32) << 8)
            | (*c.get(2).unwrap_or(&0) as u32);
        out.push(T[((x >> 18) & 63) as usize] as char);
        out.push(T[((x >> 12) & 63) as usize] as char);
        out.push(if c.len() > 1 { T[((x >> 6) & 63) as usize] as char } else { '=' });
        out.push(if c.len() > 2 { T[(x & 63) as usize] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn sha1_对上_rfc_的向量() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        // 56 字节那条专门试"补位要跨块"（长度刚好卡在 56）
        assert_eq!(
            hex(&sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        // 一百万個 'a'（RFC 那条长的）—— 确认跨很多块也对
        assert_eq!(
            hex(&sha1(&vec![b'a'; 1_000_000])),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
    }

    #[test]
    fn base64_编码对() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        assert_eq!(b64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(b64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(b64_encode(b"foobar"), "Zm9vYmFy");
    }

    /// ⭐ 握手那一句：**RFC 6455 §1.3 的原例子**。
    /// 键不对 = 浏览器/客户端直接拒绝连接，而且报错很难看出是这儿。
    #[test]
    fn 握手_accept_key_对上_rfc_的例子() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn 文本帧_来回一趟没变() {
        let f = Frame::Text("hello 世界".into());
        let masked = encode_client(&f, [1, 2, 3, 4]);
        let mut d = Decoder::new();
        let got = d.decode(&mut masked.clone()).unwrap().unwrap();
        assert_eq!(got, f);
        // ⚠️ 解完之后 buf 要**真的空**（不然下一帧会从残渣开始读）
        let mut b = masked;
        let _ = d.decode(&mut b).unwrap();
        assert!(b.is_empty());
    }

    /// ⭐⭐ **"没读全"必须是 `Ok(None)`，不是错** ——
    /// 网络上一个帧会分好几次到，这条错了就会"偶发地断连"。
    #[test]
    fn 一帧分几次喂进来也算得对() {
        let f = Frame::Text("分片喂进来也要认".into());
        let full = encode_client(&f, [9, 8, 7, 6]);
        for cut in 1..full.len() {
            let mut d = Decoder::new();
            let mut buf = full[..cut].to_vec();
            assert_eq!(d.decode(&mut buf).unwrap(), None, "只喂 {cut} 字节时不该出帧");
            buf.extend_from_slice(&full[cut..]);
            assert_eq!(d.decode(&mut buf).unwrap(), Some(f.clone()), "补齐后要出帧");
        }
    }

    #[test]
    fn 长度的三种编法都要对() {
        for n in [0usize, 1, 125, 126, 127, 300, 65535, 65536, 200_000] {
            let f = Frame::Binary(vec![0xAB; n]);
            let wire = encode_client(&f, [4, 3, 2, 1]);
            let mut d = Decoder::new();
            assert_eq!(d.decode(&mut wire.clone()).unwrap(), Some(f), "长度 {n} 出错");
        }
    }

    #[test]
    fn 服务端发的不许带掩码() {
        let wire = encode(&Frame::Text("x".into()));
        assert_eq!(wire[1] & 0x80, 0, "服务端帧不该带掩码位");
    }

    #[test]
    fn 客户端不带掩码要报错() {
        // 手工造一个"没掩码"的帧
        let mut wire = vec![0x81u8, 0x03];
        wire.extend_from_slice(b"abc");
        let mut d = Decoder::new();
        assert_eq!(d.decode(&mut wire), Err(WsError::NotMasked));
    }

    #[test]
    fn 控制帧的规矩() {
        // ping ≤125 正常
        let mut d = Decoder::new();
        assert_eq!(
            d.decode(&mut encode_client(&Frame::Ping(b"hi".to_vec()), [0; 4])).unwrap(),
            Some(Frame::Ping(b"hi".to_vec()))
        );
        // 分片的控制帧 → 错
        let mut w = vec![0x09u8]; // FIN=0, opcode=9(ping)
        w.push(0x80 | 2);
        w.extend_from_slice(&[0, 0, 0, 0]);
        w.extend_from_slice(&[0, 0]);
        let mut d = Decoder::new();
        assert_eq!(d.decode(&mut w), Err(WsError::FragmentedControl));
        // 超长控制帧 → 错
        let mut w = vec![0x89u8, 0x80 | 126];
        w.extend_from_slice(&200u16.to_be_bytes());
        w.extend_from_slice(&[0, 0, 0, 0]);
        w.extend(std::iter::repeat(0).take(200));
        let mut d = Decoder::new();
        assert_eq!(d.decode(&mut w), Err(WsError::ControlTooLong));
    }

    /// ⭐ 超长要**明确报错**，不是"慢慢吃到内存满" —— 这是"稳定"的一部分。
    #[test]
    fn 超长要报错不是吃内存() {
        let mut w = vec![0x82u8, 0x80 | 127];
        w.extend_from_slice(&(MAX_MESSAGE as u64 + 1).to_be_bytes());
        let mut d = Decoder::new();
        assert_eq!(d.decode(&mut w), Err(WsError::TooLarge));
    }

    #[test]
    fn rsv_位不为零要报错() {
        let mut w = vec![0xC1u8, 0x80 | 1, 0, 0, 0, 0, 0]; // RSV1=1
        let mut d = Decoder::new();
        assert_eq!(d.decode(&mut w), Err(WsError::ReservedBits));
    }

    /// ⭐ 分片：文本一条分两段发（我们自己的客户端不分片，但**别人的会**）。
    #[test]
    fn 分片的两段要拼成一条() {
        let mut d = Decoder::new();
        // 第一段：FIN=0, opcode=1(text), "he"
        let mut w = vec![0x01u8, 0x80 | 2];
        w.extend_from_slice(&[0, 0, 0, 0]);
        w.extend_from_slice(b"he");
        assert_eq!(d.decode(&mut w).unwrap(), None, "第一段不该出帧");
        // 第二段：FIN=1, opcode=0(continuation), "llo"
        let mut w2 = vec![0x80u8, 0x80 | 3];
        w2.extend_from_slice(&[0, 0, 0, 0]);
        w2.extend_from_slice(b"llo");
        assert_eq!(d.decode(&mut w2).unwrap(), Some(Frame::Text("hello".into())));
    }

    /// ⭐⭐ **控制帧可以插在分片中间**（RFC 允许）—— 拼到一半不能被打断逻辑。
    #[test]
    fn ping_可以插在分片中间() {
        let mut d = Decoder::new();
        let mut w = vec![0x01u8, 0x80 | 2];
        w.extend_from_slice(&[0, 0, 0, 0]);
        w.extend_from_slice(b"he");
        assert_eq!(d.decode(&mut w).unwrap(), None);
        // 中间来个 ping
        assert_eq!(
            d.decode(&mut encode_client(&Frame::Ping(b"".to_vec()), [0; 4])).unwrap(),
            Some(Frame::Ping(b"".to_vec()))
        );
        // 接着拼完
        let mut w2 = vec![0x80u8, 0x80 | 2];
        w2.extend_from_slice(&[0, 0, 0, 0]);
        w2.extend_from_slice(b"y!");
        assert_eq!(d.decode(&mut w2).unwrap(), Some(Frame::Text("hey!".into())));
    }

    /// 没开头就来 continuation → 错（不能当"半条消息"糊过去）
    #[test]
    fn 没开头就续帧要报错() {
        let mut w = vec![0x80u8, 0x80 | 1];
        w.extend_from_slice(&[0, 0, 0, 0]);
        w.extend_from_slice(b"x");
        let mut d = Decoder::new();
        assert_eq!(d.decode(&mut w), Err(WsError::BadFragment));
    }

    #[test]
    fn 文本帧不是_utf8_要报错() {
        let mut w = vec![0x81u8, 0x80 | 2];
        w.extend_from_slice(&[0, 0, 0, 0]);
        w.extend_from_slice(&[0xFF, 0xFE]);
        let mut d = Decoder::new();
        assert_eq!(d.decode(&mut w), Err(WsError::BadUtf8));
    }
}
