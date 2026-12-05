//! **时序 trace**：线上记录格式 + VCD 写出。
//!
//! > 方案见 [docs/VCD与LOG调试工具-方案.md]。这一层是**纯逻辑** ——
//! > 编码、解码、VCD 排版都在这里，**宿主机单测**；板上只负责"把记录写出来"。
//!
//! ── ⭐ 为什么编码和解码住同一个文件 ──────────────────────────────
//! 🔁 同 [`crate::panel`] 那条：**契约的产出侧和解析侧住在一起，就不可能悄悄漂开**。
//!    这里更进一步 —— 连 VCD 排版也在这儿，于是
//!    **"板上发的是什么"和"上位机看到的是什么"是同一份代码说了算**。
//!
//! ── 📦 线上格式：**定长 12 字节**
//! ```text
//!   [0]    kind  u8      1=HDR 2=TS 3=VAL 4=END
//!   [1]    sid   u8      信号号（HDR 里放版本号；END 里放标志位）
//!   [2..4] aux   u16 LE  备用（HDR=信号个数；END=丢弃条数）
//!   [4..12] value u64 LE ⭐ **时间戳 / 数值都是 64 位**
//! ```
//!
//! ⭐ **为什么定长**：一段采集**可能在任何地方被截断**（拔线、超时、进程被杀）。
//!    定长 ⇒ 尾巴上不满 12 字节的那一截**一眼认得出来**，直接丢，
//!    ⛔ 不用去猜"这个字段到底还有没有下文"。
//!
//! ⭐⭐ **为什么时间戳是 64 位（而不是照抄参考实现的 32 位紧凑字）**：
//!    参考那套是为 **MCU 的 ISR** 设计的（往 32 位寄存器里塞、FIFO 只有 1792 B、
//!    还要和 LOG 共用一个 24 MHz 计数器）。**那些约束我们一个都没有** ——
//!    我们是 Linux 进程写文件。用 32 位微秒的话 71.6 分钟就回绕，
//!    而**回绕在 VCD 里是"时间轴倒退"** —— GTKWave 对它是**画错但不报错** ✗。
//!    多花 200 B/s（≈链路的 0.014%）换掉这一整类失败模式，值。
//!
//! ── ⏱ 时间基准（见方案的 §3.2.1）
//!    · 一律 **`CLOCK_MONOTONIC_RAW`**（真实流逝，不被 NTP 校正）
//!    · ⛔ **绝不用墙钟** —— 这块板的 RTC 是坏的（读出来 2017 年），NTP 还会跳它
//!    · ⚠️ **睡眠期间 `MONOTONIC_RAW` 不走** ⇒ 时间轴会**停**，那不是丢数据，是**睡了**；
//!      所以单独有 `b_suspended` / `w_suspend_us` 两根信号把这件事**说出来**

use std::fmt;

// ── 记录 ────────────────────────────────────────────────────────

/// 一条记录的**类型**。
///
/// ⚠️ 数值是**线上编码**（`kind as u8`）—— 改它们就是改协议，得同时改解码侧和既有数据。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    /// 流头：版本 + **信号表指纹** + 信号个数。⭐ 一条流**有且只有一条**，在最前面。
    Hdr = 1,
    /// 时间锚：`value` = 距采集起点的**微秒**。之后的值都记在这条之后。
    Ts = 2,
    /// 一次**取值变化**：`sid` + `value`。
    Val = 3,
    /// 流尾：**对账用** —— 写了多少条、丢了多少条、为什么停。
    End = 4,
}

impl Kind {
    pub fn from_u8(b: u8) -> Option<Kind> {
        match b {
            1 => Some(Kind::Hdr),
            2 => Some(Kind::Ts),
            3 => Some(Kind::Val),
            4 => Some(Kind::End),
            _ => None, // ⛔ 不认识就是不认识，别猜（见 decode 的注释）
        }
    }
}

/// `END` 里 `sid` 那一个字节的**标志位**。
pub mod end_flag {
    /// 到**超时**自动停的（不是人按的停止）
    pub const TIMEOUT: u8 = 1 << 0;
    /// 到**缓冲上限**停的 —— ⚠️ 这时 `aux` 里是"想写但没写的条数"
    pub const FULL: u8 = 1 << 1;
}

