//! robot-core —— **纯逻辑**：跨设备、跨平台都不变的那部分。
//!
//! ⛔ **这一层不许 import 任何设备、任何平台。** 没有 `/dev/`、没有串口、没有 i2c、
//!    没有「这块板」。它只认**模型**和**接口**。
//!
//! ⭐ 为什么这么严：这一条边界**就是"可移植性"的落点** ——
//!    · 换设备（飞特 → 别的舵机）→ 只改 `robot-device`
//!    · 换平台（RK3566 → 别的板子）→ 只改 `board/`
//!    · 而**逻辑一行都不用动**
//!
//! 🔁 **MCU 类比**：这就是把"业务逻辑"和"寄存器操作"分开 ——
//!    只不过这里的"寄存器操作"是另一个 crate（`robot-device`）里的适配器。
//!
//! 怎么机械检查这条边界（不用靠自觉）：
//! ```text
//! grep -rn "/dev/\|tty\|serial\|i2c\|stty" core/src/    # 应该什么都没有
//! ```

pub mod jpeg;
pub mod check;
pub mod control;
pub mod judge;
pub mod links;
pub mod logline;
pub mod panel;
pub mod pm;
pub mod trace;
pub mod ws;

/// 面板/模块的状态 —— **契约里的公共词汇**。
///
/// ⚠️ 它是**三重的**：颜色 + 图标 + 文字。
///
/// ⭐ **2026-12-04 用户定的形状**（见 [`State::icon`]）：
///    **实心圆 `●` + 颜色**表示"这台机器现在好不好"（绿正常 / 黄注意 / 橙异常 / 红故障）·
///    **空心圆 `○` = 未接入**。⇒ 形状只有两种，**分级靠颜色**。
///    ⚠️ 代价如实记：**色盲和打印**下，"注意 / 异常 / 故障"三档会分不开
///       （原来 `注意`/`异常` 都是 `▲`、也本来就分不开 —— 所以这不是新引入的，
///        只是**明确接受**了它，换来"一眼看得出是好是坏"）。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Good,
    Warning,
    Serious,
    Critical,
    /// 没有数据源（不是"坏"，是"还没接"）—— ⚠️ 别和 `Critical` 混为一谈
    Muted,
    /// 正在做事（录音/回放）
    Busy,
}

