//! 飞特舵机（HD1910 / FT-HLS）：反馈的解析 + **判据** + 写操作的护栏。
//!
//! ⚠️ 判据**留在这里**（Rust，能 `cargo test`），**不要搬进配置文件** ——
//!    那会把可测的东西变成不可测的（见 docs/软件分层-方案.md）。

use robot_core::panel::{Group, Panel, Row};
use robot_core::{JointState, RobotIo, State};

/// ⚠️⚠️ **写操作的护栏：0x28（40）以下不是普通寄存器，是 EEPROM。**
/// 舵机的 **ID（地址 5）和波特率（地址 6）** 就在那里面 ——
/// 写错不是"动一下"，是那台舵机**从总线上消失**。
pub const EEPROM_END: u8 = 40;

/// 反馈区起点（`addr 0x38`）里**已经核实过**的那几个字段。
///
/// ⚠️ 只放核实过的：位置、电压、温度 ——
///    位置对得上（写测试那次它跟着变）、电压落在 2S 窗口里、温度是室温量级，
///    而且参考实现也写「电压 @62、温度 @63」（= 这里的偏移 6 / 7）。
///    **其余字节还没核实，就不往里塞** —— 宁可少给，不要编。
pub fn servo_feedback(id: u8, data: &[u8], status: u8) -> Option<JointState> {
    if data.len() < 8 {
        return None;
    }
    Some(JointState {
        id,
        pos: super::frame::u16_le(&data[0..2]),
        volt: data[6],
        temp: data[7],
        status,
        present: true,
    })
}

/// ⚠️⚠️ **命令型寄存器**：**写下去就是一条命令**，不是"存一个值"。
///
/// 目标位置就是这个性质 —— 所以对它**没有"恢复原值"这回事**：
/// 你写什么，就是**叫它走到哪里**。
///
/// 🧪 **2026-11-30 那次事故的真正根因就在这儿**（当时的复盘没看到这一层）：
///   我的"最保守写测试"实际下发的是：
///     ① 读出目标寄存器的**原值 0**（一个陈旧的值 —— 从没被命令过）
///     ② 写 `0 + 10` → **命令它走到位置 10**（不是"改个配置"）
///     ③ "恢复原值"写回 `0` → ⚠️ **再下一条命令：走到位置 0**
///   而 0 是**行程起点** → 它从 1681 一路朝 0 冲，撞限位、堵转、发热 53 °C。
///
/// ⭐ 教训一句话：**值看起来无害（0）≠ 语义无害（那是"走到行程起点"）。**
/// ⭐ 而且：**对命令型寄存器，"写回原值"不是回滚，是再发一条命令。**
pub const COMMAND_REGS: &[u8] = &[42, 44, 46]; // 目标位置 / 目标时间 / 目标速度

/// 写保护的护栏（纯函数，好测）：
///   ① 只允许写 RAM 区（≥ `EEPROM_END`）—— EEPROM 里有 ID 和波特率
///   ② ⚠️ **拒绝命令型寄存器** —— 对它们"写—读—写回"这套模型**是错的**
pub fn poke_guard(addr: u8) -> Result<(), String> {
    if addr < EEPROM_END {
        return Err(format!(
            "拒绝：地址 {addr}（0x{addr:02X}）在 EEPROM 区（< {EEPROM_END} / 0x{EEPROM_END:02X}）。\n\
             ⚠️ 舵机的 **ID（地址 5）和波特率（地址 6）** 就在 EEPROM 里 ——\n\
             写错不会「动一下」，而是让这台舵机**从总线上消失**。\n\
             poke 只在 RAM 区（≥ {EEPROM_END}）里做写测试。"
        ));
    }
    if COMMAND_REGS.contains(&addr) {
        return Err(format!(
            "拒绝：地址 {addr}（0x{addr:02X}）是**命令型寄存器** —— 写下去就是一条命令。\n\
             ⚠️ poke 的模型是「读 → 写 → 读回 → **恢复原值**」，\n\
             而**对命令型寄存器「恢复原值」不是回滚，是再发一条命令**。\n\
             🧪 2026-11-30 就是这么把 ID 10 弄坏的：\n\
               读到的「原值」是 0（陈旧值）→ 写回 0 = **命令它走到行程起点** → 满行程狂奔 + 堵转发热。\n\
             → 要「让它动一下」，用 `nudge`（它 delta 的是**当前位置**，而且写完**卸力**）。"
        ));
    }
    Ok(())
}

