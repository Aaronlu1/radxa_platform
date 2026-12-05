//! **波形断言** —— 把"看波形"变成"**机械判据**"。
//!
//! > 方案见 [docs/VCD与LOG调试工具-方案.md] 第四节。
//! > 🔁 思路来自参考实现的 `vcdcheck.py`（四种 `kind` + 一个防误报的细节）。
//!
//! ── ⭐ 为什么它住在 `core` 而且**跑在记录上**（不是跑在 VCD 文本上）──────────
//!   · 判据是**纯逻辑** ⇒ 宿主机单测 ✓（同 `panel` / `logline` 那两处）
//!   · 记录里**本来就有**信号号 + 值 + 时刻 ⇒ **不用再把 VCD 解析回来** ✓
//!     （⛔ 那等于给同一个格式写第二个解析器，两边一定会漂开）
//!   · ⚠️ 代价：**不能拿它去判别人的 VCD**（那要另写一条 VCD 解析的路）
//!
//! ── 📄 判据文件（一行一条，`#` 是注释）──────────────────────────
//! ```text
//!   exists          <信号>                    [min_count=N] [name=…]
//!   period          <信号> min_us=A max_us=B  [name=…]
//!   sequence        <何时> <应当出现> within_us=N [allow_truncated_tail=yes]
//!   signal_at_event <事件> <信号> equals=V    [name=…]
//! ```
//! ⭐ 四种够不够？照参考实现那四种起步 —— 不够再加一种（加一种就同时加一条测试）。
//!
//! ── ⚠️ 两条"不猜"的规矩 ────────────────────────────────────────
//!   ① **信号名找不到 ⇒ 判失败**（⛔ 不是跳过）：**"没测"和"通过"是两件事**
//!   ② **周期**：带时间戳的信号（值就是 µs）⇒ 拿**相邻两个值相减**（最准）；
//!      事件信号 ⇒ 拿**它们出现的时刻（TS）相减** ✓

use crate::trace::{Kind, Rec, Signal};

/// 一条判据
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Check {
    /// 出现过至少 `min_count` 次
    Exists { signal: String, min_count: usize, name: String },
    /// 周期落在 `[min_us, max_us]`
    Period { signal: String, min_us: u64, max_us: u64, name: String },
    /// `when` 之后 `within_us` 内必须出现 `expect`
    Sequence {
        when: String,
        expect: String,
        within_us: u64,
        /// ⭐ 采集**恰好在周期中途停**时，最后一个 `when` 之后不会再有 `expect`
        ///    —— 开了就不算失败（防**误报**，同参考实现那个细节）
        allow_truncated_tail: bool,
        name: String,
    },
    /// `event` 那一刻，`signal` 的值等于 `equals`
    SignalAtEvent { event: String, signal: String, equals: u64, name: String },
}

impl Check {
    pub fn name(&self) -> &str {
        match self {
            Check::Exists { name, .. }
            | Check::Period { name, .. }
            | Check::Sequence { name, .. }
            | Check::SignalAtEvent { name, .. } => name,
        }
    }
}

