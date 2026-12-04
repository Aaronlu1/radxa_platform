//! **电源管理的纯逻辑** —— 把 `/sys/power/*` 的内容解析成"**支持什么、现在是哪个**"。
//!
//! ⛔ **不碰文件系统**：读文件是 `pm-probe` 的事，这里只解析（所以能在宿主机上单测）。
//! 🔁 MCU 类比：这就是"**读 SoC 的 PM 寄存器**"那一层 —— 只不过值是从 sysfs 文本里来的。
//!
//! ── 依据（⚠️ 不是我自己编的）────────────────────────────────────
//! 官方：<https://www.kernel.org/doc/html/latest/admin-guide/pm/sleep-states.html>
//! “the Linux kernel can support **up to four** system sleep states”：
//!   `s2idle`（Suspend-to-Idle）· `standby`（shallow）· `deep`（Suspend-to-RAM）· `disk`（Hibernate）
//! 接口：`/sys/power/state`（能写哪些词）· `/sys/power/mem_sleep`（`mem` 具体是哪个变体）·
//!       `/sys/power/disk`（hibernate 的模式，不支持时**文件不存在**）
//!
//! ⭐⭐ **一条最容易数错的**（官方文档明说）：
//! > **写 `freeze` 和「`mem_sleep=s2idle` + 写 `mem`」是【同一个状态】的两条入口。**
//! ⇒ 直接数 `/sys/power/state` 里的词，会把 s2idle **数两遍** ✗
//!   所以这里按 **kind 去重** ✓ —— 而且这条**有单测钉着**。

/// 系统睡眠态的**种类**（官方那四种）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `s2idle` / `freeze` —— 纯软件：冻结用户态 + 设备进低功耗，CPU 进最深 idle
    S2Idle,
    /// `standby` / `shallow` —— 再多做"非启动 CPU 下线 + 低层系统功能挂起"
    Standby,
    /// `deep` —— Suspend-to-RAM：除内存自刷新外全进低功耗
    S2Ram,
    /// `disk` —— 存盘（**这块板没有**：`/sys/power/disk` 不存在）
    Hibernate,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::S2Idle => "s2idle",
            Kind::Standby => "standby(shallow)",
            Kind::S2Ram => "deep(S2RAM)",
            Kind::Hibernate => "disk(hibernate)",
        }
    }
}

/// 一种睡眠态 + **怎么进它**（⭐ 把"怎么进"一起带着，别让调用方去猜）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mode {
    pub kind: Kind,
    /// 进这个状态要**写什么** —— 人能照着敲，脚本能照着跑。
    pub how: String,
}

fn words(s: &str) -> Vec<String> {
    s.split_whitespace().map(|w| w.to_string()).collect()
}

/// 解析 `/sys/power/mem_sleep` → `(支持的变体, 当前选中的那个)`。
///
/// 格式形如 `s2idle [deep]` —— ⭐ **方括号里的就是当前选中的**。
pub fn parse_mem_sleep(s: &str) -> (Vec<String>, Option<String>) {
    let mut all = Vec::new();
    let mut sel = None;
    for w in words(s) {
        let (name, is_sel) = match (w.strip_prefix('['), w.strip_suffix(']')) {
            (Some(_), _) => (w.trim_start_matches('[').trim_end_matches(']').to_string(), true),
            (None, Some(_)) => (w.trim_start_matches('[').trim_end_matches(']').to_string(), true),
            _ => (w.clone(), false),
        };
        if is_sel {
            sel = Some(name.clone());
        }
        all.push(name);
    }
    (all, sel)
}

/// ⭐⭐ **这块板实际有几种**系统睡眠态 —— **按 kind 去重过的**。
///
/// * `state` —— `/sys/power/state` 的内容（如 `freeze mem`）
/// * `mem_sleep` —— `/sys/power/mem_sleep` 的内容（如 `s2idle [deep]`）；没有就传空串
///
/// ⚠️ **为什么必须去重**：`freeze` 和 `mem_sleep=s2idle` 是**同一个状态**（官方文档原话）✓
pub fn sleep_modes(state: &str, mem_sleep: &str) -> Vec<Mode> {
    let st = words(state);
    let (variants, _sel) = parse_mem_sleep(mem_sleep);
    let mut out: Vec<Mode> = Vec::new();
    let mut push = |kind: Kind, how: &str| {
        if !out.iter().any(|m| m.kind == kind) {
            out.push(Mode { kind, how: how.to_string() });
        }
    };

    // `freeze` 和 `mem_sleep=s2idle` → 同一个 S2Idle ✓
    if st.iter().any(|w| w == "freeze") || variants.iter().any(|v| v == "s2idle") {
        // ⭐ 优先报"直接写 freeze"那条（少一步），没有才报 mem 那条
        if st.iter().any(|w| w == "freeze") {
            push(Kind::S2Idle, "echo freeze > /sys/power/state");
        } else {
            push(Kind::S2Idle, "echo s2idle > /sys/power/mem_sleep; echo mem > /sys/power/state");
        }
    }
    if st.iter().any(|w| w == "standby") || variants.iter().any(|v| v == "shallow") {
        push(Kind::Standby, "echo standby > /sys/power/state");
    }
    if variants.iter().any(|v| v == "deep") {
        push(Kind::S2Ram, "echo deep > /sys/power/mem_sleep; echo mem > /sys/power/state");
    }
    if st.iter().any(|w| w == "disk") {
        push(Kind::Hibernate, "echo disk > /sys/power/state");
    }
    out
}