/// 一条记录。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rec {
    pub kind: Kind,
    /// 信号号（`Hdr` 里是协议版本；`End` 里是标志位）
    pub sid: u8,
    /// 备用字段（`Hdr`=信号个数 · `End`=丢弃条数 · 其余=0）
    pub aux: u16,
    /// 时间戳（µs）或数值
    pub value: u64,
}

/// ⭐ 定长。改它 = 改协议。
pub const REC_LEN: usize = 12;

/// 线上协议版本。⚠️ 不兼容的改动要**加这个数**，让上位机能明确说"这个版本我不认识"。
pub const PROTO_VER: u8 = 1;

impl Rec {
    /// 时间锚（距采集起点的微秒）
    pub fn ts(us: u64) -> Rec {
        Rec { kind: Kind::Ts, sid: 0, aux: 0, value: us }
    }
    /// 一次取值变化
    pub fn val(sid: u8, v: u64) -> Rec {
        Rec { kind: Kind::Val, sid, aux: 0, value: v }
    }
    /// 流头
    pub fn hdr(table_hash: u64) -> Rec {
        Rec {
            kind: Kind::Hdr,
            sid: PROTO_VER,
            aux: SIGNALS.len() as u16,
            value: table_hash,
        }
    }
    /// 流尾（对账）
    pub fn end(written: u64, dropped: u16, flags: u8) -> Rec {
        Rec { kind: Kind::End, sid: flags, aux: dropped, value: written }
    }
}

/// 写一条记录（**唯一**的编码处）
pub fn encode(r: &Rec, out: &mut Vec<u8>) {
    out.push(r.kind as u8);
    out.push(r.sid);
    out.extend_from_slice(&r.aux.to_le_bytes());
    out.extend_from_slice(&r.value.to_le_bytes());
}

/// 解码的结果。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Decoded {
    pub recs: Vec<Rec>,
    /// ⚠️ **没能解出来的尾巴**（字节数）—— 截断的那一截，**或者**遇到不认识的东西就停在那儿。
    ///    ⛔ 绝不猜：解不出来就是解不出来，把**从哪儿开始没解出来**报出去。
    pub tail: usize,
}

/// 把一段字节解成记录。
///
/// ⚠️ **两种"停"都算在 `tail` 里**：
///    · 结尾不满 12 字节（**截断** —— 一段采集本来就可能在任何地方断）
///    · 遇到不认识的 `kind`（**协议不对/字节错位** —— 从这里往后全不信）
pub fn decode(buf: &[u8]) -> Decoded {
    let mut d = Decoded::default();
    let mut i = 0;
    while i + REC_LEN <= buf.len() {
        let b = &buf[i..i + REC_LEN];
        let Some(kind) = Kind::from_u8(b[0]) else {
            break; // ⛔ 不认识 → 就此打住，别硬解
        };
        d.recs.push(Rec {
            kind,
            sid: b[1],
            aux: u16::from_le_bytes([b[2], b[3]]),
            value: u64::from_le_bytes([
                b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11],
            ]),
        });
        i += REC_LEN;
    }
    d.tail = buf.len() - i;
    d
}

// ── 信号表 ──────────────────────────────────────────────────────

/// 信号在 VCD 里的**类型**（决定 `$var` 的位宽和怎么发值）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SigKind {
    /// ⭐ **事件**：VCD 里是一根 1 位线，**在它的时刻拉高、下一个时刻回落** —— 看的是"**什么时候**"
    Event,
    /// 1 位开关
    Bit,
    U16,
    U24,
}

impl SigKind {
    /// `$var` 的位宽
    pub fn width(self) -> u32 {
        match self {
            SigKind::Event | SigKind::Bit => 1,
            SigKind::U16 => 16,
            SigKind::U24 => 24,
        }
    }
}

/// 一根信号。
#[derive(Clone, Copy, Debug)]
pub struct Signal {
    pub name: &'static str,
    pub kind: SigKind,
}