/// 拆一份判据文件。⛔ 拆不出来就**报错**（带上行号）—— 不猜、不跳过
pub fn parse_spec(text: &str) -> Result<Vec<Check>, String> {
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let whole = raw.split('#').next().unwrap_or("").trim();
        if whole.is_empty() {
            continue;
        }
        // ⭐ `name=` **吃掉这一行剩下的全部**（它是给人看的标签，惯例放最后）——
        //    ⚠️ 先把它切出去，免得标签里的空格被当成位置参数
        let (line, name) = match whole.split_once(" name=") {
            Some((head, tail)) => (head.trim(), tail.trim().to_string()),
            None => (whole, whole.to_string()),
        };
        let mut it = line.split_whitespace();
        let kind = it.next().unwrap_or("");
        let pos: Vec<&str> = it.clone().filter(|w| !w.contains('=')).collect();
        let opt = |k: &str| -> Option<&str> {
            let pfx = format!("{k}=");
            line.split_whitespace().find_map(|w| w.strip_prefix(pfx.as_str()))
        };
        let optn = |k: &str| opt(k).and_then(|v| v.parse::<u64>().ok());
        let need = |k: &str| optn(k).ok_or_else(|| format!("第 {} 行缺 {k}=", i + 1));
        let named = || name.clone();
        let c = match kind {
            "exists" => {
                let s = pos.first().ok_or_else(|| format!("第 {} 行缺信号名", i + 1))?;
                Check::Exists {
                    signal: s.to_string(),
                    min_count: optn("min_count").unwrap_or(1) as usize,
                    name: named(),
                }
            }
            "period" => {
                let s = pos.first().ok_or_else(|| format!("第 {} 行缺信号名", i + 1))?;
                Check::Period {
                    signal: s.to_string(),
                    min_us: need("min_us")?,
                    max_us: need("max_us")?,
                    name: named(),
                }
            }
            "sequence" => {
                if pos.len() < 2 {
                    return Err(format!("第 {} 行 sequence 要两个信号名", i + 1));
                }
                Check::Sequence {
                    when: pos[0].to_string(),
                    expect: pos[1].to_string(),
                    within_us: need("within_us")?,
                    allow_truncated_tail: opt("allow_truncated_tail") == Some("yes"),
                    name: named(),
                }
            }
            "signal_at_event" => {
                if pos.len() < 2 {
                    return Err(format!("第 {} 行 signal_at_event 要两个信号名", i + 1));
                }
                Check::SignalAtEvent {
                    event: pos[0].to_string(),
                    signal: pos[1].to_string(),
                    equals: need("equals")?,
                    name: named(),
                }
            }
            other => return Err(format!("第 {} 行：不认识的判据「{other}」", i + 1)),
        };
        out.push(c);
    }
    Ok(out)
}

/// 一条判据的结果
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Verdict {
    Pass,
    Fail(String),
}

/// 整份报告
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Report {
    pub items: Vec<(String, Verdict)>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.items.iter().all(|(_, v)| *v == Verdict::Pass)
    }
    pub fn failed(&self) -> usize {
        self.items.iter().filter(|(_, v)| *v != Verdict::Pass).count()
    }
    /// 给人看的
    pub fn text(&self) -> String {
        let mut s = String::new();
        for (name, v) in &self.items {
            match v {
                Verdict::Pass => s.push_str(&format!("  ✅ {name}\n")),
                Verdict::Fail(why) => s.push_str(&format!("  ❌ {name} —— {why}\n")),
            }
        }
        s.push_str(&format!(
            "\n  {} 条判据：{} 过 · {} 不过\n",
            self.items.len(),
            self.items.len() - self.failed(),
            self.failed()
        ));
        s
    }
}

/// ⭐ **按名字找信号** —— 接受**叶名**（`tick`）和**全路径**（`loop.ts.tick` / `robotd.loop.ts.tick`）
///
/// ⚠️ 宽松匹配是**有意的**（同参考实现那句"先精确匹配，再尝试补/去前缀"）：
///    判据文件不该被"要不要写 robotd."这种事绊住。
pub fn find_signal<'a>(signals: &'a [Signal], name: &str) -> Option<(u16, &'a Signal)> {
    let want = name.trim();
    let leaf = want.rsplit('.').next().unwrap_or(want);
    signals
        .iter()
        .position(|s| s.name == want || s.name == leaf)
        .map(|i| (i as u16 + 1, &signals[i]))
}

/// 一次"出现"：信号在 `t_us` 这一刻有个值（或事件发生了）
#[derive(Clone, Copy, Debug)]
struct Hit {
    t_us: u64,
    value: u64,
}

/// 把某个信号的出现点全抓出来。
///
/// ⭐ **时刻**取"最近一条 TS"（也就是这条记录被记下的那一刻）；
///    对**带时间戳的信号**来说，那正好等于它自己的值 ✓
fn hits(recs: &[Rec], sid: u16) -> Vec<Hit> {
    let mut out = Vec::new();
    let mut t = 0u64;
    for r in recs {
        match r.kind {
            Kind::Ts => t = r.value,
            Kind::Val if r.sid == sid => out.push(Hit { t_us: t, value: r.value }),
            _ => {}
        }
    }
    out
}

