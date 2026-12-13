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
//!   [0]      bit0-3 = kind（4 位：1=HDR 2=TS 3=VAL 4=END）
//!            bit4-7 = **sid 的高 4 位**
//!   [1]      sid 的低 8 位                ⇒ sid 一共 12 位 = 4096 根
//!   [2..4]   aux   u16 LE   ⭐ TS/VAL = **记录序号** · HDR=信号个数 · END=丢弃条数
//!   [4..12]  value u64 LE   ⭐ **时间戳 / 数值都是 64 位**
//! ```
//!
//! ⭐ **为什么定长**：一段采集**可能在任何地方被截断**（拔线、超时、进程被杀）。
//!    定长 ⇒ 尾巴上不满 12 字节的那一截**一眼认得出来**，直接丢，
//!    ⛔ 不用去猜"这个字段到底还有没有下文"。
//!    ⚠️ 也**不可能失步**：每条边界都在 12 的倍数上。
//!    （🔁 想过"热路径短一点 / 冷路径长一点"来省——但那样解码器就要
//!      **按 kind 取长度**，于是"长度读错 ⇒ 整条流错位"这类失败模式就回来了。
//!      见方案 §3.6。）
//!
//! ⭐⭐ **`kind` 占 4 位，省下的 4 位给了 `sid`**（用户 2026-12-05 定的）：
//!    · 记录**还是 12 字节**（⛔ 不为了加宽 sid 去长一个字节）
//!    · `sid` 从 8 位涨到 **12 位（4096 根）** —— 现在才 13 根，够 27 倍余量
//!    · `kind` 有 **16 种**（现在用 4 种）⇒ 加记录类型有余量
//!    · ⚠️ **"不认识的类型"这道防线**（乱码被挡在门口的比例）：
//!      8 位时 256 种里 4 种合法（**98%**）→ 3 位时 8 种里 4 种（50%）
//!      → ⭐ **现在 4 位：16 种里 4 种合法（75%）** —— kind 加这一位顺手把防线也修强了 ✓
//!
//! ⭐⭐ **`aux` 是【记录序号】，不是"备用"**（2026-12-05 改）：
//!    · `TS` / `VAL` 每条 +1（`wrapping`，16 位够：65536 条 ≈ 90 秒 @700 条/s）
//!    · ⭐ 于是**丢帧能精确定位**：期望 N、收到 N+3 ⇒ **丢了几条、丢在哪，说得出来**
//!      （⛔ 不靠"两条时间戳之间跨得久 = 可能丢了"去**估**）
//!    · ⚠️ **不能只有 1 字节**：可用窗口只有半个回绕（±128），而**批量发**时
//!      一帧装 ~300 条 ⇒ **丢一整帧会看成"回绕"**，恰好在最需要它的那一刻失灵。
//!    · ⚠️ 一个字段如果**永远是 0**，早晚有人往里塞东西 —— 那就没有"唯一说法"了。
//!      所以宁可给它派个真活。
//!
//! ⭐⭐ **时间戳和数值都是 64 位**（而不是照抄参考实现的 32 位紧凑字）：
//!    参考那套是为 **MCU 的 ISR** 设计的（往 32 位寄存器里塞、FIFO 只有 1792 B、
//!    还要和 LOG 共用一个 24 MHz 计数器）。**那些约束我们一个都没有** ——
//!    我们是 Linux 进程写文件。用 32 位微秒的话 71.6 分钟就回绕，
//!    而**回绕在 VCD 里是"时间轴倒退"** —— GTKWave 对它是**画错但不报错** ✗。
//!    ⭐ 数值也一起用 64 位（用户 2026-12-05 定）：**以后加一根宽信号不用改格式**。
//!
//! ── 🏷 **两层 scope**：`归属` / `类`（用户 2026-12-05 定，有机械检查）
//! ```text
//!   robotd.<归属>.<类>.<名字>          例：robotd.loop.dur.period_us
//!             ↑        ↑
//!          "这是谁的事"  "我在看它的什么"
//! ```
//! ⭐⭐ **规则（第一性原理）**：**一层 scope = 一个【正交维度】；
//!    每一层的名字要能独立回答一个问题。**
//!    判据：**同一个"类"会出现在多个"归属"下面**（`loop/dur` 和 `sys/dur` 都在）
//!    ⇒ 第 1 层推不出第 2 层 ⇒ **两层都在真干活** ✓
//!    ⛔ 反例：只分一层（`dur.period_us`）就只是"给前缀换个地方"，一个信息都没多。
//!
//! ⭐ **类的取值 ↔ 信号类型**（有机械检查 [`scope_matches_kind`]）：
//! ```text
//!   ts      ⭐ 带时间戳的信号（值就是 µs）
//!   dur     时长 · counts 计数   ⇒ 都是数值
//!   flags   1 位开关（VCD 里一根高/低的线）
//!   ev      ⭐ 纯事件（VCD 里是脉冲）—— ⚠️ 现在表里【没有】实例
//! ```
//! ⚠️ **"带时间戳的信号"不去推时间轴** —— 推轴的只有 `TS`（唯一）。三条理由：
//!    ① 它是一【类】信号（以后会有 read_start/read_end…）⇒ 每根都推轴就**打架**
//!    ② 轴必须**单调**，而"某根信号的值"不保证（时钟回拨/重新锚定）
//!    ③ ⭐ 最要紧：**它的价值恰恰在于"不依赖时间轴"**
//!       ⇒ 分工：**`TS` 负责"能画"，时间戳的值负责"能算"**（两根相减 = 精确测量）
//!
//! ⭐ **还能更多层**：VCD 支持任意嵌套；**加一层的判据是同一条**（这一层能独立回答一个新问题）。
//!    ⚠️ 别预判着加（预判出来的层往往是空的）；等某个簇真的出现再往下分
//!    （例：以后每台舵机一根 ⇒ `bus.servo.20.pos`，第 3 层 = 哪一台）。
//!
//! ⭐ **每拍发全，不"变了才发"**（用户 2026-12-05 定）：
//!    · ⚠️ "变了才发"在**会丢的链路**上很坏：丢一条 ⇒ 显示端的值**从那以后一直是错的**
//!      （要等下次变化才纠正）；每拍发全 ⇒ 只错**一拍**
//!    · ⭐ 代价：14 条/拍（恒定）· 实测 8.2 KB/s
//!    · ⭐ 好处之一：**条数可预测**（`2 + 14×拍数`）⇒ `wrote` vs `got` **精确对账**
//!
//! ⭐⭐ **写 VCD 时【不合并】：每条记录都写出来**（用户 2026-12-05 定）：
//!    · ⛔ 合并（"值没变就不写"）虽然文件小，但它让**两件不同的事在文件里长得一样**：
//!      **「值没变」和「流程根本没发生」** —— 🔁 同仓库里那条
//!      **"冻住和静止长得一模一样"**（`verify-card.sh`）。
//!    · ⇒ 用户要的是"**看值所代表的流程有没有发生**" ⇒ 每条都写 ✓
//!    · ⚠️ 代价：文件会大不少（每拍 14 行 ⇒ 60 秒约 840 KB）。**用户明确说膨胀没关系。**
//!
//! ── ⏱ 时间基准（见方案的 §3.2.1）
//!    · 一律 **单调钟** —— ⚠️ **代码取的是 `Instant`（= `CLOCK_MONOTONIC`）**，
//!      ⛔ **不是** 这份文档原来写的 `CLOCK_MONOTONIC_RAW`（🧪 2026-12-13 审计时发现对不上 ✗）：
//!      ⭐ **能用**（两者都是单调、都不被**跳**）· 差别只在 **NTP 的微调**（ppm 级）：
//!      `MONOTONIC` 会被 slewing 慢慢校、`RAW` 不会 ⇒ **1 分钟差 ~30 µs** ⇒ 对 VCD 无影响 ✓
//!      📌 真要用 RAW 得绕开 `std`（那是 unsafe/libc 的事）⇒ **不到需要时别动** ✓
//!    · ⛔ **绝不用墙钟** —— 这块板的 RTC 是坏的（读出来 2017 年），NTP 还会跳它
//!    · ⚠️ **睡眠期间单调钟不走**（`MONOTONIC`/`RAW` 都一样）⇒ 时间轴会**停**，
//!      那不是丢数据，是**睡了**；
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
    /// ⭐ **有值顶到上限了**（值超过那根信号声明的宽度 ⇒ 饱和）
    ///    ⛔ 不当没事：这说明**该把那根信号加宽**，或者**那个值本来就不该那么大**
    pub const SATURATED: u8 = 1 << 2;
}

/// 一条记录。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rec {
    pub kind: Kind,
    /// 信号号（`Hdr` 里是协议版本；`End` 里是标志位）
    pub sid: u16,
    /// ⭐ `TS`/`VAL` = **记录序号**（丢帧靠它定位）· `Hdr`=信号个数 · `End`=丢弃条数
    pub aux: u16,
    /// 时间戳（µs）或数值 —— ⭐ **都是 64 位**（以后加宽信号不用改格式）
    pub value: u64,
}

/// ⭐ **记录序号**：`TS`/`VAL` 每条 +1。
///
/// ⚠️ **构造 `TS`/`VAL` 时序号是必填参数**（不是"记得调一下 stamp"）——
///    漏填这种事**编译器就该拦住**，不能靠自觉。
///    🔁 同 `core::panel` 那条：**想让一件事不发生，就别给它留一条能发生的路**。
#[derive(Clone, Copy, Debug, Default)]
pub struct Seq(u16);