/// ⭐⭐ **信号表就是"契约"** —— 板上和上位机用的是**同一份 const**（两边都是 Rust），
///    所以**不存在参考实现那个"标签表对不上"的失败模式**。
///
/// ⚠️ 顺序 = 信号号（1 起）。**只能在末尾追加**，⛔ 中间插一个会让所有旧记录错位
///    —— 而表指纹（[`table_hash`]）会当场把这件事抓出来。
pub const SIGNALS: &[Signal] = &[
    // ── 节拍 ──
    Signal { name: "t_tick", kind: SigKind::Event },
    // ── 每拍的量（µs，24 位够：16.7 s）——
    //    ⭐ 四段拆分是最值钱的四个：没有它们只看到"这拍慢"，看不到"慢在读还是慢在写"
    Signal { name: "w_period_us", kind: SigKind::U24 },
    Signal { name: "w_work_us", kind: SigKind::U24 },
    Signal { name: "w_read_us", kind: SigKind::U24 },
    Signal { name: "w_calc_us", kind: SigKind::U24 },
    Signal { name: "w_write_us", kind: SigKind::U24 },
    // ⚠️ 名字别和下面的 `w_suspend_us` 混：这个循环**自己**的空闲段，那个是**系统睡眠**
    Signal { name: "w_idle_us", kind: SigKind::U24 },
    // ── 状态位 ──
    Signal { name: "b_all_missing", kind: SigKind::Bit },
    Signal { name: "b_release", kind: SigKind::Bit },
    Signal { name: "b_suspended", kind: SigKind::Bit },
    // ── 计数 ──
    Signal { name: "s_missed", kind: SigKind::U16 },
    Signal { name: "s_writes", kind: SigKind::U16 },
    // ── 睡眠：这次睡了多久（从 CLOCK_BOOTTIME 差值算）──
    Signal { name: "w_suspend_us", kind: SigKind::U24 },
];

/// 信号号 → 定义（**1 起**；0 不是信号）
pub fn signal(sid: u8) -> Option<&'static Signal> {
    if sid == 0 {
        return None;
    }
    SIGNALS.get(sid as usize - 1)
}

/// 信号表的**指纹** —— 用来抓"表变了但旧数据还在"。
///
/// ⭐ 思路照参考实现的 `table_hash`：**表对不上就拒绝，绝不拿错表去解**
///    （错了的解出来的值"看着完全合理"，比缺字段危险得多）。
pub fn table_hash() -> u64 {
    // FNV-1a 64 —— 够用，而且**没有依赖**
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |b: u8| {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    };
    mix(SIGNALS.len() as u8);
    for (i, s) in SIGNALS.iter().enumerate() {
        mix((i + 1) as u8);
        mix(s.kind.width() as u8);
        for b in s.name.as_bytes() {
            mix(*b);
        }
        mix(0); // 名字之间的分隔，防"ab"+"c" 和 "a"+"bc" 撞上
    }
    h
}

// ── VCD 写出 ────────────────────────────────────────────────────

/// 写出时可能出的错。
///
/// ⭐ **这几条都是"宁可不写，也不写错"**：
///    一个看起来正常、其实时间轴倒着走的 VCD，比一个打不开的 VCD 坏得多。
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Error {
    /// 时间戳比上一条小 —— ⚠️ VCD 时间轴**只许递增**，倒着走 GTKWave 会**画错但不报错**
    TimeWentBackwards { prev: u64, got: u64 },
    /// 信号号不在表里
    UnknownSid(u8),
    /// 表指纹对不上 —— ⛔ **拒绝解**（拿错表解出来的值看着完全合理，最危险）
    HashMismatch { want: u64, got: u64 },
    /// 协议版本不认识
    BadVersion(u8),
    /// 流头之前就来了数据
    MissingHeader,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::TimeWentBackwards { prev, got } => {
                write!(f, "时间戳倒退了：上一条 {prev} µs，这条 {got} µs")
            }
            Error::UnknownSid(s) => write!(f, "信号号 {s} 不在信号表里"),
            Error::HashMismatch { want, got } => write!(
                f,
                "信号表指纹对不上（本机 {want:#018x}，数据来自 {got:#018x}）—— 拒绝用错表解"
            ),
            Error::BadVersion(v) => write!(f, "协议版本 {v} 不认识（本机 {PROTO_VER}）"),
            Error::MissingHeader => write!(f, "流头（HDR）之前就来了数据"),
        }
    }
}