/// 在 `t` 这一刻，`sid` 的值是多少（取最近一条 ≤ t 的）—— VCD 的语义
fn value_at(recs: &[Rec], sid: u16, t: u64) -> Option<u64> {
    let mut out = None;
    let mut now = 0u64;
    for r in recs {
        match r.kind {
            Kind::Ts => now = r.value,
            Kind::Val if r.sid == sid && now <= t => out = Some(r.value),
            _ => {}
        }
    }
    out
}

/// ⭐⭐ **跑判据**。
///
/// ⚠️ **不猜**：信号名找不到 ⇒ **判失败**（"没测"和"通过"是两件事）；
///    采到的样本不够（比如周期至少要两次出现）⇒ 也**判失败**（⛔ 不是"通过"）。
pub fn run(spec: &[Check], recs: &[Rec], signals: &[Signal]) -> Report {
    let mut rep = Report::default();
    for c in spec {
        let (name, v) = match c {
            Check::Exists { signal, min_count, name } => {
                let v = match find_signal(signals, signal) {
                    None => Verdict::Fail(format!("信号「{signal}」不在信号表里")),
                    Some((sid, _)) => {
                        let n = hits(recs, sid).len();
                        if n >= *min_count {
                            Verdict::Pass
                        } else {
                            Verdict::Fail(format!("只出现 {n} 次（要 ≥{min_count}）"))
                        }
                    }
                };
                (name.clone(), v)
            }
            Check::Period { signal, min_us, max_us, name } => {
                let v = match find_signal(signals, signal) {
                    None => Verdict::Fail(format!("信号「{signal}」不在信号表里")),
                    Some((sid, sig)) => {
                        let h = hits(recs, sid);
                        // ⭐ 周期怎么算：**带时间戳的信号** ⇒ 相邻两个**值**相减（最准）；
                        //    事件/开关 ⇒ 相邻两次**出现时刻**相减
                        let p: Vec<u64> = if sig.kind.is_value() {
                            h.iter().map(|x| x.value).collect::<Vec<_>>().windows(2)
                                .map(|w| w[1].saturating_sub(w[0])).collect()
                        } else {
                            h.iter().map(|x| x.t_us).collect::<Vec<_>>().windows(2)
                                .map(|w| w[1].saturating_sub(w[0])).collect()
                        };
                        if p.is_empty() {
                            Verdict::Fail("一次都没出现（或只出现一次）—— 算不出周期".into())
                        } else {
                            let worst_hi = p.iter().copied().max().unwrap_or(0);
                            let worst_lo = p.iter().copied().min().unwrap_or(0);
                            if worst_lo >= *min_us && worst_hi <= *max_us {
                                Verdict::Pass
                            } else {
                                Verdict::Fail(format!(
                                    "周期越界：最小 {worst_lo} µs · 最大 {worst_hi} µs（要在 {min_us}~{max_us}）"
                                ))
                            }
                        }
                    }
                };
                (name.clone(), v)
            }
            Check::Sequence { when, expect, within_us, allow_truncated_tail, name } => {
                let v = match (find_signal(signals, when), find_signal(signals, expect)) {
                    (None, _) => Verdict::Fail(format!("信号「{when}」不在信号表里")),
                    (_, None) => Verdict::Fail(format!("信号「{expect}」不在信号表里")),
                    (Some((wa, _)), Some((ex, _))) => {
                        let a = hits(recs, wa);
                        let b = hits(recs, ex);
                        let mut bad = 0;
                        let mut last_checked = a.len();
                        for (i, x) in a.iter().enumerate() {
                            match b.iter().find(|y| y.t_us >= x.t_us && y.t_us - x.t_us <= *within_us)
                            {
                                Some(_) => {}
                                None => {
                                    // ⭐ 只有**最后一个** `when` 允许"后面还没来"
                                    if *allow_truncated_tail && i + 1 == a.len() {
                                        last_checked = i;
                                        break;
                                    }
                                    bad += 1;
                                }
                            }
                        }
                        let _ = last_checked;
                        if bad == 0 {
                            Verdict::Pass
                        } else {
                            Verdict::Fail(format!(
                                "{bad}/{n} 次 `{when}` 之后 {within_us} µs 内没等到 `{expect}`",
                                n = a.len()
                            ))
                        }
                    }
                };
                (name.clone(), v)
            }
            Check::SignalAtEvent { event, signal, equals, name } => {
                let v = match (find_signal(signals, event), find_signal(signals, signal)) {
                    (None, _) => Verdict::Fail(format!("信号「{event}」不在信号表里")),
                    (_, None) => Verdict::Fail(format!("信号「{signal}」不在信号表里")),
                    (Some((ev, _)), Some((sid, _))) => {
                        let bad: Vec<u64> = hits(recs, ev)
                            .iter()
                            .filter(|x| value_at(recs, sid, x.t_us) != Some(*equals))
                            .map(|x| x.t_us)
                            .collect();
                        if bad.is_empty() {
                            Verdict::Pass
                        } else {
                            Verdict::Fail(format!(
                                "有 {} 处：`{event}` 那一刻 `{signal}` 不是 {equals}（头一次在 {bad:?}）",
                                bad.len()
                            ))
                        }
                    }
                };
                (name.clone(), v)
            }
        };
        rep.items.push((name, v));
    }
    rep
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::{encode, table_hash, Seq, SIGNALS};

    /// 造一段**好**的流：`n` 拍，每拍 20 ms（`bad_at` 那一拍故意拉长）
    fn stream(n: u64, bad_at: Option<u64>, missing_at: Option<u64>) -> Vec<Rec> {
        let mut b = Vec::new();
        let mut s = Seq::new();
        encode(&Rec::hdr(table_hash()), &mut b);
        let mut t = 0u64;
        for i in 0..n {
            let period = if Some(i) == bad_at { 45_000 } else { 20_000 };
            encode(&Rec::ts(s.next(), t), &mut b);
            encode(&Rec::val(s.next(), find("tick"), t), &mut b);
            encode(&Rec::val(s.next(), find("period_us"), period), &mut b);
            encode(&Rec::val(s.next(), find("work_us"), 1_000), &mut b);
            encode(
                &Rec::val(s.next(), find("all_missing"), if Some(i) == missing_at { 1 } else { 0 }),
                &mut b,
            );
            t += period;
        }
        encode(&Rec::end(b.len() as u64 / crate::trace::REC_LEN as u64, 0, 0), &mut b);
        crate::trace::decode(&b).recs
    }

    fn find(name: &str) -> u16 {
        crate::trace::sid_of(name).unwrap()
    }

    fn spec(s: &str) -> Vec<Check> {
        parse_spec(s).expect("这份判据该拆得出来")
    }

    #[test]
    fn 判据文件的四种都能拆() {
        let c = spec(
            "# 注释\n\
             exists tick min_count=3 name=拍数\n\
             period tick min_us=18000 max_us=22000\n\
             sequence tick period_us within_us=100000 allow_truncated_tail=yes\n\
             signal_at_event tick all_missing equals=0\n",
        );
        assert_eq!(c.len(), 4);
        assert_eq!(c[0].name(), "拍数", "写了 name 就用它");
        assert_eq!(c[1].name(), "period tick min_us=18000 max_us=22000", "没写就用原文");
        // ⛔ 拆不出来要**报错带行号**，不猜
        for bad in ["period", "period tick", "exists", "kinds tick", "signal_at_event tick"] {
            let e = parse_spec(bad);
            assert!(e.is_err(), "`{bad}` 该报错");
        }
        assert!(parse_spec("period tick\n").unwrap_err().contains("第 1 行"));
    }

    #[test]
    fn 信号名_叶名和全路径都认() {
        assert!(find_signal(SIGNALS, "tick").is_some());
        assert!(find_signal(SIGNALS, "loop.ts.tick").is_some(), "带上 scope 也要认");
        assert!(find_signal(SIGNALS, "robotd.loop.ts.tick").is_some(), "带上根也要认");
        assert!(find_signal(SIGNALS, "没有这根").is_none());
    }

    #[test]
    fn 好的那段要全过_不许误报() {
        // ⭐ "判据自己别误报" —— 这一段是好的，任何一条判失败都是判据的错
        let recs = stream(30, None, None);
        let c = spec(
            "exists tick min_count=30\n\
             period tick min_us=19000 max_us=21000\n\
             signal_at_event tick all_missing equals=0\n",
        );
        let rep = run(&c, &recs, SIGNALS);
        assert!(rep.ok(), "健康的流不该被挑出毛病：\n{}", rep.text());
    }

    #[test]
    fn 坏拍要被抓到_而且说得清() {
        // ⭐⭐ 这就是方案里那条**负向验证**：人为造一个坏拍 ⇒ 断言必须报出来
        let recs = stream(30, Some(12), None);
        let rep = run(&spec("period tick min_us=19000 max_us=21000"), &recs, SIGNALS);
        assert!(!rep.ok(), "第 12 拍拉到 45 ms，周期判据必须抓到");
        let why = match &rep.items[0].1 {
            Verdict::Fail(w) => w.clone(),
            Verdict::Pass => unreachable!(),
        };
        assert!(why.contains("45000"), "要说清是多大：{why}");
    }

    #[test]
    fn 整拍没读到也要被抓到() {
        let recs = stream(30, None, Some(18));
        let rep = run(
            &spec("signal_at_event tick all_missing equals=0"),
            &recs,
            SIGNALS,
        );
        assert!(!rep.ok(), "第 18 拍 all_missing=1，这条判据必须抓到");
    }

    #[test]
    fn 信号名找不到_判失败而不是跳过() {
        // ⚠️ "没测"和"通过"是两件事
        let recs = stream(5, None, None);
        let rep = run(&spec("exists 没有这根 min_count=1"), &recs, SIGNALS);
        assert!(!rep.ok(), "⛔ 信号不在表里 ⇒ 必须判失败，而不是当作通过");
    }

    #[test]
    fn 样本不够也算不过() {
        let recs = stream(1, None, None); // 只有一拍 ⇒ 算不出周期
        let rep = run(&spec("period tick min_us=1 max_us=99999999"), &recs, SIGNALS);
        assert!(!rep.ok(), "⛔ 只有一次出现 ⇒ 算不出周期 ⇒ 不能报通过");
    }

    #[test]
    fn 采集中途停_允许截断的尾巴不误报() {
        // ⭐ 参考实现那个防误报的细节：采集**恰好在周期中途停**时，
        //    最后一个 `when` 之后不会再有 `expect` ⇒ 开了这个开关就不算失败。
        //
        // ⚠️ 为了真的造出"最后一个 when 之后没有 expect"，得**专门造一段**：
        //    前面的拍两个信号都有，**最后一拍只有 A**（B 还没来，采集就停了）
        let a = find("all_missing");
        let b = find("release");
        let mut buf = Vec::new();
        let mut s = Seq::new();
        encode(&Rec::hdr(table_hash()), &mut buf);
        for i in 0..10u64 {
            encode(&Rec::ts(s.next(), i * 20_000), &mut buf);
            encode(&Rec::val(s.next(), a, 0), &mut buf);
            if i < 9 {
                // ⚠️ 最后一拍**不发 B** —— 模拟"采集恰好在 B 之前停了"
                encode(&Rec::val(s.next(), b, 0), &mut buf);
            }
        }
        encode(&Rec::end(buf.len() as u64 / crate::trace::REC_LEN as u64, 0, 0), &mut buf);
        let recs = crate::trace::decode(&buf).recs;

        let c = spec(
            "sequence all_missing release within_us=100000 allow_truncated_tail=yes\n\
             sequence all_missing release within_us=100000\n",
        );
        let rep = run(&c, &recs, SIGNALS);
        assert_eq!(rep.items[0].1, Verdict::Pass, "开了尾巴豁免 ⇒ 不该报错");
        assert_ne!(
            rep.items[1].1, Verdict::Pass,
            "没开 ⇒ 就该报（这才证明那个开关真的在起作用）"
        );
    }
}