/// 舵机总线那块面板的**判据**：汇总 → (状态, 一句话)。
///
/// ⭐ 抽成纯函数是为了**能在宿主机上测**。这也是"契约"那套设计的关键一条：
///    **契约只解决"怎么描述"，"怎么判"必须留在懂它、而且能单测的地方。**
pub fn bus_verdict(asked: usize, found: usize, volts: &[u8], max_temp: u8, bad: usize) -> (State, String) {
    if asked == 0 {
        return (State::Muted, "没问任何设备".into());
    }
    let vmin = volts.iter().min().copied().unwrap_or(0);
    let vmax = volts.iter().max().copied().unwrap_or(0);
    let missing = asked - found;
    if missing > 0 {
        (State::Critical, format!("{found}/{asked} 在 —— 缺 {missing} 台"))
    } else if bad > 0 {
        (State::Warning, format!("{found}/{asked} 在 · {bad} 台报状态位"))
    } else if vmin > 0 && vmin < 60 {
        // ⚠️ 4.0–8.4 V 是这颗 HD1910 的固件窗口（EEPROM 里读出来的）；低于 6.0 V 该警觉
        (State::Warning, format!("{found}/{asked} 在 · 电压偏低 {:.1} V", vmin as f64 / 10.0))
    } else {
        (
            State::Good,
            format!(
                "{found}/{asked} 在 · {:.1}–{:.1} V · 最高 {max_temp} °C",
                vmin as f64 / 10.0,
                vmax as f64 / 10.0
            ),
        )
    }
}

/// ⭐ **舵机总线那一块面板** —— 读 + 判据 + 契约排版，**只此一份**。
///
/// ⚠️ 为什么它住在 `device`、而不是某一端的 `main.rs`：
///    现在有**两个消费者** —— `servoprobe panel`（人看）和 `robotd`（写文件给网页看）。
///    排版那半边以前是在 `servoprobe` 里**手写 println!** 的 —— 那就是第二份实现；
///    再往 `robotd` 抄一遍就是第三份。→ 搬到这里，两边**只调它**。
///
/// ⚠️ `bus_label` 是**给页面看的短名**（`ttyS2` 这种）—— 它是**板级事实**，
///    所以由调用方传进来，**不写在这一层**（换平台这条要跟着换）。
///
/// ⭐ 参数是 `impl RobotIo`（不是具体的 `Bus`）—— 所以**假躯体也能出这块面板**，
///    判据因此能在宿主机上测（见本模块的测试）。
/// 一次扫描的**统计** —— ⭐ 给 trace 用（`missed` = 有几台没应答）。
///
/// ⚠️ **和面板一起返回**，而不是让调用方再去读一遍：
///    那是**舵机总线**，多读一轮就是多占一次带宽（而且半双工线上就多一份冲突机会）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub asked: usize,
    pub present: usize,
}

impl ScanStats {
    /// ⭐ **有几台没应答** —— ⚠️ "没应答"和"坏了"是两件事（同那台 ID 10 的教训）
    pub fn missed(&self) -> usize {
        self.asked.saturating_sub(self.present)
    }
}

/// 面板（老接口）—— 只是把统计丢掉而已
pub fn servo_panel(io: &mut impl RobotIo, ids: &[u8], bus_label: &str) -> Panel {
    servo_panel_stats(io, ids, bus_label).0
}