/// ⭐ **VCD 写出器**。
///
/// ⭐⭐ **`new()` 一调用就把整个头写完**（`$var` 声明齐、`$enddefinitions` 收尾），
///    之后 `push` 只**追加** `#<时间>` 和取值变化。
///    ⇒ 这样**一个正在长大的文件**也能被 viewer 打开（reload 一下就看见新的）——
///      ⛔ 反过来说：**头必须一次成型，不能边采边补信号**（方案 §3.3）。
pub struct Vcd {
    out: String,
    /// 上一次写的时刻（µs）—— 只许递增
    last_us: Option<u64>,
    /// 当前还**拉高着**的事件信号（到下一个时刻要回落）
    raised: Vec<u8>,
    /// 上一拍的取值（**只在值变了才写** —— VCD 本来就是"值变化转储"）
    last_val: Vec<u64>,
    /// 表头校验过了没
    header_ok: bool,
    /// `END` 那条（对账用）—— 上位机读完拿它报数
    pub end: Option<Rec>,
}

/// VCD 的标识码：**可打印 ASCII 33..126**（规范允许的范围），两字符 ⇒ 最多 94² 根。
fn id_code(sid: u8) -> String {
    let i = sid as usize - 1;
    let c0 = 33 + (i % 94) as u8;
    let c1 = 33 + (i / 94) as u8;
    String::from_utf8(vec![c0, c1]).unwrap()
}

impl Default for Vcd {
    fn default() -> Self {
        Vcd::new("trace")
    }
}

impl Vcd {
    pub fn new(scope: &str) -> Vcd {
        let mut out = String::with_capacity(4096);
        // ⚠️ `$timescale` 必须在 `$enddefinitions` **之前**（GTKWave 的硬要求之一）
        out.push_str("$version radxa-platform trace $end\n");
        out.push_str("$timescale 1us $end\n");
        out.push_str(&format!("$scope module {scope} $end\n"));
        for (i, s) in SIGNALS.iter().enumerate() {
            let sid = (i + 1) as u8;
            out.push_str(&format!(
                "$var wire {} {} {} $end\n",
                s.kind.width(),
                id_code(sid),
                s.name
            ));
        }
        out.push_str("$upscope $end\n$enddefinitions $end\n");
        // 初始值：全 0（`$dumpvars` 是标准做法，viewer 靠它知道起点）
        out.push_str("#0\n$dumpvars\n");
        for (i, s) in SIGNALS.iter().enumerate() {
            let sid = (i + 1) as u8;
            let code = id_code(sid);
            if s.kind.width() == 1 {
                out.push_str(&format!("0{code}\n"));
            } else {
                out.push_str(&format!("b0 {code}\n"));
            }
        }
        out.push_str("$end\n");
        Vcd {
            out,
            last_us: None,
            raised: Vec::new(),
            last_val: vec![0; SIGNALS.len()],
            header_ok: false,
            end: None,
        }
    }

    /// 追加一条记录。
    pub fn push(&mut self, r: &Rec) -> Result<(), Error> {
        match r.kind {
            Kind::Hdr => {
                if r.sid != PROTO_VER {
                    return Err(Error::BadVersion(r.sid));
                }
                if r.value != table_hash() {
                    return Err(Error::HashMismatch { want: table_hash(), got: r.value });
                }
                self.header_ok = true;
                Ok(())
            }
            Kind::Ts => {
                if !self.header_ok {
                    return Err(Error::MissingHeader);
                }
                if let Some(prev) = self.last_us {
                    if r.value < prev {
                        return Err(Error::TimeWentBackwards { prev, got: r.value });
                    }
                }
                self.last_us = Some(r.value);
                // ⚠️ 顺序：先把上一段拉高的事件**回落**，再开新的一段
                //    —— 事件在 VCD 里是一个**脉冲**，宽度 = 到下一个时刻
                let raised = std::mem::take(&mut self.raised);
                self.out.push_str(&format!("#{}\n", r.value));
                for sid in raised {
                    self.out.push_str(&format!("0{}\n", id_code(sid)));
                }
                Ok(())
            }
            Kind::Val => {
                if !self.header_ok {
                    return Err(Error::MissingHeader);
                }
                let s = signal(r.sid).ok_or(Error::UnknownSid(r.sid))?;
                let idx = r.sid as usize - 1;
                let code = id_code(r.sid);
                match s.kind {
                    SigKind::Event => {
                        // 每次出现都是一次脉冲（哪怕值没变 —— 事件的意义就是"发生了"）
                        self.out.push_str(&format!("1{code}\n"));
                        if !self.raised.contains(&r.sid) {
                            self.raised.push(r.sid);
                        }
                    }
                    SigKind::Bit => {
                        if self.last_val[idx] != r.value {
                            self.last_val[idx] = r.value;
                            self.out.push_str(&format!("{}{code}\n", if r.value != 0 { 1 } else { 0 }));
                        }
                    }
                    _ => {
                        if self.last_val[idx] != r.value {
                            self.last_val[idx] = r.value;
                            self.out
                                .push_str(&format!("b{:b} {code}\n", r.value));
                        }
                    }
                }
                Ok(())
            }
            Kind::End => {
                self.end = Some(*r);
                Ok(())
            }
        }
    }