impl State {
    /// 契约里的字符串（**产出侧和解析侧共用的就是这几个词**）
    pub fn cls(self) -> &'static str {
        match self {
            State::Good => "good",
            State::Warning => "warning",
            State::Serious => "serious",
            State::Critical => "critical",
            State::Muted => "muted",
            State::Busy => "busy",
        }
    }
    pub fn from_cls(s: &str) -> State {
        match s.trim() {
            "good" => State::Good,
            "warning" => State::Warning,
            "serious" => State::Serious,
            "critical" => State::Critical,
            "busy" => State::Busy,
            _ => State::Muted,
        }
    }
    /// ⭐ **形状只有两种**（2026-12-04 用户定的）：
    ///    · **`●` 实心圆** = "有状态，好不好看颜色"（绿 / 黄 / 橙 / 红，见 CSS 的 `--good`…`--critical`）
    ///    · **`○` 空心圆** = 未接入（**不是"坏"，是"还没接"** —— 这条和颜色无关，是**种类**的区别）
    ///    ⚠️ `Busy`（进行中）是**另一根轴**：它不是"好/坏"，是"**正在做事**"——
    ///       所以它既不进那四档、也不是"未接入" ⇒ 留 `◐`（半圆，一眼看出是"在动"）。
    ///       ⛔ 别把它并成 `●`：那样"黄点"到底是**注意**还是**正在录音**就分不出来了。
    pub fn icon(self) -> &'static str {
        match self {
            State::Good => "●",
            State::Warning => "●",
            State::Serious => "●",
            State::Critical => "●",
            State::Muted => "○",
            State::Busy => "◐",
        }
    }
    pub fn text(self) -> &'static str {
        match self {
            State::Good => "正常",
            State::Warning => "注意",
            State::Serious => "异常",
            State::Critical => "故障",
            State::Muted => "未接入",
            State::Busy => "进行中",
        }
    }
    /// ⚠️ 「未接入」**排在正常之下** —— 它表示"这一格还没接数据源"，
    ///    不该把整块面板判成故障。（组级聚合的起点要用 `Muted`，见 `worst`）
    fn rank(self) -> u8 {
        match self {
            State::Muted => 0,
            State::Good => 1,
            State::Busy => 2,
            State::Warning => 3,
            State::Serious => 4,
            State::Critical => 5,
        }
    }
    /// 取更严重的那个
    pub fn worst(self, other: State) -> State {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

/// 一条关节的实测值 —— **设备无关**的表示（谁的舵机都长这样）。
#[derive(Clone, Copy, Debug, Default)]
pub struct JointState {
    pub id: u8,
    /// 原始计数（4096/圈是飞特的约定；换别的舵机要换换算）
    pub pos: u16,
    /// 0.1 V
    pub volt: u8,
    /// °C
    pub temp: u8,
    /// 设备自己的状态位图（0 = 正常）。⚠️ **它是位图不是编号**
    pub status: u8,
    /// 这台在不在（读不到就是 false）—— ⭐ **"没读到"和"不存在"要分开说**
    pub present: bool,
}

/// 一次 IMU 读数 —— 同样是设备无关的表示。
///
/// ⚠️ 两个来源填的字段不一样，但**形状是同一个**：
///   · 头部那颗（I²C，BMI088）：只有 `accel`（所以用倾角当判据）
///   · 机身那颗（总线，ID 200）：有 `gyro` + `quat` + `gravity`（所以用"模长=1"当判据）
#[derive(Clone, Copy, Debug, Default)]
pub struct ImuReading {
    /// 加速度 m/s²（传感器系）—— 头部那颗填这个
    pub accel: [f64; 3],
    /// 传感器系角速度 rad/s
    pub gyro: [f64; 3],
    /// 四元数 (x, y, z, w)
    pub quat: [f64; 4],
    /// 反解出的重力方向（传感器系，单位向量）
    pub gravity: [f64; 3],
    /// ⚠️ 四元数在总线上只有三个分量（w 是反解的），
    ///    而 SFLP 还没写表时那三个是**全 0** —— 那不是"姿态是原点"
    pub quat_missing: bool,
}

impl ImuReading {
    /// 合加速度 —— ⭐ 静止时必须 ≈ 9.80665（重力）：这是"自然界有已知答案"的判据
    pub fn accel_magnitude(&self) -> f64 {
        (self.accel[0].powi(2) + self.accel[1].powi(2) + self.accel[2].powi(2)).sqrt()
    }
    /// 相对重力方向算倾角（度）。把加速度计当"水平仪"用 —— 返回 (俯仰, 横滚)。
    ///
    /// ⚠️ 它算的是**传感器自己那一系**的倾角。两个传感器**安装朝向不同**，
    ///    所以**两块面板的倾角不能直接比** —— 能比的是"动的时候是不是一起动"。
    pub fn tilt_deg(&self) -> (f64, f64) {
        let m = self.accel_magnitude();
        if m < 1e-6 {
            return (0.0, 0.0);
        }
        let pitch = (self.accel[1] / m).asin().to_degrees();
        let roll = (-self.accel[0] / m).asin().to_degrees();
        (pitch, roll)
    }
    /// 合角速度
    pub fn gyro_magnitude(&self) -> f64 {
        (self.gyro[0].powi(2) + self.gyro[1].powi(2) + self.gyro[2].powi(2)).sqrt()
    }
    /// 重力方向的模长 —— ⭐ **有已知答案的判据：静止时必须是 1.000**
    pub fn gravity_magnitude(&self) -> f64 {
        (self.gravity[0].powi(2) + self.gravity[1].powi(2) + self.gravity[2].powi(2)).sqrt()
    }
}

/// ⭐⭐ **硬件访问的接口** —— 上层（控制循环、动作层）只认它，不认串口。
///
/// 🔁 **MCU 类比**：这就是"寄存器读写的抽象层"——
///    上面的人只知道"读关节 / 写目标 / 卸力"，不知道底下是飞特还是别的。
///
/// ⚠️ **接口住在 `core`，实现住在 `robot-device`** —— 这是依赖倒置：
///    高层定义它需要的接口，低层去实现。反过来（接口放 device、core 依赖 device）
///    就白分层了：逻辑还是绑在设备上。
pub trait RobotIo {
    /// 读一批关节的实测值。⚠️ **读不到的那台也要出现在结果里**（`present: false`），
    /// 而不是被悄悄丢掉 —— "没读到"和"不存在"是两件事。
    fn read_joints(&mut self, ids: &[u8]) -> Vec<JointState>;

    /// 写目标位置（**逐台**，有应答）。⚠️ 调用方负责先确认**力矩状态**（那是会真的让它动的操作）
    fn write_goal(&mut self, id: u8, pos: u16) -> bool;

    /// 一批目标**一次写完**，返回**成功下发的台数**。
    ///
    /// ⭐ **为什么它必须在接口里**（不是实现细节）：🧪 `bench-write` 量过 ——
    ///    逐台写 15 台 ≈ **5 ms**，而 50 Hz 的**整个预算才 20 ms**。
    ///    写法和读法一样，**是时序问题**（读那边的对应物是同步读 `0x82`）。
    ///
    /// ⚠️⚠️ **返回值不是"舵机收到了"**：
    ///    · 🧪 同步写（一条请求写多台）这些舵机**不回状态帧** —— 实测 **0 台应答**
    ///    · → **写有没有生效，只能靠下一拍读回来的位置判断**
    ///      （`control::HoldPosition` 正是这么设计的：下一拍读回位置，再写回去）
    /// 想要"有没有应答"，用逐台的 [`RobotIo::write_goal`]（那个**有**状态帧）。
    ///
    /// 默认实现就是逐台写 —— 能"一条请求写全部"的实现在这里覆盖掉。
    fn write_goals(&mut self, goals: &[(u8, u16)]) -> usize {
        let mut n = 0;
        for (id, pos) in goals {
            if self.write_goal(*id, *pos) {
                n += 1;
            }
        }
        n
    }

    /// 读 IMU
    fn read_imu(&mut self) -> Option<ImuReading>;

    /// ⭐ **卸力**（所有关节）。安全出口：急停 / 看门狗 / 出异常时都走它
    fn release_all(&mut self, ids: &[u8]) -> usize;
}

#[cfg(test)]
mod tests {
    use super::*;
    const G_T: f64 = 9.80665;

    #[test]
    fn 状态的字符串两边共用同一套词() {
        // ⭐ 这几个词是**产出侧和解析侧共用的契约** —— 改了这里，两边一起变
        for s in [
            State::Good,
            State::Warning,
            State::Serious,
            State::Critical,
            State::Muted,
            State::Busy,
        ] {
            assert_eq!(State::from_cls(s.cls()), s, "往返要一致：{}", s.cls());
            assert!(!s.icon().is_empty() && !s.text().is_empty(), "三重编码");
        }
        // 不认识的词 → Muted（**不能猜成 good**）
        assert_eq!(State::from_cls("whatever"), State::Muted);
    }

    #[test]
    fn 形状只有两种_分级靠颜色() {
        // ⭐ 2026-12-04 用户定的：**实心圆 = 有状态（好不好看颜色）· 空心圆 = 未接入**。
        //    ⚠️ 这条钉在这里，是因为它**很容易被"顺手改回去"** ——
        //       改之前 `注意`/`异常` 都是 `▲`；改的时候会很想"每档给个形状更清楚"。
        //       ⛔ 那正是用户明确否掉的：**形状只有两种，分级交给颜色**。
        for s in [State::Good, State::Warning, State::Serious, State::Critical] {
            assert_eq!(s.icon(), "●", "{} 该是实心圆（分级靠颜色，不靠形状）", s.cls());
        }
        assert_eq!(State::Muted.icon(), "○", "未接入 = 空心圆");
        // ⚠️ `进行中` 是**另一根轴**（不是好/坏，是"正在做事"）→ 故意不并进那四档：
        //    并了的话，一个**黄点**就分不清是「注意」还是「正在录音」。
        assert_ne!(State::Busy.icon(), "●", "进行中不能和那四档同形");
        assert_ne!(State::Busy.icon(), "○", "进行中也不是未接入");
    }

    #[test]
    fn 未接入排在正常之下() {
        // ⚠️ 这条是给一个真 bug 立的碑：组状态从 Good 起折叠 →
        //    "整组都是未接入"会被报成「正常」（骗人）。所以聚合要从 Muted 起。
        assert_eq!(State::Good.worst(State::Muted), State::Good);
        assert_eq!(State::Muted.worst(State::Good), State::Good);
        assert_eq!(State::Muted.worst(State::Muted), State::Muted);
        assert_eq!(State::Good.worst(State::Critical), State::Critical);
        assert_eq!(State::Warning.worst(State::Serious), State::Serious);
        // 组级聚合的正确起点
        let all_muted = [State::Muted].iter().fold(State::Muted, |a, &b| a.worst(b));
        assert_eq!(all_muted, State::Muted, "全未接入不能报成正常");
    }

    #[test]
    fn 倾角_重力朝下就是零度_朝侧面就是九十度() {
        let flat = ImuReading { accel: [0.0, 0.0, -G_T], ..Default::default() };
        let (p, r) = flat.tilt_deg();
        assert!(p.abs() < 1e-9 && r.abs() < 1e-9, "水平时应当都是 0");
        let side = ImuReading { accel: [-G_T, 0.0, 0.0], ..Default::default() };
        let (_p, r) = side.tilt_deg();
        assert!((r - 90.0).abs() < 1e-9, "侧躺时横滚应当是 90，实际 {r}");
        // ⚠️ 零向量不能出 NaN（除以零 → 页面上就是 "NaN°"）
        assert_eq!(ImuReading::default().tilt_deg(), (0.0, 0.0));
    }

    #[test]
    fn 重力模长是那个有已知答案的判据() {
        let r = ImuReading {
            gravity: [0.0, 0.0, -1.0],
            ..Default::default()
        };
        assert!((r.gravity_magnitude() - 1.0).abs() < 1e-9);
        let bad = ImuReading {
            gravity: [0.0, 0.0, 0.0],
            ..Default::default()
        };
        assert!(bad.gravity_magnitude() < 1e-9, "全 0 时要看得出来（不是 1）");
    }
}
