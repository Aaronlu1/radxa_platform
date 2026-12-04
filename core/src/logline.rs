//! **日志行**的解析 —— 把 rsyslog 那行文本拆成「**哪个模块** · **多严重** · 说了什么」。
//!
//! ⛔ **不碰文件系统**：读文件是 `webd` 的事，这里只解析（所以能在宿主机上单测）。
//!
//! ── 为什么需要它（"日志按模块/层级分着看"的落点）──────────────────
//! ⭐ 两边的取舍撞在一起了：
//!   · `journal` **有**结构（单元 / 优先级）✓ 但是**二进制** ✗ ——
//!     而 `webd` 是**零依赖**的（只用 std）✗ 解析不了它
//!   · `syslog` 是**纯文本** ✓ 但 Debian 的**默认模板把优先级省掉了** ✗
//! ⇒ ⭐⭐ 解法：**给 rsyslog 换个模板**（`board/logging/50-radxa.conf` ✓）把那两样都写进文本，
//!    于是这里**读文本 + 拆字段**就够 ✓ —— **不引入任何依赖** ✓
//!
//! ── 行长这样（模板给的）────────────────────────────────────────
//! ```text
//! 2026-12-04T08:30:00+08:00 radxa-zero3w webd[493945]: [info] webd 起来了
//! └──────── 时间 ────────┘ └─ 主机 ─┘ └─ tag ──┘ └级别┘ └─ 消息 ─┘
//! ```
//! ⚠️ **拆不出来就返回 `None`** —— 不猜、不硬凑 ✓
//!    （日志里混着**别的来源**的行：内核的、systemd 自己的、还有**换模板之前**的老行 ✓）
//!    ⭐ 而 "拆不出来" 和 "拆出来是空的" 是两件事 ✓（这条线一贯的规矩）

/// syslog 的八个级别（⚠️ 顺序 = 严重程度，**不是**字母序）。
///
/// 🔁 MCU 类比：就是 `LOG_ERR` / `LOG_WARNING` 那一套 ✓ ——
///    只不过值是从**文本**里读的。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Emerg,
    Alert,
    Crit,
    Err,
    Warning,
    Notice,
    Info,
    Debug,
}

impl Level {
    /// ⚠️ 认的是 **syslog 的规范词**（`err` 不是 `error` ✓ / `warning` 不是 `warn` ✗）——
    ///    但模板两边都见过，所以**两种都收** ✓
    pub fn parse(s: &str) -> Option<Level> {
        match s.to_ascii_lowercase().as_str() {
            "emerg" | "panic" => Some(Level::Emerg),
            "alert" => Some(Level::Alert),
            "crit" | "critical" => Some(Level::Crit),
            "err" | "error" => Some(Level::Err),
            "warning" | "warn" => Some(Level::Warning),
            "notice" => Some(Level::Notice),
            "info" => Some(Level::Info),
            "debug" => Some(Level::Debug),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Level::Emerg => "emerg",
            Level::Alert => "alert",
            Level::Crit => "crit",
            Level::Err => "err",
            Level::Warning => "warning",
            Level::Notice => "notice",
            Level::Info => "info",
            Level::Debug => "debug",
        }
    }
    /// 排序用（越大越严重）。⭐ 过滤用得上：`>= Warning`。
    pub fn rank(self) -> u8 {
        match self {
            Level::Debug => 0,
            Level::Info => 1,
            Level::Notice => 2,
            Level::Warning => 3,
            Level::Err => 4,
            Level::Crit => 5,
            Level::Alert => 6,
            Level::Emerg => 7,
        }
    }
    /// 给页面用的图标（**三重编码**：图标 + 词 + 颜色 —— 别只靠颜色 ✓）。
    pub fn icon(self) -> &'static str {
        match self {
            Level::Emerg | Level::Alert | Level::Crit | Level::Err => "■",
            Level::Warning => "▲",
            Level::Notice | Level::Info => "○",
            Level::Debug => "·",
        }
    }
}

/// 解析出来的一行。
#[derive(Debug, PartialEq, Eq)]
pub struct Line<'a> {
    pub ts: &'a str,
    pub host: &'a str,
    /// 哪个**模块**（`webd` / `robotd` …；`systemd` / `kernel` 也算 ✓）
    pub unit: &'a str,
    /// 进程号（`webd[493945]:` 里的那个；没有就是 `None`）
    pub pid: Option<u32>,
    pub level: Level,
    pub msg: &'a str,
}