/// ⭐ 面板 **+ 这次扫描的统计**（trace 要那个 `missed`）
pub fn servo_panel_stats(
    io: &mut impl RobotIo,
    ids: &[u8],
    bus_label: &str,
) -> (Panel, ScanStats) {
    let states = io.read_joints(ids);
    let stats = ScanStats {
        asked: ids.len(),
        present: states.iter().filter(|s| s.present).count(),
    };

    let found = states.iter().filter(|s| s.present).count();
    let volts: Vec<u8> = states.iter().filter(|s| s.present).map(|s| s.volt).collect();
    let max_temp = states
        .iter()
        .filter(|s| s.present)
        .map(|s| s.temp)
        .max()
        .unwrap_or(0);
    let bad = states.iter().filter(|s| s.present && s.status != 0).count();
    let vmin = volts.iter().min().copied().unwrap_or(0);
    let vmax = volts.iter().max().copied().unwrap_or(0);

    let (state, summary) = bus_verdict(ids.len(), found, &volts, max_temp, bad);
    let max_temp_st = if max_temp >= 60 {
        State::Warning
    } else {
        State::Good
    };

    let mut rows = vec![
        Row::new("在 / 问", format!("{found}/{}", ids.len()))
            .st(if found == ids.len() { State::Good } else { State::Critical }),
        Row::new(
            "电压",
            if volts.is_empty() {
                "—".to_string()
            } else {
                format!("{:.1}–{:.1} V", vmin as f64 / 10.0, vmax as f64 / 10.0)
            },
        ),
        Row::new("最高温度", format!("{max_temp} °C")).st(max_temp_st),
    ];
    for js in &states {
        if !js.present {
            rows.push(Row::new(format!("ID {}", js.id), "没应答").st(State::Critical));
            continue;
        }
        rows.push(
            Row::new(
                format!("ID {}", js.id),
                format!("pos {} · {:.1} V · {} °C", js.pos, js.volt as f64 / 10.0, js.temp),
            )
            .st(if js.status == 0 { State::Good } else { State::Warning }),
        );
    }

    let panel = Panel {
        group: Group::Bus,
        title: "舵机总线".into(),
        bus: bus_label.into(),
        state,
        summary,
        rows,
        actions: Vec::new(),
        body: None,
        note: Some("读得到反馈 = 它在（不用先 ping）；和机身 IMU 同一条线".into()),
    };
    (panel, stats)
}