impl Seq {
    pub fn new() -> Seq {
        Seq(0)
    }
    /// 取下一个序号（并把计数器往前推）
    pub fn next(&mut self) -> u16 {
        let v = self.0;
        self.0 = self.0.wrapping_add(1);
        v
    }
    pub fn peek(&self) -> u16 {
        self.0
    }
}

/// ⭐ **从 `from`（下一条【该来】的序号）到 `to`，中间漏了几条**。
///
/// ⚠️ `from` 已经是"期望的下一条"，所以**直接相减就是漏的条数**
///    —— 🧪 我第一版多减了 1（写成 `-1`），于是"丢了 2 条"变成"丢了 1 条"。
///    测试当场逮住了。
fn seq_gap(from: u16, to: u16) -> u16 {
    to.wrapping_sub(from)
}

/// `to` 是不是在 `from` 的"合理前方"（而不是倒退很多）
fn seq_forward(from: u16, to: u16) -> bool {
    to.wrapping_sub(from) < 32768
}

/// ⭐ 定长。改它 = 改协议。
pub const REC_LEN: usize = 12;

/// ⭐ **sid 只用 12 位**（高 4 位塞在 `kind` 那个字节里）⇒ 上限 4095 根信号。
/// ⚠️ 超了会**静默截断**，所以 [`encode`] 里有 `debug_assert`，
///    而 [`Vcd::push`] 会把它当 `UnknownSid` 挡下来（表里根本没有那么大的号）。
pub const MAX_SID: u16 = 0x0FFF;

/// 线上协议版本。⚠️ 不兼容的改动要**加这个数**，让上位机能明确说"这个版本我不认识"。
pub const PROTO_VER: u8 = 1;

impl Rec {
    /// 时间锚（距采集起点的微秒）—— ⚠️ `seq` **必填**，见 [`Seq`]
    pub fn ts(seq: u16, us: u64) -> Rec {
        Rec { kind: Kind::Ts, sid: 0, aux: seq, value: us }
    }
    /// 一次取值 —— ⚠️ `seq` **必填**；⭐ **每拍都要发全**，不靠"变了才发"
    pub fn val(seq: u16, sid: u16, v: u64) -> Rec {
        Rec { kind: Kind::Val, sid, aux: seq, value: v }
    }
    /// 流头
    pub fn hdr(table_hash: u64) -> Rec {
        Rec {
            kind: Kind::Hdr,
            sid: PROTO_VER as u16,
            aux: SIGNALS.len() as u16,
            value: table_hash,
        }
    }
    /// 流尾（对账）
    pub fn end(written: u64, dropped: u16, flags: u8) -> Rec {
        Rec { kind: Kind::End, sid: flags as u16, aux: dropped, value: written }
    }
}