/// 拆一行。**拆不出来返回 `None`**（⚠️ 不猜）。
pub fn parse(line: &str) -> Option<Line<'_>> {
    // ① 时间（第一个空格前）② 主机 ③ 剩下的
    let mut it = line.splitn(3, ' ');
    let ts = it.next()?;
    let host = it.next()?;
    let rest = it.next()?;
    if ts.is_empty() || host.is_empty() {
        return None;
    }
    // ⚠️ 时间必须**长得像时间** —— 不然随便一句话都会被当成日志行 ✗
    //    （我们的模板给的是 RFC3339：`2026-12-04T08:30:00+08:00` ✓）
    if !ts.contains('T') || !ts.contains('-') {
        return None;
    }

    // ② `tag:` —— tag 长这样 `webd[493945]:` / `kernel:` / `systemd[1]:`
    let (tag, after) = rest.split_once(':')?;
    let tag = tag.trim();
    if tag.is_empty() {
        return None;
    }
    let (unit, pid) = match tag.split_once('[') {
        Some((u, p)) => (u.trim(), p.trim_end_matches(']').trim().parse().ok()),
        None => (tag, None),
    };

    // ③ `[级别] 消息` —— ⚠️ 老行（换模板之前）没有这一段 → 返回 None ✓
    let after = after.trim_start();
    let level_str = after.strip_prefix('[')?.split_once(']')?.0;
    let level = Level::parse(level_str)?;
    let msg = after.split_once(']')?.1.trim_start();

    Some(Line { ts, host, unit, pid, level, msg })
}

/// 一行**能不能**按我们的模板拆开 —— 给调用方决定"要不要显示它"。
pub fn is_ours(line: &str) -> bool {
    parse(line).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 拆我们模板给的那一行() {
        let l = parse("2026-12-04T08:30:00+08:00 radxa-zero3w webd[493945]: [info] webd 起来了")
            .expect("该拆得开");
        assert_eq!(l.ts, "2026-12-04T08:30:00+08:00");
        assert_eq!(l.host, "radxa-zero3w");
        assert_eq!(l.unit, "webd");
        assert_eq!(l.pid, Some(493945));
        assert_eq!(l.level, Level::Info);
        assert_eq!(l.msg, "webd 起来了");
    }

    /// ⭐ **"拆不出来"要如实返回 `None`** —— 日志里混着别的来源的行：
    ///    内核的、systemd 自己的、**换模板之前**的老行 ✓
    ///    ⚠️ 不许硬凑一个（那会让"没见过"和"解析失败"长得一样 ✗）
    #[test]
    fn 拆不出来的要老实说拆不出来() {
        // Debian 默认模板那种（**没有**级别那一段）
        assert!(parse("Aug 13 14:54:27 radxa-zero3w webd[493945]: webd 起来了").is_none());
        // 内核的（没有 tag 的冒号结构）
        assert!(parse("2026-12-04T08:30:00+08:00 radxa-zero3w kernel message").is_none());
        // 空行 / 半截行 / 随便一句话
        assert!(parse("").is_none());
        assert!(parse("hello world").is_none());
        assert!(parse("随便一句话").is_none());
    }

    #[test]
    fn 级别两边的写法都认() {
        // ⚠️ syslog 的规范词是 `err`，但模板也可能给 `error` —— 两种都收 ✓
        assert_eq!(Level::parse("err"), Some(Level::Err));
        assert_eq!(Level::parse("error"), Some(Level::Err));
        assert_eq!(Level::parse("ERR"), Some(Level::Err));
        assert_eq!(Level::parse("warn"), Some(Level::Warning));
        assert_eq!(Level::parse("warning"), Some(Level::Warning));
        // 不认识的 → None（⚠️ 不猜成 info ✗）
        assert_eq!(Level::parse("whatever"), None);
    }

    /// ⭐ 过滤靠 `rank` —— 而它的顺序**不是字母序**（`err` > `warning` > `info` ✓）
    #[test]
    fn 级别的顺序不是字母序() {
        assert!(Level::Err.rank() > Level::Warning.rank());
        assert!(Level::Warning.rank() > Level::Info.rank());
        assert!(Level::Info.rank() > Level::Debug.rank());
        // 规范那八个等级的先后（syslog 定的）
        let order = [
            Level::Emerg, Level::Alert, Level::Crit, Level::Err,
            Level::Warning, Level::Notice, Level::Info, Level::Debug,
        ];
        for w in order.windows(2) {
            assert!(w[0].rank() > w[1].rank(), "{:?} 该比 {:?} 严重", w[0], w[1]);
        }
    }

    #[test]
    fn 没有_pid_的_tag_也认() {
        let l = parse("2026-12-04T08:30:00+08:00 h kernel: [warning] 有点热").unwrap();
        assert_eq!(l.unit, "kernel");
        assert_eq!(l.pid, None);
        assert_eq!(l.level, Level::Warning);
        assert_eq!(l.msg, "有点热");
    }

    /// ⚠️ 三重编码：级别不能只靠颜色 ✓
    #[test]
    fn 每个级别都有图标和名字() {
        for lv in [Level::Emerg, Level::Err, Level::Warning, Level::Info, Level::Debug] {
            assert!(!lv.icon().is_empty() && !lv.name().is_empty());
            assert_eq!(Level::parse(lv.name()), Some(lv), "往返要一致");
        }
    }
}