/// 状态位（**位图，不是编号**）→ 人话。
///
/// ⚠️⚠️ **下面这套位名是「候选」，不是「已核实」** —— 所以每条都带上警告。
///    来由：位名抄自飞特 SCServo SDK 的 `ERRBIT_*`（`ERRBIT_OVERHEAT = 0x04`
///    在 SO-101 那篇报文分析里对得上），**但没在 HD1910 上核对过**。
///    🧪 而且 2026-11-30 的实测**和它矛盾**：ID 10 报 `0x08`，按这套表该是「角度限位」，
///    可它的限位是 0–4095、当时位置 1474 在范围内 —— 反而是它正**堵在机械限位上发热 53 °C**。
///    → 所以 `0x08` 更可能是**过载/堵转**。**这张表在 HD1910 上还没定论。**
pub fn err_meaning(err: u8) -> String {
    const BITS: [(u8, &str); 7] = [
        (0x01, "输入电压"),
        (0x02, "角度传感器"),
        (0x04, "过热"),
        (0x08, "限位/过载（⚠️ 见函数注释：这台机器上更像过载）"),
        (0x10, "校验和"),
        (0x20, "指令"),
        (0x40, "过载?"),
    ];
    if err == 0 {
        return "正常".into();
    }
    let hits: Vec<&str> = BITS
        .iter()
        .filter(|(b, _)| err & b != 0)
        .map(|(_, s)| *s)
        .collect();
    let rest = err & !BITS.iter().fold(0u8, |a, (b, _)| a | b);
    let mut s = hits.join(" + ");
    if rest != 0 {
        s.push_str(&format!(" + 未知位 0x{rest:02X}"));
    }
    format!("状态位 0x{err:02X} = {s}（⚠️ 位名未在 HD1910 上核实）")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 反馈只取核实过的那几个字节() {
        // 板上实测的那一帧：[145,6, 0,0, 0,0, 75, 30, 0, 0, 0, 145,6, 8,0]
        let d = [145u8, 6, 0, 0, 0, 0, 75, 30, 0, 0, 0, 145, 6, 8, 0];
        let js = servo_feedback(10, &d, 0).expect("15 字节应该解析得出来");
        assert_eq!(js.id, 10);
        assert_eq!(js.pos, 0x0691);
        assert_eq!(js.volt, 75);
        assert_eq!(js.temp, 30);
        assert!(js.present);
        // ⚠️ 短帧必须拒绝 —— 宁可说"它不在"，也不要给半个数
        assert!(servo_feedback(10, &d[..7], 0).is_none());
        assert!(servo_feedback(10, &[], 0).is_none());
    }

    /// ⭐⭐ 这条测试是**安全规则**的碑，不是功能的碑。
    /// 写测试只能落在 RAM 区：EEPROM 里有 ID（地址 5）和波特率（地址 6），
    /// 写错了那台舵机就从总线上消失 —— 而机器不一定在你身边。
    #[test]
    fn poke_拒绝_eeprom_区() {
        assert!(poke_guard(0x05).is_err(), "ID 寄存器（5）必须被拒");
        assert!(poke_guard(0x06).is_err(), "波特率寄存器（6）必须被拒");
        assert!(poke_guard(0).is_err());
        assert!(poke_guard(EEPROM_END - 1).is_err());
        assert!(poke_guard(EEPROM_END).is_ok());
        // ⚠️⚠️ 命令型寄存器必须被拒 —— 对它们"恢复原值"是错的（ID 10 那次的根因）
        assert!(poke_guard(0x2A).is_err(), "目标位置（42）= 命令，不能用 poke");
        assert!(poke_guard(0x2C).is_err(), "目标时间（44）也是命令");
        // 非命令型的 RAM 寄存器照旧放行
        assert!(poke_guard(0x30).is_ok()); // 例如 48 起那一片
    }

    #[test]
    fn 面板判据_缺一台就是故障() {
        let (st, s) = bus_verdict(15, 14, &[75, 75, 74], 28, 0);
        assert_eq!(st, State::Critical);
        assert!(s.contains("缺 1 台"), "{s}");
        let (st, s) = bus_verdict(10, 10, &[75, 74, 76], 27, 0);
        assert_eq!(st, State::Good);
        assert!(s.contains("10/10 在"), "{s}");
        let (st, _) = bus_verdict(10, 10, &[75], 27, 1);
        assert_eq!(st, State::Warning);
        let (st, s) = bus_verdict(10, 10, &[58], 27, 0);
        assert_eq!(st, State::Warning);
        assert!(s.contains("电压偏低"), "{s}");
        // ⚠️ 一台都没问 → 未接入（不能报"正常"）
        assert_eq!(bus_verdict(0, 0, &[], 0, 0).0, State::Muted);
    }

    /// ⭐ 面板的**排版**也是契约（webd 靠解析它）——
    ///    所以这里用**假躯体**把它整条走通，不用上板。
    #[test]
    fn 面板用假躯体也出得来() {
        use crate::fake::FakeBody;
        let ids: Vec<u8> = vec![20, 21, 22];
        let mut body = FakeBody::new(&ids);
        let p = servo_panel(&mut body, &ids, "ttyS2");
        assert_eq!(p.title, "舵机总线");
        assert_eq!(p.bus, "ttyS2");
        assert_eq!(p.state, State::Good, "{}", p.summary);
        assert!(p.summary.contains("3/3 在"), "{}", p.summary);
        assert_eq!(p.rows.len(), 3 + 3, "3 行汇总 + 每台一行");
        assert!(p.note.as_deref().unwrap().contains("不用先 ping"));

        // ⚠️ 少一台 → 故障，而且那一行**要看得见**（不是被悄悄跳过）
        let p = servo_panel(&mut body, &[20, 21, 99], "ttyS2");
        assert_eq!(p.state, State::Critical);
        assert!(p.summary.contains("缺 1 台"), "{}", p.summary);
        assert!(p.rows.iter().any(|r| r.label == "ID 99" && r.value == "没应答"));

        // ⭐ 而且它**往返得回来** —— 产出侧和解析侧是同一份契约
        let text = robot_core::panel::to_text(&p);
        let back = robot_core::panel::parse(&text).expect("契约要能解析回来");
        assert_eq!(back.title, p.title);
        assert_eq!(back.rows.len(), p.rows.len());
    }

    #[test]
    fn 错误码是位图不是编号() {
        assert_eq!(err_meaning(0), "正常");
        assert!(err_meaning(0x04).contains("过热"));
        let s = err_meaning(0x0C);
        assert!(s.contains("过热") && s.contains("限位/过载"), "{s}");
        assert!(err_meaning(0x80).contains("未知位"), "{s}");
        // ⚠️ 必须带上"没核实"的警告 —— 这张表是候选，不是定论
        assert!(err_meaning(0x08).contains("未在 HD1910 上核实"), "{s}");
    }
}