/// 写一条记录（**唯一**的编码处）
pub fn encode(r: &Rec, out: &mut Vec<u8>) {
    debug_assert!(r.sid <= MAX_SID, "sid {} 超过 12 位 —— 会静默截断", r.sid);
    // [0] = kind（低 4 位）+ sid 的高 4 位
    out.push((r.kind as u8 & 0x0F) | (((r.sid >> 8) as u8 & 0x0F) << 4));
    // [1] = sid 的低 8 位
    out.push((r.sid & 0xFF) as u8);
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
        // ⚠️ kind 只在**低 4 位**（高 4 位是 sid 的）
        let Some(kind) = Kind::from_u8(b[0] & 0x0F) else {
            break; // ⛔ 不认识 → 就此打住，别硬解
        };
        d.recs.push(Rec {
            kind,
            // sid = 高 4 位（在 b[0] 里）+ 低 8 位（b[1]）
            sid: (((b[0] >> 4) as u16) << 8) | b[1] as u16,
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
    /// ⭐ **事件**（`e_` 那类）：VCD 里是一根 1 位线，**在它的时刻拉高、下一个时刻回落**
    ///    —— 看的是"**什么时候**"，而**不在乎值是多少**
    ///
    /// ⚠️ **现在表里【没有】 `e_` 实例**（`t_tick` 已经改成"带时间戳的数值"了）。
    ///    这一支**不是死代码**：它是 **`e_` 这个类的画法契约**，而且
    ///    [`Vcd::new_with`] 能用**合成表**把它验到（🧪 见 `事件那条画法_用合成表验`）。
    ///    ⛔ 别因为"现在没有实例"就把它删了 —— `e_` 是用户点名要留的一类。
    Event,
    /// 1 位开关 —— ⚠️ **必须保持 1 位**：声明成多位的话，波形里会画成
    /// **一条总线**（而不是一根高/低的线），**没法看** ✗
    Bit,
    U8,
    U16,
    U24,
    U32,
    U64,
}

impl SigKind {
    /// `$var` 的位宽 —— ⭐ **"8 的倍数"由这个枚举保证**（写不出 7 位、写不出 40 位）
    pub fn width(self) -> u32 {
        match self {
            // ⚠️ 事件和开关都是**一根线**：1 位
            SigKind::Event | SigKind::Bit => 1,
            SigKind::U8 => 8,
            SigKind::U16 => 16,
            SigKind::U24 => 24,
            SigKind::U32 => 32,
            SigKind::U64 => 64,
        }
    }
    /// 是不是"数值"（事件 / 开关之外的）
    pub fn is_value(self) -> bool {
        !matches!(self, SigKind::Event | SigKind::Bit)
    }
}

/// ⭐ `v` 装得进 `w` 位吗？ —— [`Vcd::push`] 的那道护栏用它。
///
/// ⚠️ `w == 64` 时**直接算 1<<64 会溢出**，所以要先短路 —— 这是这条判据自己容易写错的地方。
fn fits(w: u32, v: u64) -> bool {
    w >= 64 || v < (1u64 << w)
}

/// 一根信号。
#[derive(Clone, Copy, Debug)]
pub struct Signal {
    /// ⚠️ **叶名不带前缀**（类由 `scope` 说，⛔ 别在名字里再说一遍）
    pub name: &'static str,
    /// ⭐ **scope 路径**：`"loop/dur"` ⇒ VCD 里是 `$scope module loop` + `$scope module dur`
    ///
    /// ⚠️ **表必须按 scope 有序**（同一个 scope 的信号必须连着）——
    ///    🧪 有测试钉着（`表必须按scope有序`）。这样写出侧只要顺着走一遍，
    ///    **不用做任何分组逻辑** ✓
    pub scope: &'static str,
    pub kind: SigKind,
}

/// ⭐⭐ **信号表就是"契约"** —— 板上和上位机用的是**同一份 const**（两边都是 Rust），
///    所以**不存在参考实现那个"标签表对不上"的失败模式**。
///
/// ⚠️ 顺序 = 信号号（1 起）。**只能在末尾追加**，⛔ 中间插一个会让所有旧记录错位
///    —— 而表指纹（[`table_hash`]）会当场把这件事抓出来。
pub const SIGNALS: &[Signal] = &[
    // ── 控制环 · 时间戳（⭐ 值就是这一拍的时刻，µs）──
    Signal { name: "tick", scope: "loop/ts", kind: SigKind::U64 },
    // ── 控制环 · 时长（µs；32 位 ⇒ 71 分钟，一拍拉不到那么长）──
    //    ⭐ 四段拆分是最值钱的四个：没有它们只看到"这拍慢"，看不到"慢在读还是慢在写"
    Signal { name: "period_us", scope: "loop/dur", kind: SigKind::U32 },
    Signal { name: "work_us", scope: "loop/dur", kind: SigKind::U32 },
    Signal { name: "read_us", scope: "loop/dur", kind: SigKind::U32 },
    Signal { name: "calc_us", scope: "loop/dur", kind: SigKind::U32 },
    Signal { name: "write_us", scope: "loop/dur", kind: SigKind::U32 },
    Signal { name: "idle_us", scope: "loop/dur", kind: SigKind::U32 },
    // ── 控制环 · 开关（⚠️ 1 位：VCD 里是一根高/低的线）──
    Signal { name: "all_missing", scope: "loop/flags", kind: SigKind::Bit },
    Signal { name: "release", scope: "loop/flags", kind: SigKind::Bit },
    // ── 控制环 · 计数（⭐ 这是【环的动作】：我下发了几台）──
    Signal { name: "writes", scope: "loop/counts", kind: SigKind::U8 },
    // ── 舵机总线 · 计数（⭐ 这是【那条线的事】：有几台没应答）──
    //    ⚠️ 现在只有一根 —— 但**留着这一层**：它讲的是总线，不是环（以后会加超时/重试/每台）
    Signal { name: "missed", scope: "bus/counts", kind: SigKind::U8 },
    // ── 系统 · 开关（讲的是这台机器，不是环）──
    Signal { name: "suspended", scope: "sys/flags", kind: SigKind::Bit },
    // ── 系统 · 时长（⭐ 毫秒：32 位 = 49.7 天；用 µs 的话只到 71 分钟，睡一觉就超）──
    Signal { name: "suspend_ms", scope: "sys/dur", kind: SigKind::U32 },
];

/// ⭐⭐ **`scope` 的【类】那一层 ↔ 信号类型：一条机械检查**（用户 2026-12-05 定）
///
/// | 类（scope 最后一层） | 必须是 |
/// |---|---|
/// | `ts` | 数值（带时间戳）|
/// | `dur` · `counts` | 数值 |
/// | `flags` | [`SigKind::Bit`]（1 位）|
/// | `ev` | [`SigKind::Event`]（纯事件，VCD 里是脉冲）|
/// | 别的 | ⛔ **不认识 ⇒ 判错**（加一类就得同时改这儿 —— 故意的：**逼你想一遍**）|
///
/// ⛔ 写错就**当场炸**（🧪 见 `每根信号的类_和它的类型对得上`），
///    ⛔ 而不是等看波形时才发现"这根线怎么画得不对"。
pub fn scope_matches_kind(scope: &str, kind: SigKind) -> bool {
    let seg: Vec<&str> = scope.split('/').filter(|x| !x.is_empty()).collect();
    // ⚠️ **现在是两层**（归属/类）⇒ 一层的不行、三层的也还不行。
    //    ⭐ 等真要加第 3 层时，**回来改这里** —— 这就是"逼你想一遍" ✓
    if seg.len() != 2 {
        return false;
    }
    match seg[1] {
        "ts" | "dur" | "counts" => kind.is_value(),
        "flags" => kind == SigKind::Bit,
        "ev" => kind == SigKind::Event,
        _ => false,
    }
}

/// ⭐ **按【名字】取信号号** —— 测试和示例里用它，⛔ **别手抄数字**
///
/// 🧪 我手抄过一次 id 码，抓错了信号还以为是数据错了
///    （同"手抄二进制字面量"那次一个形状：**能算出来的就别抄**）。
pub fn sid_of(name: &str) -> Option<u16> {
    SIGNALS
        .iter()
        .position(|s| s.name == name)
        .map(|i| i as u16 + 1)
}

/// 信号号 → 定义（**1 起**；0 不是信号）
pub fn signal(sid: u16) -> Option<&'static Signal> {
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
    table_hash_of(SIGNALS)
}

/// ⭐ **给定一张表的指纹** —— [`Vcd`] 校验 HDR 时用的是**它自己那张表**的指纹
///    （⚠️ 不然用合成表做测试时，HDR 那一关过不去 —— 而那正是 `new_with` 的用途）
pub fn table_hash_of(signals: &[Signal]) -> u64 {
    // FNV-1a 64 —— 够用，而且**没有依赖**
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |b: u8| {
        h ^= b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    };
    mix(signals.len() as u8);
    for (i, s) in signals.iter().enumerate() {
        // ⚠️ 序号是 u16 ⇒ **两个字节都要混**（只混低字节的话，
        //    信号 #1 和 #257 会算出同一个指纹 —— 那就白做了）
        for b in ((i + 1) as u16).to_le_bytes() {
            mix(b);
        }
        // ⭐ **scope 也进指纹** —— 它是**显示契约**的一部分（改了就换了个样子）
        for b in s.scope.as_bytes() {
            mix(*b);
        }
        mix(0);
        mix(s.kind.width() as u8);
        for b in s.name.as_bytes() {
            mix(*b);
        }
        mix(0); // 分隔，防"ab"+"c" 和 "a"+"bc" 撞上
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
    UnknownSid(u16),
    /// 表指纹对不上 —— ⛔ **拒绝解**（拿错表解出来的值看着完全合理，最危险）
    HashMismatch { want: u64, got: u64 },
    /// 协议版本不认识
    BadVersion(u8),
    /// ⚠️ 序号**倒退**了（不是"丢了几条"—— 倒退说明这段流本身不对，⛔ 不许当丢失处理）
    SeqWentBackwards { want: u16, got: u16 },
    /// ⚠️ 值装不进这根信号声明的位宽 —— ⛔ 写出去就是"比声明还宽的一行"，viewer 会截断且不报错
    ValueTooWide { sid: u16, width: u32, value: u64 },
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
            Error::SeqWentBackwards { want, got } => write!(
                f,
                "序号倒退了：期望 {want}，收到 {got} —— ⛔ 不把它当成「丢了几万条」"
            ),
            Error::ValueTooWide { sid, width, value } => write!(
                f,
                "信号 {sid} 声明的位宽是 {width}，装不下 {value} —— ⛔ 宁可不写，也不写一行宽过声明的值"
            ),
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
    /// ⭐ **这份 RC 用哪张信号表** —— 生产里就是 [`SIGNALS`]。
    ///    ⚠️ 做成参数是为了**测试能用合成表**：比如表里现在没有 `e_` 实例，
    ///    而"事件画成脉冲"那条画法**不能不验** ⇒ 拿一张有 `e_` 的表来验 ✓
    signals: &'static [Signal],
    /// 上一次写的时刻（µs）—— 只许递增
    last_us: Option<u64>,
    /// 当前还**拉高着**的事件信号（到下一个时刻要回落）
    raised: Vec<u16>,
    /// 表头校验过了没
    header_ok: bool,
    /// ⭐ **下一个该来的序号**（`TS`/`VAL`）—— 对不上就说明中间丢了
    expect_seq: Option<u16>,
    /// ⭐ 靠序号**数得出来**的丢帧数（⛔ 不是估的）
    pub lost: u32,
    /// `END` 那条（对账用）—— 上位机读完拿它报数
    pub end: Option<Rec>,
}

/// VCD 的标识码：**可打印 ASCII 33..126**（规范允许的范围），两字符 ⇒ 最多 94² 根。
fn id_code(sid: u16) -> String {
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
    /// 用**生产的那张表**（[`SIGNALS`]）
    pub fn new(scope: &str) -> Vcd {
        Vcd::new_with(scope, SIGNALS)
    }

    /// ⭐ 指定一张信号表 —— **测试用**（见 `signals` 那条注释）
    pub fn new_with(scope: &str, signals: &'static [Signal]) -> Vcd {
        let mut out = String::with_capacity(4096);
        // ⚠️ `$timescale` 必须在 `$enddefinitions` **之前**（GTKWave 的硬要求之一）
        out.push_str("$version radxa-platform trace $end\n");
        out.push_str("$timescale 1us $end\n");
        out.push_str(&format!("$scope module {scope} $end\n"));
        // ⭐ **顺着表走一遍**：scope 变了就开关一次 ——
        //    ⚠️ 因为**表必须按 scope 有序**（🧪 有测试钉着），所以**不用做任何分组逻辑** ✓
        //    ⭐ 还能更多层：这里是最长公共前缀那套，多少层都对 ✓
        let mut cur: Vec<&str> = Vec::new();
        for (i, s) in signals.iter().enumerate() {
            let want: Vec<&str> = s.scope.split('/').filter(|x| !x.is_empty()).collect();
            let mut common = 0;
            while common < cur.len() && common < want.len() && cur[common] == want[common] {
                common += 1;
            }
            while cur.len() > common {
                out.push_str("$upscope $end\n");
                cur.pop();
            }
            for lvl in &want[common..] {
                out.push_str(&format!("$scope module {lvl} $end\n"));
                cur.push(lvl);
            }
            let sid = (i + 1) as u16;
            out.push_str(&format!(
                "$var wire {} {} {} $end\n",
                s.kind.width(),
                id_code(sid),
                s.name
            ));
        }
        while !cur.is_empty() {
            out.push_str("$upscope $end\n");
            cur.pop();
        }
        out.push_str("$enddefinitions $end\n");
        // 初始值：全 0（`$dumpvars` 是标准做法，viewer 靠它知道起点）
        out.push_str("#0\n$dumpvars\n");
        for (i, s) in signals.iter().enumerate() {
            let sid = (i + 1) as u16;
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
            signals,
            last_us: None,
            raised: Vec::new(),
            header_ok: false,
            expect_seq: None,
            lost: 0,
            end: None,
        }
    }

    /// 按本表查信号（0 不是信号）
    fn sig(&self, sid: u16) -> Option<&'static Signal> {
        if sid == 0 {
            return None;
        }
        self.signals.get(sid as usize - 1)
    }

    /// ⭐ **查序号**：`TS`/`VAL` 每条该是上一条 +1；对不上就是**丢了几条**。
    ///
    /// ⚠️ 只在**往前**的差值上算丢失；倒退得离谱（≥ 半个回绕窗）当**序号乱了**报错
    ///    —— ⛔ 不把它算成"丢了 6 万条"（那是个假数）。
    fn check_seq(&mut self, r: &Rec) -> Result<(), Error> {
        match self.expect_seq {
            None => {
                // 第一条：只记下它，不判丢失（采集可能就是从半路开始的）
                self.expect_seq = Some(r.aux.wrapping_add(1));
                Ok(())
            }
            Some(want) => {
                if r.aux == want {
                    self.expect_seq = Some(want.wrapping_add(1));
                    return Ok(());
                }
                if seq_forward(want, r.aux) {
                    let n = seq_gap(want, r.aux) as u32;
                    self.lost = self.lost.saturating_add(n);
                    self.expect_seq = Some(r.aux.wrapping_add(1));
                    Ok(())
                } else {
                    Err(Error::SeqWentBackwards { want, got: r.aux })
                }
            }
        }
    }

    /// 追加一条记录。
    pub fn push(&mut self, r: &Rec) -> Result<(), Error> {
        if matches!(r.kind, Kind::Ts | Kind::Val) {
            self.check_seq(r)?;
        }
        match r.kind {
            Kind::Hdr => {
                if r.sid != PROTO_VER as u16 {
                    return Err(Error::BadVersion(r.sid as u8));
                }
                let want = table_hash_of(self.signals);
                if r.value != want {
                    return Err(Error::HashMismatch { want, got: r.value });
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
                let s = self.sig(r.sid).ok_or(Error::UnknownSid(r.sid))?;
                // ⭐⭐ **这道护栏是那道门的锁**：
                //    现在所有数值信号都声明 64 位、而值本来就是 u64 ⇒ **它永远触发不了**。
                //    ⚠️ 但"永不触发"正是我们要的 —— 而且哪天真有人加回一个窄类型，
                //    这里会**当场拒绝**，⛔ 而不是静默写出一行宽过声明的值
                //    （那种值 viewer 会截断或读错，**还不报错**）。
                let w = s.kind.width();
                if !fits(w, r.value) {
                    return Err(Error::ValueTooWide { sid: r.sid, width: w, value: r.value });
                }
                let code = id_code(r.sid);
                match s.kind {
                    SigKind::Event => {
                        // 每次出现都是一次脉冲（哪怕值没变 —— 事件的意义就是"发生了"）
                        self.out.push_str(&format!("1{code}\n"));
                        if !self.raised.contains(&r.sid) {
                            self.raised.push(r.sid);
                        }
                    }
                    // ⭐⭐ **不比较、每条都写**（用户 2026-12-05 定）：
                    //    ⛔ 合并会让「值没变」和「流程根本没发生」在文件里**长得一样**
                    //    （🔁 同仓库那条"冻住和静止长得一模一样"）。
                    //    ⚠️ 代价是文件更大 —— 用户明确说没关系。
                    SigKind::Bit => {
                        self.out
                            .push_str(&format!("{}{code}\n", if r.value != 0 { 1 } else { 0 }));
                    }
                    _ => {
                        self.out.push_str(&format!("b{:b} {code}\n", r.value));
                    }
                }
                Ok(())
            }
            Kind::End => {
                // ⚠️ ** 也要求先有流头** —— 不然一段**根本不是我们的**垃圾
                //    （4 位 kind ⇒ 16 种里 4 种合法，撞上的概率不小）会被**悄悄收下**：
                //    🧪 我拿一个 VCD 文本文件喂 ，第一个字节 0x24 的低 4 位
                //       正好是 4（=END）⇒ 它被当成一条合法记录收下了 ✗
                //    ⭐ 要求有流头之后，"这不是我们的流"在**第一条**就炸出来 ✓
                if !self.header_ok {
                    return Err(Error::MissingHeader);
                }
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

// ── 请求 / 状态（🔁 同 `audio-req` 那套：webd 写请求，robotd 轮询）────────

/// 请求文件里的默认超时（⭐ **防忘记关** —— 用户 2026-12-05 定：
/// "不要用时间长度来表示，但是可以设置一个超时时长，防止忘记关闭"）
pub const DEFAULT_TIMEOUT_MS: u64 = 60_000;

/// ⭐ **硬上限**：再长的超时也不许把内存吃光（低功耗/内存纪律）。
///    按"一拍 14 条 × 12 字节"估：2e6 条 ≈ 24 MB —— 够录 **好几个小时**
pub const MAX_RECORDS_HARD: usize = 2_000_000;

/// trace 的**请求**（webd 写 → robotd 读）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Req {
    /// 「▶ 开始」—— `timeout_ms` 是**上限**，⛔ 不是"就录这么久"
    Start { ts: u64, timeout_ms: u64 },
    /// 「■ 停止」
    Stop { ts: u64 },
}

impl Req {
    /// ⭐ **请求号** —— robotd 只处理没见过的 `ts`（同 `audio-req`：于是谁都不用删这个文件）
    pub fn ts(&self) -> u64 {
        match self {
            Req::Start { ts, .. } | Req::Stop { ts } => *ts,
        }
    }
    /// `timeout_ms` 换算成**缓冲上限（条数）**——
    /// ⭐ 方案 §3.3："**上限 = 超时上限 × 速率**"，是**算出来的**，不是拍的
    pub fn max_records(&self, tick_ms: u64, per_tick: usize) -> usize {
        match self {
            Req::Stop { .. } => 0,
            Req::Start { timeout_ms, .. } => {
                let ticks = timeout_ms / tick_ms.max(1) + 2;
                ticks.saturating_mul(per_tick.max(1) as u64).min(MAX_RECORDS_HARD as u64) as usize
            }
        }
    }
}

/// 拆一行请求。⚠️ 拆不出来就是 `None` —— ⛔ 不猜（同 `logline` 那条）
pub fn parse_req(s: &str) -> Option<Req> {
    let get = |k: &str| {
        let pfx = format!("{k}=");
        s.split_whitespace().find_map(|p| p.strip_prefix(pfx.as_str()))
    };
    let ts: u64 = get("ts")?.parse().ok()?;
    match get("cmd")? {
        "start" => Some(Req::Start {
            ts,
            timeout_ms: get("timeout_ms")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_TIMEOUT_MS),
        }),
        "stop" => Some(Req::Stop { ts }),
        _ => None,
    }
}

/// 写成一行（webd 用它写请求文件）
pub fn req_line(r: &Req) -> String {
    match r {
        Req::Start { ts, timeout_ms } => format!("ts={ts} cmd=start timeout_ms={timeout_ms}"),
        Req::Stop { ts } => format!("ts={ts} cmd=stop"),
    }
}

/// 录制的**状态**（robotd 写 → 网页/上位机读）
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RecState {
    Idle,
    Recording,
    Done,
}

impl RecState {
    pub fn as_str(self) -> &'static str {
        match self {
            RecState::Idle => "idle",
            RecState::Recording => "recording",
            RecState::Done => "done",
        }
    }
}

/// 状态文件的解析结果
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Status {
    pub state: RecState,
    /// 已经写进缓冲的**记录条数**
    pub records: usize,
    /// 缓冲里有多少**字节**（上位机按它知道要取多少）
    pub bytes: usize,
    /// 是**超时**停的（不是人按的）
    pub timeout: bool,
    /// 是**到上限**停的（⚠️ 这时没记完 —— `dropped` 说少记了多少条）
    pub full: bool,
    /// ⭐ 有值顶到上限了（⇒ 该把那根信号加宽）
    pub saturated: bool,
    /// 已经录了多久
    pub elapsed_ms: u64,
    /// ⭐ **trace 自己最贵的那一拍花了多少 µs** ——
    ///    ⚠️ 这就是"trace 会改变被测对象"那个扰动，**量出来给你看**（不是估的）
    pub trace_us_max: u64,
}

/// 写成一行（robotd 用它写状态文件）
pub fn status_line(s: &Status) -> String {
    format!(
        "state={} records={} bytes={} timeout={} full={} saturated={} elapsed_ms={} trace_us_max={}",
        s.state.as_str(),
        s.records,
        s.bytes,
        if s.timeout { "yes" } else { "no" },
        if s.full { "yes" } else { "no" },
        if s.saturated { "yes" } else { "no" },
        s.elapsed_ms,
        s.trace_us_max
    )
}

/// 拆一行状态（网页/上位机读）。⚠️ 拆不出来就是 `None`
pub fn parse_status(s: &str) -> Option<Status> {
    let get = |k: &str| {
        let pfx = format!("{k}=");
        s.split_whitespace().find_map(|p| p.strip_prefix(pfx.as_str()))
    };
    let yn = |v: Option<&str>| v == Some("yes");
    let state = match get("state")? {
        "idle" => RecState::Idle,
        "recording" => RecState::Recording,
        "done" => RecState::Done,
        _ => return None,
    };
    Some(Status {
        state,
        records: get("records")?.parse().ok()?,
        bytes: get("bytes")?.parse().ok()?,
        timeout: yn(get("timeout")),
        full: yn(get("full")),
        saturated: yn(get("saturated")),
        elapsed_ms: get("elapsed_ms").and_then(|v| v.parse().ok()).unwrap_or(0),
        trace_us_max: get("trace_us_max").and_then(|v| v.parse().ok()).unwrap_or(0),
    })
}

// ── 录制器 ──────────────────────────────────────────────────────

/// ⭐⭐ **录制器** —— 把每一拍编成字流堆在缓冲里。
///
/// ⚠️ **到上限就停**（⛔ **不覆盖**）：fetch 要的是"**一段完整**"，
///    而**开头的坏拍最值钱**（方案 §2.3 那张表）。
///
/// ⭐ 逻辑全在这儿 ⇒ **宿主机单测**；`robotd` 只负责"什么时候调用它"。
pub struct Recorder {
    buf: Vec<u8>,
    max_records: usize,
    seq: Seq,
    records: usize,
    /// ⭐ 值**顶到上限**的次数（`END` 里要报，⛔ 不当没事）
    saturated: u64,
    /// 到上限了（之后不再收）
    full: bool,
    /// 被**拒绝**的条数（到上限之后想写没写成的）
    dropped: usize,
}

impl Recorder {
    pub fn new(max_records: usize) -> Recorder {
        Recorder {
            buf: Vec::with_capacity((max_records.min(4096)) * REC_LEN),
            max_records: max_records.max(SIGNALS.len() + 2),
            seq: Seq::new(),
            records: 0,
            saturated: 0,
            full: false,
            dropped: 0,
        }
    }

    /// ▶ **开始** —— ⚠️ **从零开始**（⛔ 两次采集不能混在一起），并写流头
    pub fn begin(&mut self) {
        self.buf.clear();
        self.seq = Seq::new();
        self.records = 0;
        self.saturated = 0;
        self.full = false;
        self.dropped = 0;
        encode(&Rec::hdr(table_hash()), &mut self.buf);
        self.records = 1;
    }

    /// 还有位置吗（`robotd` 用它决定"这一拍还记不记"）
    pub fn has_room(&self, need: usize) -> bool {
        self.records + need <= self.max_records
    }

    /// 记一**拍**：时间锚 + 那根时间戳信号 + 各值。
    ///
    /// ⭐ `tick_sid` 是"带时间戳的信号"（值就是 `t_us`）—— 它和 `TS` 是**两件事**：
    ///    `TS` 推时间轴，这根信号把时间戳**当数据**留下来。
    /// ⭐ **值超过声明宽度 ⇒ 饱和**（并记一次），⛔ **绝不静默截断**
    pub fn tick(&mut self, tick_sid: u16, t_us: u64, vals: &[(u16, u64)]) -> bool {
        let need = 2 + vals.len();
        if !self.has_room(need) {
            self.full = true;
            self.dropped += need;
            return false;
        }
        encode(&Rec::ts(self.seq.next(), t_us), &mut self.buf);
        encode(&Rec::val(self.seq.next(), tick_sid, t_us), &mut self.buf);
        for (sid, v) in vals {
            let (v, sat) = saturate(*sid, *v);
            if sat {
                self.saturated += 1;
            }
            encode(&Rec::val(self.seq.next(), *sid, v), &mut self.buf);
        }
        self.records += need;
        true
    }

    /// ■ **收尾** —— 写 `END`（对账 + 为什么停）
    pub fn finish(&mut self, timeout: bool) {
        let mut flags = 0u8;
        if timeout {
            flags |= end_flag::TIMEOUT;
        }
        if self.full {
            flags |= end_flag::FULL;
        }
        if self.saturated > 0 {
            flags |= end_flag::SATURATED;
        }
        // ⭐ ** 把  自己也算进去** —— 于是上位机的对账就是
        //    "**收到的条数 == wrote**"（不用再 +1/-1，那种地方最容易错）
        self.records += 1;
        encode(
            &Rec::end(
                self.records as u64,
                self.dropped.min(u16::MAX as usize) as u16,
                flags,
            ),
            &mut self.buf,
        );
    }

    pub fn bytes(&self) -> &[u8] {
        &self.buf
    }
    pub fn records(&self) -> usize {
        self.records
    }
    pub fn full(&self) -> bool {
        self.full
    }
    pub fn saturated(&self) -> u64 {
        self.saturated
    }
}

/// ⭐ 把值**卡进它声明的宽度**：装不下就**饱和到上限**并报 `true`。
///
/// ⛔ **绝不静默截断**（截断出来的数是**假的**，而且没人知道）；
///    饱和 + 在 `END` 里置标志 ⇒ **看得见"顶住了"** ✓
fn saturate(sid: u16, v: u64) -> (u64, bool) {
    match signal(sid) {
        Some(s) => {
            let w = s.kind.width();
            if fits(w, v) {
                (v, false)
            } else {
                (if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }, true)
            }
        }
        None => (v, false), // 不认识的号 —— 让写出侧去报 UnknownSid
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

    /// 造一段正常的采集：头 + 两拍（⭐ 每拍发全，序号连着走）
    fn sample() -> Vec<u8> {
        let mut b = Vec::new();
        let mut s = Seq::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        // 第 1 拍
        encode(&Rec::ts(s.next(), 0), &mut b);
        encode(&Rec::val(s.next(), sid_of("tick").unwrap(), 0), &mut b); // ⭐ 值 = 时间戳
        encode(&Rec::val(s.next(), 2, 20000), &mut b); // period
        encode(&Rec::val(s.next(), 3, 3000), &mut b); // work
        // 第 2 拍
        encode(&Rec::ts(s.next(), 20000), &mut b);
        encode(&Rec::val(s.next(), 1, 1), &mut b);
        encode(&Rec::val(s.next(), 2, 20005), &mut b);
        encode(&Rec::val(s.next(), 3, 3000), &mut b);
        encode(&Rec::end(10, 0, 0), &mut b);
        b
    }

    #[test]
    fn 编解码往返一致() {
        let b = sample();
        let d = decode(&b);
        assert_eq!(d.tail, 0, "整段都要解出来");
        assert_eq!(d.recs.len(), 10);
        assert_eq!(d.recs[0].kind, Kind::Hdr);
        assert_eq!(d.recs[1].kind, Kind::Ts);
        assert_eq!(d.recs[1].value, 0);
        assert_eq!(d.recs[8], Rec::val(7, 3, 3000), "第 2 拍的 work 是第 9 条（序号 7）");
        // 再编一遍，字节要一模一样（编码只有一处，不该有第二个答案）
        let mut again = Vec::new();
        for r in &d.recs {
            encode(r, &mut again);
        }
        assert_eq!(again, b, "编→解→编 必须逐字节相同");
    }

    #[test]
    fn 序号要连着走_而且每条都带() {
        let b = sample();
        let d = decode(&b);
        // ⭐ TS/VAL 的 aux 就是序号，从 0 开始一条一个
        let seqs: Vec<u16> = d
            .recs
            .iter()
            .filter(|r| matches!(r.kind, Kind::Ts | Kind::Val))
            .map(|r| r.aux)
            .collect();
        assert_eq!(seqs, vec![0, 1, 2, 3, 4, 5, 6, 7], "序号要连着");
    }

    #[test]
    fn 序号缺口_能算出丢了几条() {
        let mut b = Vec::new();
        let mut s = Seq::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        encode(&Rec::ts(s.next(), 0), &mut b); // seq 0
        encode(&Rec::val(s.next(), 1, 1), &mut b); // seq 1
        s.next(); // ⭐ 假装 seq 2 那条**在半路上丢了**
        s.next(); // 还有 seq 3
        encode(&Rec::val(s.next(), 2, 20000), &mut b); // seq 4
        let d = decode(&b);
        let mut v = Vcd::new("t");
        for r in &d.recs {
            v.push(r).expect("缺口不是错误，是事实");
        }
        assert_eq!(v.lost, 2, "期望 2、收到 4 ⇒ **丢了两条**，而且数得出来");
    }

    #[test]
    fn 序号倒退要报错_不许当成丢了几万条() {
        let mut b = Vec::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        encode(&Rec::ts(0, 0), &mut b);
        encode(&Rec::val(1, 1, 1), &mut b);
        encode(&Rec::val(60000, 2, 1), &mut b); // ⚠️ 倒退得离谱
        let d = decode(&b);
        let mut v = Vcd::new("t");
        let mut err = None;
        for r in &d.recs {
            if let Err(e) = v.push(r) {
                err = Some(e);
                break;
            }
        }
        assert!(
            matches!(err, Some(Error::SeqWentBackwards { .. })),
            "倒退要报错；⛔ 不许算成「丢了 6 万条」那种假数：{err:?}"
        );
    }

    #[test]
    fn 序号回绕_65536条之后还能接上() {
        let mut b = Vec::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        encode(&Rec::ts(65535, 0), &mut b); // 最后一条
        encode(&Rec::val(0, 1, 1), &mut b); // ⭐ 回绕回 0
        let d = decode(&b);
        let mut v = Vcd::new("t");
        for r in &d.recs {
            v.push(r).expect("回绕不是缺口，是正常的");
        }
        assert_eq!(v.lost, 0, "回绕那一下不该被算成丢了 6 万条");
    }

    #[test]
    fn 值是64位的() {
        let mut b = Vec::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        encode(&Rec::ts(0, 0), &mut b);
        encode(&Rec::val(1, 1, u64::MAX - 1), &mut b); // ⭐ 顶到 64 位的值
        let d = decode(&b);
        assert_eq!(d.recs[2].value, u64::MAX - 1, "64 位要原样过得来");
    }

    #[test]
    fn 截断的尾巴要认得出来_不许猜() {
        let mut b = sample();
        b.truncate(b.len() - 5); // 假装采集到一半断了：最后那条 end 只剩 7 字节
        let d = decode(&b);
        assert_eq!(d.tail, 7, "最后那条不满 12 字节 —— 这一截就是没解出来的");
        assert_eq!(d.recs.len(), 9, "前 9 条是完整的");
    }

    #[test]
    fn 不认识的类型就此打住_后面全不信() {
        let mut b = sample();
        b.push(0x7f);
        b.extend_from_slice(&[0u8; REC_LEN * 3]);
        let d = decode(&b);
        assert_eq!(d.tail, 1 + REC_LEN * 3, "从头一个不认识的地方起，剩下全算没解出来");
        assert_eq!(d.recs.len(), 10, "前面 10 条照样是好的");
    }

    #[test]
    fn 表指纹变了必须拒绝() {
        let mut v = Vcd::new("t");
        let want = table_hash();
        let bad = Rec::hdr(want ^ 1);
        assert_eq!(v.push(&bad), Err(Error::HashMismatch { want, got: want ^ 1 }));
    }

    #[test]
    fn 协议版本不认识要报出来() {
        let mut v = Vcd::new("t");
        let mut r = Rec::hdr(table_hash());
        r.sid = PROTO_VER as u16 + 1;
        assert_eq!(v.push(&r), Err(Error::BadVersion(PROTO_VER + 1)));
    }

    #[test]
    fn 没写头就来数据要报错() {
        let mut v = Vcd::new("t");
        assert_eq!(v.push(&Rec::ts(0, 0)), Err(Error::MissingHeader));
    }

    #[test]
    fn 时间轴倒退要报错() {
        let mut v = Vcd::new("t");
        v.push(&Rec::hdr(table_hash())).unwrap();
        v.push(&Rec::ts(0, 100)).unwrap();
        assert_eq!(
            v.push(&Rec::ts(1, 99)),
            Err(Error::TimeWentBackwards { prev: 100, got: 99 }),
            "⛔ 时间轴倒着走 GTKWave 会画错但不报错 —— 所以我们必须自己拦"
        );
    }

    #[test]
    fn 超过71分钟仍然单调_64位时间戳() {
        // 2^32 µs = 4294.967296 s ≈ 71.58 分钟 —— 32 位到这里就回绕了
        let wrap = 1u64 << 32;
        let mut v = Vcd::new("t");
        v.push(&Rec::hdr(table_hash())).unwrap();
        v.push(&Rec::ts(0, wrap - 1000)).unwrap();
        v.push(&Rec::ts(1, wrap + 1000)).unwrap(); // ⭐ 32 位字段在这里会变成"倒退"
        let s = v.finish();
        assert!(s.contains(&format!("#{}", wrap + 1000)), "时间轴要照实写出大数");
        assert!(!s.contains("#1000\n"), "⛔ 不许出现回绕后的小数");
    }

    #[test]
    fn 事件那条画法_用合成表验() {
        // ⚠️ 生产表里现在**没有 `e_` 实例**（`t_tick` 已经改成"带时间戳的数值"了）
        //    ⇒ "事件画成脉冲"这条画法**只能用合成表验** —— 这就是 [`Vcd::new_with`] 存在的理由。
        //    ⛔ 不留一条**没人走过**的分支（同仓库那条："一个没人用的判据比没有更坏"）。
        static SYN: &[Signal] = &[
            Signal { name: "a", scope: "x/ts", kind: SigKind::U64 },   // 带时间戳
            Signal { name: "b", scope: "x/ev", kind: SigKind::Event }, // ⭐ 事件
            Signal { name: "c", scope: "x/flags", kind: SigKind::Bit }, // 1 位开关
        ];
        let mut v = Vcd::new_with("t", SYN);
        v.push(&Rec::hdr(table_hash_of(SYN))).expect("指纹要按【这张表】算");
        v.push(&Rec::ts(0, 0)).unwrap();
        v.push(&Rec::val(1, 2, 1)).unwrap(); // e_b 抬起（事件：值不重要，只看"发生了"）
        v.push(&Rec::val(2, 3, 1)).unwrap(); // b_c 也拉高（开关：电平，不该自己回落）
        v.push(&Rec::ts(3, 20000)).unwrap(); // 下一个时刻 ⇒ 事件该回落
        let ev = id_code(2);
        let bit = id_code(3);
        let out = v.finish();
        assert!(out.contains(&format!("1{ev}")), "事件要抬起");
        assert!(out.contains(&format!("0{ev}")), "⭐ 事件到下一个时刻要回落");
        assert!(out.contains(&format!("1{bit}")), "开关也拉起来了");
        // ⚠️  里本来就有一条**初值 0** ⇒ 这里要**数次数**，不能只看"有没有 0"
        assert_eq!(
            out.matches(&format!("0{bit}")).count(),
            1,
            "⛔ 开关是**电平**：只有  那一次初值，之后不该自己回落（这就是它和事件的区别）"
        );
    }

    /// ⭐⭐ 用户 2026-12-05 定的：**每拍发全**，而且 **VCD 也不合并**
    ///    —— 因为"值没变"和"流程根本没发生"必须在文件里**长得不一样**。
    #[test]
    fn 每拍发全_而且写vcd也不合并() {
        let mut b = Vec::new();
        let mut s = Seq::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        for i in 0..5u64 {
            encode(&Rec::ts(s.next(), i * 20000), &mut b);
            encode(&Rec::val(s.next(), 1, 1), &mut b); // 事件：每拍都要发
            encode(&Rec::val(s.next(), 2, 20000), &mut b); // ⚠️ 5 拍都是同一个值
        }
        let d = decode(&b);
        assert_eq!(d.recs.len(), 1 + 5 * 3, "线上确实是每拍 3 条，一条不少");
        let (vcd, _) = to_vcd(&b, "t").unwrap();
        let line = format!("b{:b} {}", 20000, id_code(2));
        assert_eq!(
            vcd.matches(&line).count(),
            5,
            "⭐ 5 拍都发、**文件里也就该有 5 行** —— 不合并，\
             这样\"值没变\"和\"流程没发生\"才分得开"
        );
    }

    #[test]
    fn vcd头必须一次成型() {
        let v = Vcd::new("robotd");
        let head = v.text();
        let ts = head.find("$timescale").expect("要有 $timescale");
        let ed = head.find("$enddefinitions").expect("要有 $enddefinitions");
        assert!(ts < ed, "$timescale 必须在 $enddefinitions 之前");
        assert_eq!(head.matches("$var wire").count(), SIGNALS.len());
    }

    #[test]
    fn vcd的id码必须唯一() {
        let mut seen = std::collections::HashSet::new();
        for i in 1..=SIGNALS.len() as u16 {
            let c = id_code(i);
            assert!(seen.insert(c.clone()), "id 码撞了：{c}");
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
        assert!(vcd.contains("$scope module loop $end"), "要有一层归属 scope");
        assert!(vcd.contains("$scope module ts $end"), "要有一层类 scope");
        assert!(vcd.contains("tick $end"), "叶名不带前缀");
        assert!(vcd.starts_with("$version"));
    }

    #[test]
    fn 信号号0不是信号() {
        assert!(signal(0).is_none());
        assert_eq!(signal(1).unwrap().name, "tick");
        assert_eq!(signal(SIGNALS.len() as u16).unwrap().name, "suspend_ms");
        assert!(signal(SIGNALS.len() as u16 + 1).is_none());
    }

    #[test]
    fn 结束那条记的是对账的数() {
        let mut v = Vcd::new("t");
        v.push(&Rec::hdr(table_hash())).unwrap();
        v.push(&Rec::end(1234, 7, end_flag::TIMEOUT)).unwrap();
        let e = v.end.expect("END 要留下来");
        assert_eq!(e.value, 1234, "写了多少条");
        assert_eq!(e.aux, 7, "丢了多少条");
        assert_eq!(e.sid as u8 & end_flag::TIMEOUT, end_flag::TIMEOUT, "是超时停的");
    }

    // ── ⭐ 下面四条钉的是"kind 3 位 / sid 13 位"那套布局（用户 2026-12-05 定）──

    #[test]
    fn sid取满12位_不许挤掉kind那四位() {
        for k in [Kind::Hdr, Kind::Ts, Kind::Val, Kind::End] {
            let r = Rec { kind: k, sid: MAX_SID, aux: 0xABCD, value: 0x0123_4567_89AB_CDEF };
            let mut b = Vec::new();
            encode(&r, &mut b);
            assert_eq!(b.len(), REC_LEN, "还是 12 字节");
            assert_eq!(b[0] & 0x0F, k as u8, "kind 必须还是它自己（没被 sid 的高位挤掉）");
            assert_eq!(b[0] >> 4, 0x0F, "sid 的高 4 位该是满的");
            assert_eq!(b[1], 0xFF, "sid 的低 8 位该是满的");
            assert_eq!(decode(&b).recs[0], r, "12 位取满也要原样回来");
        }
    }

    #[test]
    fn 四种kind乘上几个边界sid_都要往返一致() {
        // ⚠️ 这条防的是"把 sid 的高位写进了 kind 的位里"那类错
        for k in [Kind::Hdr, Kind::Ts, Kind::Val, Kind::End] {
            for sid in [0u16, 1, 255, 256, 4095] {
                let r = Rec { kind: k, sid, aux: 7, value: 9 };
                let mut b = Vec::new();
                encode(&r, &mut b);
                assert_eq!(decode(&b).recs[0], r, "kind={k:?} sid={sid} 往返失败");
            }
        }
    }

    #[test]
    fn kind四位_乱码七成半被挡在门口() {
        // ⚠️ 这是"kind 只占 4 位"的**真实代价**，别忘：
        //    256 种里 4 种合法（98% 挡得住）→ **16 种里 4 种合法（75%）**
        // ⭐ 4 位比 3 位好在这一处：3 位时只剩 50%
        for bad in [0u8, 5, 6, 7, 8, 15] {
            let mut b = vec![0u8; REC_LEN];
            b[0] = bad;
            let d = decode(&b);
            assert!(d.recs.is_empty(), "kind 低 4 位 = {} 不该被认出来", bad & 0x0F);
            assert_eq!(d.tail, REC_LEN);
        }
        // ⭐ 而"低 4 位恰好撞上合法 kind"的乱码，会**过了 decode**、但**挡在 push**（版本/指纹）
        let mut b = vec![0u8; REC_LEN];
        b[0] = 0x10 | Kind::Hdr as u8; // 低 4 位 = 1 ⇒ 看着像 HDR（高 4 位当 sid）
        let d = decode(&b);
        assert_eq!(d.recs.len(), 1, "这一步它混过去了");
        let mut v = Vcd::new("t");
        assert!(v.push(&d.recs[0]).is_err(), "但 HDR 的版本/表指纹会把它挡下来");
    }

    #[test]
    fn 丢一整批三百条_序号还数得出来() {
        // ⭐ 这条就是"aux 不能只有 1 字节"的直接判据：
        //    批量发时一帧装 ~300 条，**丢一帧**要能从序号上看出来。
        //    （1 字节的序号窗口只有 ±128 ⇒ 这种情况会被看成"回绕"，恰好失灵。）
        let mut b = Vec::new();
        let mut seq = 0u16;
        encode(&Rec::hdr(table_hash()), &mut b);
        for _ in 0..10 {
            encode(&Rec::val(seq, 1, 1), &mut b);
            seq = seq.wrapping_add(1);
        }
        seq = seq.wrapping_add(300); // ⭐ 假装一帧 300 条整个丢了
        for _ in 0..10 {
            encode(&Rec::val(seq, 1, 1), &mut b);
            seq = seq.wrapping_add(1);
        }
        let mut v = Vcd::new("t");
        for r in &decode(&b).recs {
            v.push(r).unwrap();
        }
        assert_eq!(v.lost, 300, "丢一整帧 300 条，要数得出来");
    }

    // ── ⭐ 下面两条钉的是"数值信号一律 64 位"（用户 2026-12-05 定）──

    #[test]
    fn 每根信号声明的宽度_和表里写的一致() {
        let v = Vcd::new("t");
        let head = v.text();
        // ⭐ 逐根查一遍（别只看"有没有 64" —— 那是漏查），再数一遍总数
        for (i, sig) in SIGNALS.iter().enumerate() {
            let sid = (i + 1) as u16;
            let line = format!("$var wire {} {} {} $end", sig.kind.width(), id_code(sid), sig.name);
            assert!(head.contains(&line), "表里少了这一行：{line}");
        }
        // ⭐ 再数一遍：**每种宽度各几根**，加起来必须正好是表的长度
        //    （防"加了一根信号却忘了声明宽度"这类漏）
        let mut total = 0;
        for w in [1u32, 8, 16, 24, 32, 64] {
            let got = head.matches(&format!("$var wire {w} ")).count();
            let want = SIGNALS.iter().filter(|s| s.kind.width() == w).count();
            assert_eq!(got, want, "{w} 位的信号数对不上");
            total += got;
        }
        assert_eq!(total, SIGNALS.len(), "每种宽度都数过了，加起来必须正好是全部");
        // ⭐ 现在的定案：1 位（事件+开关）· 8 位（计数）· 32 位（时长）
        // 1 位：3 根开关（事件那类现在表里没有实例）
        assert_eq!(SIGNALS.iter().filter(|s| s.kind == SigKind::Bit).count(), 3);
        assert_eq!(SIGNALS.iter().filter(|s| s.kind == SigKind::U8).count(), 2);
        assert_eq!(SIGNALS.iter().filter(|s| s.kind == SigKind::U32).count(), 7);
        // ⭐ t_tick：带时间戳的信号（U64）
        assert_eq!(SIGNALS.iter().filter(|s| s.kind == SigKind::U64).count(), 1);
        // ⚠️ **`Event` 现在 0 根**（`e_` 那类还没有实例，画法用合成表验）
        assert_eq!(
            SIGNALS.iter().filter(|s| s.kind == SigKind::Event).count(),
            0,
            "e_ 还没有实例 —— 真加了就把它改成实际的根数"
        );
        // ⚠️ 这两档现在一根都没用 —— 留着备用；真用了就把它从这条断言里去掉
        assert_eq!(SIGNALS.iter().filter(|s| s.kind == SigKind::U16).count(), 0);
        assert_eq!(SIGNALS.iter().filter(|s| s.kind == SigKind::U24).count(), 0);
    }

    #[test]
    fn 值装不进声明宽度就不写_不许静默截断() {
        // ⭐ 护栏本身（`fits`）—— ⚠️ w=64 时不能去算 1<<64（会溢出），先短路
        assert!(fits(64, u64::MAX), "64 位装得下任何 u64");
        assert!(fits(1, 0));
        assert!(fits(1, 1));
        assert!(!fits(1, 2), "1 位装不下 2");
        assert!(fits(24, (1 << 24) - 1));
        assert!(!fits(24, 1 << 24));
        assert!(fits(8, 255) && !fits(8, 256), "8 位");
        assert!(fits(32, u32::MAX as u64) && !fits(32, 1u64 << 32), "32 位");
        assert!(fits(0, 0), "0 位只装得下 0（边界，别 panic）");
        assert!(!fits(0, 1));
    }

    // ── ⭐ 下面两条钉的是"信号名前缀 ↔ 类型"（用户 2026-12-05 定）──

    #[test]
    fn 每根信号的类_和它的类型对得上() {
        for s in SIGNALS {
            assert!(
                scope_matches_kind(s.scope, s.kind),
                "`{}` 的 scope「{}」和它的类型 {:?} 对不上 —— 见 `scope_matches_kind`",
                s.name,
                s.scope,
                s.kind
            );
        }
        // ⭐ 负向：写错要**当场判错**，不能靠人看
        assert!(!scope_matches_kind("loop/flags", SigKind::U32), "flags 必须是 1 位");
        assert!(!scope_matches_kind("loop/dur", SigKind::Bit), "dur 是数值");
        assert!(!scope_matches_kind("loop/ev", SigKind::U64), "ev 是纯事件");
        assert!(!scope_matches_kind("loop/ts", SigKind::Bit), "ts 是数值");
        assert!(!scope_matches_kind("loop/whatever", SigKind::U32), "⛔ 不认识的类要判错");
        assert!(!scope_matches_kind("dur", SigKind::U32), "⚠️ 只有一层也不行（类要单独一层）");
        // ✅ 正向
        assert!(scope_matches_kind("loop/dur", SigKind::U32));
        assert!(scope_matches_kind("bus/counts", SigKind::U8));
        assert!(scope_matches_kind("sys/flags", SigKind::Bit));
        assert!(scope_matches_kind("x/ev", SigKind::Event));
    }

    #[test]
    fn 表必须按scope有序() {
        // ⭐ 写出侧靠这条**省掉了分组逻辑**（scope 一变就开关一次）
        let mut seen: Vec<&str> = Vec::new();
        for s in SIGNALS {
            match seen.last() {
                Some(last) if *last == s.scope => {}
                _ => {
                    assert!(
                        !seen.contains(&s.scope),
                        "scope「{}」被拆成了不连续的两段 —— 表没按 scope 排好",
                        s.scope
                    );
                    seen.push(s.scope);
                }
            }
        }
        // ⭐ 而且**每根信号都要有 scope**（不能空着）
        for s in SIGNALS {
            assert!(!s.scope.is_empty(), "`{}` 没写 scope", s.name);
            assert_eq!(
                s.scope.split('/').count(),
                2,
                "`{}` 的 scope 该是两层（归属/类）—— 现在定案就是两层",
                s.name
            );
        }
    }

    #[test]
    fn 按名字能取到信号号() {
        // ⭐ 测试和示例一律用它，⛔ 别手抄数字（我栽过一次）
        assert_eq!(sid_of("tick"), Some(1));
        assert_eq!(sid_of("period_us"), Some(2));
        assert_eq!(sid_of("missed"), Some(11));
        assert_eq!(sid_of("suspend_ms"), Some(13));
        assert_eq!(sid_of("不存在的"), None);
        // 表里 13 根，号从 1 连到 13
        assert_eq!(SIGNALS.len(), 13);
        for (i, s) in SIGNALS.iter().enumerate() {
            assert_eq!(sid_of(s.name), Some(i as u16 + 1), "`{}` 的号对不上", s.name);
        }
    }

    // ── ⭐ 下面这组钉的是"请求/状态/录制器"（第 2 步 robotd 那侧用的）──

    #[test]
    fn 请求往返_拆不出来就是不知道() {
        for r in [
            Req::Start { ts: 123, timeout_ms: 60_000 },
            Req::Start { ts: 1, timeout_ms: 5 },
            Req::Stop { ts: 999 },
        ] {
            assert_eq!(parse_req(&req_line(&r)), Some(r), "往返要一致：{}", req_line(&r));
            assert_eq!(parse_req(&req_line(&r)).unwrap().ts(), r.ts(), "请求号要原样");
        }
        // ⚠️ 没写 timeout_ms ⇒ 用默认（⭐ 默认就有，因为"防忘记关"是默认行为）
        assert_eq!(
            parse_req("ts=1 cmd=start"),
            Some(Req::Start { ts: 1, timeout_ms: DEFAULT_TIMEOUT_MS })
        );
        // ⛔ 拆不出来的一律 None（不猜）
        for bad in ["", "cmd=start", "ts=abc cmd=start", "ts=1 cmd=?", "ts=1", "cmd="] {
            assert!(parse_req(bad).is_none(), "`{bad}` 不该被猜成一条请求");
        }
    }

    #[test]
    fn 状态往返_拆不出来就是不知道() {
        let st = Status {
            state: RecState::Recording,
            records: 140,
            bytes: 1680,
            timeout: false,
            full: true,
            saturated: true,
            elapsed_ms: 2000,
            trace_us_max: 37,
        };
        assert_eq!(parse_status(&status_line(&st)), Some(st), "往返要一致");
        for bad in ["", "state=?", "records=1 bytes=2", "state=idle records=x bytes=1"] {
            assert!(parse_status(bad).is_none(), "`{bad}` 不该被猜成状态");
        }
    }

    #[test]
    fn 缓冲上限是按超时算出来的_而且有硬顶() {
        let r = Req::Start { ts: 1, timeout_ms: 60_000 };
        // 50 Hz（20 ms/拍）× 14 条/拍 ⇒ 60 秒约 42000 条，再加两拍的余量
        let n = r.max_records(20, 14);
        assert_eq!(n, (60_000 / 20 + 2) * 14);
        // ⭐ 超时再长也不会把内存吃光（硬顶）
        let huge = Req::Start { ts: 1, timeout_ms: 24 * 3600 * 1000 };
        assert_eq!(huge.max_records(20, 14), MAX_RECORDS_HARD);
        assert_eq!(Req::Stop { ts: 1 }.max_records(20, 14), 0, "停止没有「上限」这回事");
    }

    #[test]
    fn 到上限就停_而且开头还在() {
        // ⭐⭐ 方案 §3.3 那条：fetch **不覆盖** —— 宁可少录后面，也要保住开头
        let tick = sid_of("tick").unwrap();
        let period = sid_of("period_us").unwrap();
        let mut r = Recorder::new(40); // 故意很小
        r.begin();
        let mut t = 0u64;
        let mut accepted = 0;
        for _ in 0..100 {
            if r.tick(tick, t, &[(period, 20_000)]) {
                accepted += 1;
            }
            t += 20_000;
        }
        assert!(r.full(), "该到上限了");
        assert!(accepted < 100, "后头的被拒了");
        r.finish(false);

        // ⭐ 开头必须还在：第一拍的时间戳 = 0
        let d = decode(r.bytes());
        assert_eq!(d.tail, 0, "缓冲里必须是完整记录");
        let first_ts = d.recs.iter().find(|x| x.kind == Kind::Ts).unwrap();
        assert_eq!(first_ts.value, 0, "⛔ 开头被覆盖了 —— 那不是 fetch 要的");
        // ⭐ 而且 END 里说清"为什么停"
        let e = d.recs.iter().rev().find(|x| x.kind == Kind::End).unwrap();
        assert_eq!(e.sid as u8 & end_flag::FULL, end_flag::FULL, "要说清是到上限停的");
        assert!(e.aux > 0, "要报出少记了多少条");
        assert_eq!(e.value as usize, r.records(), "END 记的条数要和实际的对上");
    }

    #[test]
    fn 值超宽度就饱和_并在收尾里报() {
        // ⭐ "宽度不够时怎么办"：**饱和 + 标记**（⛔ 不静默截断 —— 截出来的数是假的）
        let tick = sid_of("tick").unwrap();
        let missed = sid_of("missed").unwrap(); // 8 位 ⇒ 上限 255
        let mut r = Recorder::new(100);
        r.begin();
        r.tick(tick, 0, &[(missed, 1_000_000)]); // ⚠️ 远超 8 位
        r.finish(false);
        assert_eq!(r.saturated(), 1, "要记一次「顶到上限」");

        let d = decode(r.bytes());
        let got = d
            .recs
            .iter()
            .find(|x| x.kind == Kind::Val && x.sid == missed)
            .unwrap();
        assert_eq!(got.value, 255, "⭐ 饱和到上限（8 位 ⇒ 255），⛔ 不是截断成某个奇怪的数");
        let e = d.recs.iter().rev().find(|x| x.kind == Kind::End).unwrap();
        assert_eq!(
            e.sid as u8 & end_flag::SATURATED,
            end_flag::SATURATED,
            "END 里要说清「有值顶了」"
        );
    }

    #[test]
    fn 每次开始都从零_两次采集不能混() {
        let tick = sid_of("tick").unwrap();
        let mut r = Recorder::new(100);
        r.begin();
        r.tick(tick, 0, &[]);
        r.tick(tick, 20_000, &[]);
        let first_len = r.records();
        assert!(first_len > 2);
        r.begin(); // ⭐ 再按一次「开始」
        assert_eq!(r.records(), 1, "⛔ 只该剩流头 —— 两次采集混在一起就说不清哪段是哪段");
        assert_eq!(decode(r.bytes()).recs.len(), 1);
        assert!(!r.full());
        assert_eq!(r.saturated(), 0);
    }

    /// ⭐⭐ **负载量一下**（躲开 `make check`，要跑就 `--ignored`）。
    ///
    /// 用户 2026-12-05 追问过："1 ms 内到底能可靠输出多少个 VCD 信号？"
    /// ⇒ 这条测试就是**我们这边的那个数**：先量出来，再谈要不要缩。
    #[test]
    #[ignore = "量开销用的，不进 make check（跑法：cargo test -p robot-core --release -- --ignored --nocapture 负载)"]
    fn 负载_一拍发多少条多少字节() {
        /// 一个真实的控制拍：**每拍发全**（用户定的）
        fn one_tick(out: &mut Vec<u8>, s: &mut Seq, t: u64, period: u64) {
            encode(&Rec::ts(s.next(), t), out);
            encode(&Rec::val(s.next(), sid_of("tick").unwrap(), t), out); // ⭐ 值 = 时间戳
            // ⚠️ **按名字取号**（和示例生成器同一个理由：⛔ 别手抄数字）
            for (name, v) in [
                ("period_us", period),
                ("work_us", 3000),
                ("read_us", 1500),
                ("calc_us", 800),
                ("write_us", 600),
                ("idle_us", period - 6000),
                ("all_missing", 0),
                ("release", 0),
                ("writes", 10),
                ("missed", 0),
                ("suspended", 0),
                ("suspend_ms", 0),
            ] {
                encode(&Rec::val(s.next(), sid_of(name).unwrap(), v), out);
            }
        }

        let mut b = Vec::new();
        let mut s = Seq::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        for i in 0..50u64 {
            one_tick(&mut b, &mut s, i * 20000, if i == 10 { 45000 } else { 20000 });
        }
        encode(&Rec::end(b.len() as u64 / REC_LEN as u64, 0, 0), &mut b);

        let n = b.len() / REC_LEN;
        let per_tick = n as f64 / 50.0;
        println!("  ── 我们的负载（50 拍 = 1 秒 @ 50 Hz，每拍发全）──");
        println!("  {n} 条 · {} 字节 · 每拍 {per_tick:.0} 条 / {:.0} 字节",
                 b.len(), b.len() as f64 / 50.0);
        println!("  ⇒ 每秒 {} 字节（{:.1} KB/s）· 每毫秒 {:.2} 条 / {:.1} 字节",
                 b.len(), b.len() as f64 / 1024.0, n as f64 / 1000.0, b.len() as f64 / 1000.0);
        println!("  ⇒ 每条 {REC_LEN} 字节（参考实现 4 字节 ⇒ 3 倍）");
        println!("  ⇒ 条数可预测：2 + {per_tick:.0}×拍数 = 2 + {:.0}×50 = {} ✓ 对账用",
                 per_tick, 2 + per_tick as u64 * 50);

        // 编码一条要多久（宿主机；⚠️ 板上会慢一些，这只是量级）
        let iters = 2_000_000;
        let t0 = std::time::Instant::now();
        let mut sink = Vec::with_capacity(iters * REC_LEN);
        let mut s2 = Seq::new();
        for i in 0..iters {
            encode(&Rec::val(s2.next(), (i % 13) as u16 + 1, i as u64), &mut sink);
        }
        let el = t0.elapsed();
        println!("  编码 {iters} 条用了 {el:?} ⇒ **{:.1} ns/条**（宿主机）",
                 el.as_nanos() as f64 / iters as f64);
        println!("  对照：50 Hz 一秒 700 条 ⇒ 编码花 {:.1} µs/秒",
                 700.0 * el.as_nanos() as f64 / iters as f64 / 1000.0);

        assert!(per_tick <= 15.0, "一拍 14 条（1 锚 + 13 信号）—— 涨上去要看是不是加了信号");
    }

    /// ⭐ 生成一个**给人看的**示例：20 拍正常 + **一拍卡了** + **一拍整拍没读到**。
    ///
    /// ⚠️ 写到 `cache/trace-demo/`（给用户拿去看的产物，`cache/` 不进版本库）。
    #[test]
    fn 生成示例vcd_带一个已知的坏拍() {
        let mut b = Vec::new();
        let mut s = Seq::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        let mut t = 0u64;
        for i in 0..24 {
            encode(&Rec::ts(s.next(), t), &mut b);
            encode(&Rec::val(s.next(), sid_of("tick").unwrap(), t), &mut b); // ⭐ 值就是这一拍的时间戳
            // ⭐ 第 12 拍：**故意卡一下**（45 ms，超过 20 ms 的预算）
            let period = if i == 12 { 45000 } else { 20000 };
            // ⚠️ **按名字取号** —— ⛔ 别手抄数字（我手抄过一次，把 10 发给了现在 1 位的开关，
            //    被 `ValueTooWide` 当场逮住 —— 又一次印证"能算出来的就别抄"）
            for (name, v) in [
                ("period_us", period),
                ("work_us", if i == 12 { 43000 } else { 3000 }),
                ("read_us", 1500),
                ("calc_us", 800),
                ("write_us", 600),
                ("idle_us", period - 6000),
                // ⭐ 第 18 拍：**整拍一台都没读到**
                ("all_missing", if i == 18 { 1 } else { 0 }),
                ("release", 0),
                ("writes", if i == 18 { 0 } else { 10 }),
                ("missed", if i == 18 { 10 } else { 0 }),
                ("suspended", 0),
                ("suspend_ms", 0),
            ] {
                encode(&Rec::val(s.next(), sid_of(name).expect("示例里的名字写错了"), v), &mut b);
            }
            t += period;
        }
        encode(&Rec::end(b.len() as u64 / REC_LEN as u64, 0, 0), &mut b);

        let (vcd, d) = to_vcd(&b, "robotd").expect("自己造的示例必须解得出来");
        assert_eq!(d.tail, 0);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../cache/trace-demo");
        std::fs::create_dir_all(&dir).expect("建不出目录就报出来，别静默跳过");
        let p = dir.join("demo-trace.vcd");
        std::fs::write(&p, vcd).expect("写不出去就报出来，别静默跳过");
        println!("示例 VCD 写到 {}", p.display());
    }
}