/// 解析 cpufreq 的可用频率（`408000 600000 …`）—— 给"频率对功耗的影响"那组实验用。
pub fn parse_freqs(s: &str) -> Vec<u32> {
    let mut v: Vec<u32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    v.sort_unstable();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 🧪 **这块板的真实内容**（2026-12-04 实测：`freeze mem` + `s2idle [deep]`）。
    ///
    /// ⭐ 这条测试就是"**到底有几种**"的答案：**2 种** —— 不是 3 种 ✗
    ///    （`freeze` 和 `mem_sleep=s2idle` 是同一个状态 ✓）
    #[test]
    fn 这块板上有两种_不是三种() {
        let m = sleep_modes("freeze mem", "s2idle [deep]");
        assert_eq!(m.len(), 2, "实际：{m:?}");
        assert_eq!(m[0].kind, Kind::S2Idle);
        assert_eq!(m[1].kind, Kind::S2Ram);
        // ⛔ 没有 standby（mem_sleep 里没有 shallow）· ⛔ 没有 hibernate
        assert!(!m.iter().any(|x| x.kind == Kind::Standby));
        assert!(!m.iter().any(|x| x.kind == Kind::Hibernate));
    }

    /// ⭐⭐ **去重那条**：只有 `mem_sleep=s2idle` 时，也只能出一种 S2Idle ✓
    #[test]
    fn 同一个状态不许数两遍() {
        // 只有 freeze + mem(=s2idle) —— 一条 S2Idle，不能变两条
        let m = sleep_modes("freeze mem", "s2idle");
        assert_eq!(m.iter().filter(|x| x.kind == Kind::S2Idle).count(), 1, "{m:?}");
        // 只有 mem(=s2idle)、没有 freeze —— 还是**一条**，而且 how 是 mem 那条
        let m = sleep_modes("mem", "s2idle");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].kind, Kind::S2Idle);
        assert!(m[0].how.contains("mem_sleep"), "该走 mem 那条入口：{}", m[0].how);
        // 而且有 freeze 时**优先报 freeze**（少一步）
        let m = sleep_modes("freeze mem", "s2idle");
        assert!(m[0].how.starts_with("echo freeze"), "有 freeze 就该直接报它：{}", m[0].how);
    }

    #[test]
    fn 官方那四种都能认出来() {
        let m = sleep_modes("freeze standby mem disk", "s2idle shallow deep");
        assert_eq!(m.len(), 4);
        assert_eq!(m.iter().map(|x| x.kind).collect::<Vec<_>>(),
                   vec![Kind::S2Idle, Kind::Standby, Kind::S2Ram, Kind::Hibernate]);
    }

    #[test]
    fn 一个都不支持时是空的() {
        assert!(sleep_modes("", "").is_empty());
    }

    #[test]
    fn mem_sleep_的方括号就是当前选中的() {
        let (all, sel) = parse_mem_sleep("s2idle [deep]");
        assert_eq!(all, vec!["s2idle", "deep"]);
        assert_eq!(sel.as_deref(), Some("deep"));
        // 没有方括号 → 没有"选中"（别瞎猜一个）
        let (all, sel) = parse_mem_sleep("s2idle deep");
        assert_eq!(all.len(), 2);
        assert_eq!(sel, None);
        // 空 → 都空
        let (all, sel) = parse_mem_sleep("");
        assert!(all.is_empty() && sel.is_none());
    }

    #[test]
    fn 频率表解析且排序() {
        assert_eq!(parse_freqs("1800000 408000 1416000"),
                   vec![408_000, 1_416_000, 1_800_000]);
        assert!(parse_freqs("").is_empty());
        // 坏值不许 panic（sysfs 里的东西不能全信）
        assert_eq!(parse_freqs("408000 abc 600000"), vec![408_000, 600_000]);
    }
}