    /// 收尾：把还拉高着的事件落下去，返回整段 VCD 文本。
    ///
    /// ⚠️ 落下去要**一个新的时刻**（`last+1` µs）—— 不然波形最后一个脉冲会一直高着，
    ///    看起来像"到采集结束还在发生"。
    pub fn finish(mut self) -> String {
        if let Some(t) = self.last_us {
            if !self.raised.is_empty() {
                let raised = std::mem::take(&mut self.raised);
                self.out.push_str(&format!("#{}\n", t + 1));
                for sid in raised {
                    self.out.push_str(&format!("0{}\n", id_code(sid)));
                }
            }
        }
        self.out
    }

    /// 已经写出来的文本（用于 live 模式边写边吐）
    pub fn text(&self) -> &str {
        &self.out
    }
}

/// 一整段字节 → VCD 文本（**上位机最常用的那个入口**）。
///
/// ⭐ 一路上**遇到任何对不上的就直接返回 Err**，⛔ 不"尽力而为"地画一条假波形。
pub fn to_vcd(bytes: &[u8], scope: &str) -> Result<(String, Decoded), (Error, usize)> {
    let d = decode(bytes);
    let mut v = Vcd::new(scope);
    for (i, r) in d.recs.iter().enumerate() {
        if let Err(e) = v.push(r) {
            return Err((e, i));
        }
    }
    Ok((v.finish(), d))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一段正常的采集：头 + 两拍
    fn sample() -> Vec<u8> {
        let mut b = Vec::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        encode(&Rec::ts(0), &mut b);
        encode(&Rec::val(1, 1), &mut b); // t_tick
        encode(&Rec::val(2, 20000), &mut b); // w_period_us
        encode(&Rec::ts(20000), &mut b);
        encode(&Rec::val(1, 1), &mut b);
        encode(&Rec::val(2, 20005), &mut b);
        encode(&Rec::end(7, 0, 0), &mut b);
        b
    }

    #[test]
    fn 编解码往返一致() {
        let b = sample();
        let d = decode(&b);
        assert_eq!(d.tail, 0, "整段都要解出来");
        assert_eq!(d.recs.len(), 8);
        assert_eq!(d.recs[0].kind, Kind::Hdr);
        assert_eq!(d.recs[1], Rec::ts(0));
        assert_eq!(d.recs[6], Rec::val(2, 20005));
        // 再编一遍，字节要一模一样（编码只有一处，不该有第二个答案）
        let mut again = Vec::new();
        for r in &d.recs {
            encode(r, &mut again);
        }
        assert_eq!(again, b, "编→解→编 必须逐字节相同");
    }

    #[test]
    fn 截断的尾巴要认得出来_不许猜() {
        let mut b = sample();
        b.truncate(b.len() - 5); // 假装采集到一半断了：最后那条 end 只剩 7 字节
        let d = decode(&b);
        assert_eq!(d.tail, 7, "最后那条不满 12 字节 —— 这一截就是没解出来的");
        // ⭐ 关键是：**前面那些照样解出来了**，而且尾巴**明确报出来**
        assert_eq!(d.recs.len(), 7, "前 7 条是完整的");
    }

    #[test]
    fn 不认识的类型就此打住_后面全不信() {
        let mut b = sample();
        b.push(0x7f); // 一个不认识的东西
        b.extend_from_slice(&[0u8; REC_LEN * 3]); // 后面还跟着"看着像数据"的东西
        let d = decode(&b);
        assert_eq!(d.tail, 1 + REC_LEN * 3, "从头一个不认识的地方起，剩下全算没解出来");
        assert_eq!(d.recs.len(), 8, "前面 8 条照样是好的");
    }

    #[test]
    fn 表指纹变了必须拒绝() {
        let mut v = Vcd::new("t");
        let bad = Rec::hdr(table_hash() ^ 1);
        assert_eq!(
            v.push(&bad),
            Err(Error::HashMismatch { want: table_hash(), got: table_hash() ^ 1 })
        );
    }

    #[test]
    fn 协议版本不认识要报出来() {
        let mut v = Vcd::new("t");
        let mut r = Rec::hdr(table_hash());
        r.sid = PROTO_VER + 1;
        assert_eq!(v.push(&r), Err(Error::BadVersion(PROTO_VER + 1)));
    }

    #[test]
    fn 没写头就来数据要报错() {
        let mut v = Vcd::new("t");
        assert_eq!(v.push(&Rec::ts(0)), Err(Error::MissingHeader));
    }

    #[test]
    fn 时间轴倒退要报错() {
        let mut v = Vcd::new("t");
        v.push(&Rec::hdr(table_hash())).unwrap();
        v.push(&Rec::ts(100)).unwrap();
        assert_eq!(
            v.push(&Rec::ts(99)),
            Err(Error::TimeWentBackwards { prev: 100, got: 99 }),
            "⛔ 时间轴倒着走 GTKWave 会画错但不报错 —— 所以我们必须自己拦"
        );
    }

    #[test]
    fn 超过71分钟仍然单调_64位时间戳() {
        // 2^32 µs = 4294.967296 s ≈ 71.58 分钟 —— 32 位到这里就回绕了
        let wrap = 1u64 << 32; // 4294967296
        assert!(wrap > 4_294_967_295, "2^32 已经超出 32 位能表示的范围");
        let mut v = Vcd::new("t");
        v.push(&Rec::hdr(table_hash())).unwrap();
        v.push(&Rec::ts(wrap - 1000)).unwrap();
        v.push(&Rec::ts(wrap + 1000)).unwrap(); // ⭐ 32 位字段在这里会变成"倒退"
        let s = v.finish();
        assert!(s.contains(&format!("#{}", wrap + 1000)), "时间轴要照实写出大数");
        assert!(!s.contains(&format!("#{}", 1000u64)), "⛔ 不许出现回绕后的小数");
    }

    #[test]
    fn 事件是脉冲_到下一个时刻回落() {
        let mut v = Vcd::new("t");
        v.push(&Rec::hdr(table_hash())).unwrap();
        v.push(&Rec::ts(0)).unwrap();
        v.push(&Rec::val(1, 1)).unwrap(); // t_tick 抬起
        v.push(&Rec::ts(20000)).unwrap(); // 下一个时刻 → 应该回落
        let s = v.finish();
        let tick = id_code(1);
        assert!(s.contains(&format!("1{tick}")), "抬起");
        assert!(s.contains(&format!("0{tick}")), "回落");
    }

    #[test]
    fn 值没变就不写_只在变化时发() {
        let mut v = Vcd::new("t");
        v.push(&Rec::hdr(table_hash())).unwrap();
        v.push(&Rec::ts(0)).unwrap();
        v.push(&Rec::val(2, 20000)).unwrap();
        v.push(&Rec::ts(20000)).unwrap();
        v.push(&Rec::val(2, 20000)).unwrap(); // 同一个值，不该再写一行
        let s = v.finish();
        // ⚠️ 二进制写法要**算出来**，别手抄（我第一版手抄成 14 位，数是错的）
        let line = format!("b{:b} {}", 20000, id_code(2));
        assert_eq!(s.matches(&line).count(), 1, "同一个值只该出现一次：{line}");
    }

    #[test]
    fn vcd头必须一次成型() {
        let v = Vcd::new("robotd");
        let head = v.text();
        // ⭐ 三条硬要求之一：`$timescale` 必须在 `$enddefinitions` 之前
        let ts = head.find("$timescale").expect("要有 $timescale");
        let ed = head.find("$enddefinitions").expect("要有 $enddefinitions");
        assert!(ts < ed, "$timescale 必须在 $enddefinitions 之前");
        // ⭐ 而且**头里就得把所有 $var 声明齐** —— 这正是"边写边看"能成立的前提
        assert_eq!(head.matches("$var wire").count(), SIGNALS.len());
    }

    #[test]
    fn vcd的id码必须唯一() {
        let mut seen = std::collections::HashSet::new();
        for i in 1..=SIGNALS.len() as u8 {
            let c = id_code(i);
            assert!(seen.insert(c.clone()), "id 码撞了：{c}");
            // 规范：可打印 ASCII 33..126
            for b in c.bytes() {
                assert!((33..=126).contains(&b), "id 码必须是可打印 ASCII");
            }
        }
    }

    #[test]
    fn 一路解到vcd_正常的那段() {
        let b = sample();
        let (vcd, d) = to_vcd(&b, "robotd").expect("这段是好的，该解出来");
        assert_eq!(d.tail, 0);
        assert!(vcd.contains("$scope module robotd $end"));
        assert!(vcd.contains("t_tick"), "信号名要出现在头里");
        assert!(vcd.starts_with("$version"));
    }

    #[test]
    fn 表变了_同一个sid会指向别的名字() {
        // ⭐ 这条是"为什么要有 table_hash"的说明性测试：
        //    表一改，旧记录的 sid 3 就未必还是 w_work_us 了 ⇒ 靠指纹拒绝，而不是照解
        let h1 = table_hash();
        // 模拟"表变了"：拿一个手工算出来的、不同的指纹
        let h2 = h1.wrapping_add(0x9e37_79b9_7f4a_7c15);
        assert_ne!(h1, h2);
        let mut v = Vcd::new("t");
        assert!(v.push(&Rec::hdr(h2)).is_err(), "指纹不同 ⇒ 拒绝");
    }

    /// ⭐⭐ **负载量一下**（躲开 `make check`，要跑就 `--ignored`）：
    ///    一拍到底发多少条、多少字节；编码一条多少钱。
    ///
    /// ⚠️ 用户 2026-12-05 追问："单位时间 1 ms 内到底能可靠输出多少个 VCD 信号？
    ///    参考 demo 里有实测数据 —— 你把 1 个 word（4 字节）变成了 3 个。"
    ///    ⇒ 这条测试就是**我们这边的那个数**：先量出来，再谈要不要缩。
    #[test]
    #[ignore = "量开销用的，不进 make check（跑法：cargo test -p robot-core -- --ignored --nocapture 负载)"]
    fn 负载_一拍发多少条多少字节() {
        // 造一个**真实的控制拍**：每拍必发的 8 条 + 几个"变了才发"的
        fn one_tick(out: &mut Vec<u8>, t: u64, period: u64, bad: bool) {
            encode(&Rec::ts(t), out);
            encode(&Rec::val(1, 1), out); // t_tick（每拍都发）
            for (i, v) in [
                (2u8, period),          // period
                (3, 3000),              // work
                (4, 1500),              // read
                (5, 800),               // calc
                (6, 600),               // write
                (7, period - 6000),     // idle
            ] {
                encode(&Rec::val(i, v), out);
            }
            if bad {
                encode(&Rec::val(8, 1), out); // all_missing 变了才发
                encode(&Rec::val(11, 10), out);
            }
        }

        let mut plain = Vec::new();
        for i in 0..50 {
            one_tick(&mut plain, i * 20000, 20000, false);
        }
        let mut bads = Vec::new();
        for i in 0..50 {
            one_tick(&mut bads, i * 20000, if i == 10 { 45000 } else { 20000 }, i == 20);
        }
        let n_plain = plain.len() / REC_LEN;
        let n_bads = bads.len() / REC_LEN;

        println!("  ── 我们的负载（50 拍 = 1 秒 @ 50 Hz）──");
        println!("  顺利的 50 拍：{n_plain} 条 · {} 字节 · 每拍 {:.1} 条 / {:.0} 字节",
                 plain.len(), n_plain as f64 / 50.0, plain.len() as f64 / 50.0);
        println!("  有坏拍的 50 拍：{n_bads} 条 · {} 字节 · 每拍 {:.1} 条",
                 bads.len(), n_bads as f64 / 50.0);
        println!("  ⇒ 每秒 ≈ {} 字节（{:.1} KB/s）· 每毫秒 ≈ {:.2} 条 / {:.1} 字节",
                 plain.len(), plain.len() as f64 / 1024.0,
                 n_plain as f64 / 1000.0, plain.len() as f64 / 1000.0);
        println!("  ⇒ 我们是 {REC_LEN} 字节/条（参考实现是 4 字节/条 ⇒ **3 倍**）");

        // 编码一条要多久（宿主机；⚠️ 板上会慢一些，这只是量级）
        let n = 2_000_000;
        let t0 = std::time::Instant::now();
        let mut sink = Vec::with_capacity(n * REC_LEN);
        for i in 0..n {
            encode(&Rec::val((i % 13) as u8 + 1, i as u64), &mut sink);
        }
        let el = t0.elapsed();
        println!("  编码 {n} 条用了 {:?} ⇒ **{:.1} ns/条**（{:.0} 万条/秒，宿主机）",
                 el, el.as_nanos() as f64 / n as f64, n as f64 / el.as_secs_f64() / 1e4);
        println!("  对照：50 Hz 一秒 400 条 ⇒ 编码花 {:.1} µs/秒",
                 400.0 * el.as_nanos() as f64 / n as f64 / 1000.0);

        // ★ 顺手钉一条：**一拍的条数不该悄悄涨上去**（加信号时会被这条提醒）
        assert!(n_plain / 50 <= 13, "回到 8 条/拍上下 —— 涨上去了要看是不是加了信号");
    }

    /// ⭐ 生成一个**给人看的**示例：20 拍正常 + **一拍卡了** + **一拍整拍没读到**。
    ///
    /// ⚠️ 写到 `target/` 里（gitignore 的），**不进版本库** —— 它是产物，不是源码。
    /// 用途：① 拿去给 viewer 看，确认格式真的能用 ② 提前把"看得见坏拍"这件事验掉。
    #[test]
    fn 生成示例vcd_带一个已知的坏拍() {
        let mut b = Vec::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        let mut t = 0u64;
        for i in 0..24 {
            encode(&Rec::ts(t), &mut b);
            encode(&Rec::val(1, 1), &mut b); // t_tick
            // ⭐ 第 12 拍：**故意卡一下**（45 ms，超过 20 ms 的预算）
            let period = if i == 12 { 45000 } else { 20000 };
            encode(&Rec::val(2, period), &mut b);
            encode(&Rec::val(3, if i == 12 { 43000 } else { 3000 }), &mut b);
            encode(&Rec::val(4, 1500), &mut b);
            encode(&Rec::val(5, 800), &mut b);
            encode(&Rec::val(6, 600), &mut b);
            encode(&Rec::val(7, period - 6000), &mut b);
            // ⭐ 第 18 拍：**整拍一台都没读到**
            encode(&Rec::val(8, if i == 18 { 1 } else { 0 }), &mut b);
            encode(&Rec::val(9, 0), &mut b); // b_release 恒 0
            encode(&Rec::val(10, 0), &mut b); // b_suspended 恒 0
            encode(&Rec::val(11, if i == 18 { 10 } else { 0 }), &mut b);
            encode(&Rec::val(12, if i == 18 { 0 } else { 10 }), &mut b);
            t += period;
        }
        encode(&Rec::end(b.len() as u64 / REC_LEN as u64, 0, 0), &mut b);

        let (vcd, d) = to_vcd(&b, "robotd").expect("自己造的示例必须解得出来");
        assert_eq!(d.tail, 0);
        // ⭐ 写到 `cache/trace-demo/`：这里是**给用户看的产物**（cache/ 本来就不进版本库），
        //    放这儿比 target/ 好找 —— 要拿它去 viewer 里看。
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../cache/trace-demo");
        std::fs::create_dir_all(&dir).expect("建不出目录就报出来，别静默跳过");
        let p = dir.join("demo-trace.vcd");
        std::fs::write(&p, vcd).expect("写不出去就报出来，别静默跳过");
        println!("示例 VCD 写到 {}", p.display());
    }

    #[test]
    fn 信号号0不是信号() {
        assert!(signal(0).is_none());
        assert_eq!(signal(1).unwrap().name, "t_tick");
        assert_eq!(signal(SIGNALS.len() as u8).unwrap().name, "w_suspend_us");
        assert!(signal(SIGNALS.len() as u8 + 1).is_none());
    }

    #[test]
    fn 结束那条记的是对账的数() {
        let mut v = Vcd::new("t");
        v.push(&Rec::hdr(table_hash())).unwrap();
        v.push(&Rec::end(1234, 7, end_flag::TIMEOUT)).unwrap();
        let e = v.end.expect("END 要留下来");
        assert_eq!(e.value, 1234, "写了多少条");
        assert_eq!(e.aux, 7, "丢了多少条");
        assert_eq!(e.sid & end_flag::TIMEOUT, end_flag::TIMEOUT, "是超时停的");
    }
}
