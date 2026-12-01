//! 控制循环的**骨架** —— 定周期 · 容忍漏读 · 安全出口。
//!
//! ⛔ **这一层不认任何设备**：它只认 [`RobotIo`]。这里没有 `/dev/`、没有串口、没有 tty。
//!    🔁 **MCU 类比**：这就是定时器中断里那个主状态机 ——「读 → 算 → 写」，
//!    只不过"读/写"是别处实现的（`robot-device`）。
//!
//! ⭐ **为什么骨架值得单独一层**：它**在宿主机上跑得完**（塞个假躯体进去就行，
//!    见 `robot_device::fake`）。这正是架构文档第三节那条第一性问题 ——
//!    「**这段逻辑，能不能从『必须上目标』里剥出去？**」
//!    循环的形状、漏读容忍、安全判据**全都剥得出去**；
//!    剥不出去的只有"真舵机到底多快"那几个数。

use crate::{JointState, RobotIo};
use std::time::{Duration, Instant};

/// 温度红线：**到这条线就卸力**（摄氏度）。
///
/// ⚠️ 这颗 HD1910 的 EEPROM 写着最高 **70 °C**（架构文档 F.7）—— 留 10 度余量。
/// 🧪 **这个数不是凭空定的**：2026-11-30 那次堵转，ID 10 从 30 °C 一路涨到 **53 °C**，
///    而我们**当时没有任何机制在看它**。这条就是补那个缺口。
pub const TEMPERATURE_RELEASE_C: u8 = 60;

/// **一拍要做什么**。策略住在外面，骨架只负责"什么时候问它、问到之后怎么处理"。
pub trait Policy {
    /// 看一眼实测值（⚠️ **含上一拍的沿用值** —— 漏读时就是旧数），给出这一拍要写的目标。
    ///
    /// 返回**空** = 这一拍**不写**。
    /// ⚠️ 这不是可有可无的：HD1910 的那个 7 字节块**一写就是一条运动命令**
    ///    （架构 F.7），所以"该不该写"是策略的一部分。
    fn step(&mut self, joints: &[JointState]) -> Vec<(u8, u16)>;
}

/// 最小闭环：**位控保持** —— 读回来什么位置，就把目标写成什么位置。
///
/// ⭐ 这是控制层方案的第 2 步。它**不产生运动**，作用只有一个：
///    **抵消目标寄存器里那个陈旧的 `0`** ——
///    🧪 2026-12-01 实测：12 台里 11 台的目标寄存器是 `0`，而位置在 1100–3300。
///    ⭐ 也就是说**只开力矩就足以命令它们冲向行程起点**（架构 F.7 那条危险）。
///    → 先写目标、再上力，顺序不能反。
pub struct HoldPosition;

impl Policy for HoldPosition {
    fn step(&mut self, joints: &[JointState]) -> Vec<(u8, u16)> {
        // ⚠️ 只对**读到了的**写 —— 拿上一拍的旧数去写目标，等于"按旧位置发命令"
        joints
            .iter()
            .filter(|j| j.present)
            .map(|j| (j.id, j.pos))
            .collect()
    }
}

/// 为什么卸力。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Release {
    /// 温度到红线
    OverTemp { id: u8, temp: u8 },
    /// 设备自己报了状态位
    /// ⚠️ 位名**未在 HD1910 上核实**（架构 F.7）—— 所以这里**宁可停**
    Fault { id: u8, status: u8 },
}

/// 一拍的结果 —— ⭐ **让它可见**，不要躲在日志里。
///
/// （这一路的教训：`arecord` 能跑不报错、`tofd` active、文件尺寸刚好 —— 全都不算数。
///  所以循环每一拍"到底成了没有"要能**被断言**，而不是"看起来在跑"。）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tick {
    /// 正常：读了、算了、写了
    Ok { wrote: usize, missed: usize },
    /// ⚠️ 这一拍**一台都没读到** —— 沿用上一拍，**不写**
    /// （不写是因为：拿一整套旧数去发命令，比"这一拍不动"危险）
    AllMissing,
    /// ⚠️ 安全出口触发了：**已卸力**，这一拍不写
    Released(Release),
}

/// 安全判据（纯函数，好测）。
///
/// ⚠️ **为什么状态位也卸力**：那颗 `0x08` 到底是"限位"还是"过载"**没定论**（架构 F.7），
///    但它在 ID 10 **堵转发热 53 °C 的时候确实报了** → **宁可停**。
///    这是控制层方案第 3 节"第一次跑必须保守"的直接结果。
pub fn safety(joints: &[JointState]) -> Option<Release> {
    let mut fault: Option<Release> = None;
    for j in joints {
        if !j.present {
            continue;
        }
        // 温度优先 —— 它更急
        if j.temp >= TEMPERATURE_RELEASE_C {
            return Some(Release::OverTemp {
                id: j.id,
                temp: j.temp,
            });
        }
        if j.status != 0 && fault.is_none() {
            fault = Some(Release::Fault {
                id: j.id,
                status: j.status,
            });
        }
    }
    fault
}

/// 把这一拍的读数和上一拍合起来，得到**这一拍的视图**。
///
/// ⭐ 这是"漏读 0.4% 是常态"（控制层方案第 0 节）的直接对策 —— **绝不能停下来等**。
///
/// ⚠️⚠️ **但"沿用"和"读到了"必须分得出来**（这是我第一版写错的地方）：
///    · 读到的 → `present: true`，值用新的，并**更新** `last`
///    · 没读到的 → 值是上一拍的，但 **`present` 仍然是 `false`**
///      —— ⭐ 因为 **"我手上有个旧数"≠"我知道它现在在哪"**。
///      合成一个 `present: true` 会让策略**拿旧数去发命令**（而它自己看不出来）。
fn merge(last: &mut Vec<JointState>, fresh: &[JointState]) -> Vec<JointState> {
    fresh
        .iter()
        .map(|f| match last.iter_mut().find(|l| l.id == f.id) {
            Some(l) => {
                if f.present {
                    *l = *f; // 建立了新的事实
                    *f
                } else {
                    // ⭐ 值沿用，但**老实说这一拍没读到**
                    JointState {
                        present: false,
                        ..*l
                    }
                }
            }
            None => *f,
        })
        .collect()
}

/// 一组时间的分布（µs）—— **周期**用它，**每拍干活耗时**也用它。
///
/// ⭐ **为什么给的是四个分位而不是平均值**：架构附录 C 的结论是
///    「算力 / 抖动 / 总线时间从**同一个预算**里扣」——
///    而**平均值会把最坏那一拍藏起来**（一条 90 ms 的尾巴，平均下来只多 14 ms）。
///    → **判据看 `max` 和 `p99`。**
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spread {
    pub n: usize,
    pub min: u64,
    pub median: u64,
    pub p99: u64,
    pub max: u64,
}

impl Spread {
    /// ⭐ **按最坏那一拍**算得出来的频率
    /// （用在周期上 = "节拍守不守得住"；用在干活耗时上 = "最多能跑多快"）。
    pub fn worst_hz(&self) -> f64 {
        if self.max == 0 {
            0.0
        } else {
            1e6 / self.max as f64
        }
    }
}

fn spread(v: &[u64]) -> Option<Spread> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_unstable();
    let at = |p: f64| s[((s.len() as f64 - 1.0) * p) as usize];
    Some(Spread {
        n: s.len(),
        min: s[0],
        median: at(0.50),
        p99: at(0.99),
        max: s[s.len() - 1],
    })
}

/// 循环的账 —— ⭐ 每一项都是"能被断言"的，不是"看起来在跑"。
#[derive(Clone, Debug, Default)]
pub struct LoopStats {
    pub ticks: u64,
    /// 累计的"读到没在"**台次**（不是拍数）
    pub missed: u64,
    /// 有多少拍**出现过**漏读
    pub ticks_with_miss: u64,
    /// 有多少拍**一台都没读到**
    pub ticks_all_missing: u64,
    /// 累计下发的目标数
    pub writes: u64,
    /// 触发过几次卸力（⚠️ 正常应该是 0 或 1 —— 一直重触发说明哪里不对）
    pub releases: u64,
    periods_us: Vec<u64>,
    work_us: Vec<u64>,
}

impl LoopStats {
    /// **两拍之间隔了多久**（µs）—— **节拍守没守住**看它。
    /// ⚠️ `pace = false` 时这个数没有意义（那时量的是"能跑多快"，不是"周期准不准"）。
    pub fn periods(&self) -> Option<Spread> {
        spread(&self.periods_us)
    }

    /// ⭐ **每一拍"干活"花了多久**（读 + 算 + 写，µs）—— **占预算的是这个**。
    ///
    /// ⚠️ **它和「周期」是两件事**：周期里有一大段是**睡掉的**（在等下一个节拍）。
    ///    所以"预算够不够"要看 `works().max` 和周期比 ——
    ///    🧪 一次同步读 10 台中位 3.04 ms，而 50 Hz 的预算是 20 ms。
    pub fn works(&self) -> Option<Spread> {
        spread(&self.work_us)
    }
}

/// 定周期循环：**读 → （安全）→ 算 → 写**。
pub struct ControlLoop<P: Policy> {
    /// 定周期。50 Hz → 20 ms（架构附录 C：周期需求由**要拒绝什么扰动**决定）
    pub period: Duration,
    ids: Vec<u8>,
    policy: P,
    /// 上一拍的实测值 —— ⭐ 漏读就沿用它（**绝不能停下来等**）
    last: Vec<JointState>,
    /// 已经因为什么原因卸力了。⚠️ **一旦卸力就保持** —— 见 [`Self::clear_release`]
    released: Option<Release>,
    last_tick: Option<Instant>,
    pub stats: LoopStats,
}

impl<P: Policy> ControlLoop<P> {
    pub fn new(ids: Vec<u8>, period: Duration, policy: P) -> Self {
        let last = ids
            .iter()
            .map(|&id| JointState {
                id,
                ..Default::default()
            })
            .collect();
        ControlLoop {
            period,
            ids,
            policy,
            last,
            released: None,
            last_tick: None,
            stats: LoopStats::default(),
        }
    }

    pub fn policy(&mut self) -> &mut P {
        &mut self.policy
    }

    /// ⭐ **卸力之后不自动恢复**：触发它的原因（过热 / 堵转）不会自己消失。
    ///    要重新开始写，得有人**明确**调这个 —— 那是人的决定，或者上层策略的决定。
    pub fn clear_release(&mut self) {
        self.released = None;
    }

    pub fn is_released(&self) -> Option<Release> {
        self.released
    }

    /// **一拍**。
    pub fn tick(&mut self, io: &mut impl RobotIo) -> Tick {
        let now = Instant::now();
        if let Some(prev) = self.last_tick {
            self.stats
                .periods_us
                .push(now.duration_since(prev).as_micros() as u64);
        }
        self.last_tick = Some(now);
        self.stats.ticks += 1;

        // ⭐ **"这一拍干活花了多久"和"两拍隔了多久"分开记** ——
        //    预算够不够看前者，节拍准不准看后者（架构附录 C：同一份预算里扣）。
        let t_work = Instant::now();
        let out = self.step_once(io);
        self.stats.work_us.push(t_work.elapsed().as_micros() as u64);
        out
    }

    /// 一拍真正干的活（`tick` 负责记账，这里只管做）。
    fn step_once(&mut self, io: &mut impl RobotIo) -> Tick {

        // ① 读。读不到的那台**也出现在结果里**（`present: false`）—— "没读到"和"不存在"是两件事
        let fresh = io.read_joints(&self.ids);
        let missed = fresh.iter().filter(|j| !j.present).count();
        self.stats.missed += missed as u64;
        if missed > 0 {
            self.stats.ticks_with_miss += 1;
        }

        // ⭐ 合成这一拍的**视图**：读到的用新的，没读到的沿用上一拍的值
        //    —— ⚠️ 但沿用的那几个 `present` 仍是 false（别让策略拿旧数当新数）
        let view = merge(&mut self.last, &fresh);

        if !view.iter().any(|j| j.present) {
            self.stats.ticks_all_missing += 1;
            return Tick::AllMissing;
        }

        // ② 安全。⚠️ **已经在卸力状态就一直卸着** —— 别每拍都去刷一遍总线
        if let Some(why) = self.released {
            return Tick::Released(why);
        }
        if let Some(why) = safety(&view) {
            io.release_all(&self.ids);
            self.stats.releases += 1;
            self.released = Some(why);
            return Tick::Released(why);
        }

        // ③ 算 → 写（**一批写完** —— 逐台写 15 台 ≈ 5 ms，预算是 20 ms）
        let goals = self.policy.step(&view);
        let wrote = io.write_goals(&goals);
        self.stats.writes += wrote as u64;

        Tick::Ok { wrote, missed }
    }

    /// 跑 `n` 拍。
    ///
    /// * `pace = true` —— **真的定周期**（上板就这么跑）。按**绝对时刻**对齐，
    ///   ⚠️ **不是"每拍睡一个 period"** —— 后者会把每一拍的耗时累积成漂移。
    ///   （MCU 里也是这个道理：定时器**重装**，不是延时。）
    /// * `pace = false` —— 不睡，只跑逻辑。宿主机单测用；
    ///   ⚠️ 那样量出来的"间隔"是**能跑多快**，不是"周期守没守住"。
    pub fn run(&mut self, io: &mut impl RobotIo, n: u64, pace: bool) -> Tick {
        let t0 = Instant::now();
        let mut last = Tick::AllMissing;
        for i in 0..n {
            last = self.tick(io);
            if !pace {
                continue;
            }
            let due = t0 + self.period.mul_f64((i + 1) as f64);
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
        }
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(id: u8, pos: u16, temp: u8, status: u8) -> JointState {
        JointState {
            id,
            pos,
            temp,
            status,
            volt: 75,
            present: true,
        }
    }

    fn gone(id: u8) -> JointState {
        JointState {
            id,
            present: false,
            ..Default::default()
        }
    }

    #[test]
    fn 位控保持写的是读回来的位置() {
        let mut p = HoldPosition;
        let got = p.step(&[j(10, 1113, 28, 0), j(11, 3200, 28, 0)]);
        assert_eq!(got, vec![(10, 1113), (11, 3200)]);
        // ⚠️ 没读到的那台**不许写** —— 拿旧数去写目标 = 按旧位置发命令
        let got = p.step(&[j(10, 1113, 28, 0), gone(11)]);
        assert_eq!(got, vec![(10, 1113)]);
    }

    #[test]
    fn 温度到红线就卸力_且优先于状态位() {
        assert_eq!(safety(&[j(10, 0, 30, 0)]), None);
        assert_eq!(safety(&[j(10, 0, 59, 0)]), None, "差一度不算");
        assert_eq!(
            safety(&[j(10, 0, 60, 0)]),
            Some(Release::OverTemp { id: 10, temp: 60 })
        );
        // 两台同时越线 + 一台报状态位 → 报**温度**（它更急）
        assert_eq!(
            safety(&[j(10, 0, 0, 0x08), j(21, 0, 61, 0)]),
            Some(Release::OverTemp { id: 21, temp: 61 })
        );
        // 状态位让它**宁可停**
        assert_eq!(
            safety(&[j(10, 0, 30, 0x08)]),
            Some(Release::Fault { id: 10, status: 0x08 })
        );
        // ⚠️ 没读到的那台不参与判断（不能拿一个"没数据"当故障，也不能当正常）
        assert_eq!(safety(&[gone(10)]), None);
    }

    #[test]
    fn 漏读的那台沿用上一拍的值_但老实说没读到() {
        let mut last = vec![j(10, 1113, 28, 0), j(11, 3200, 28, 0)];
        let fresh = vec![j(10, 1114, 28, 0), gone(11)];
        let view = merge(&mut last, &fresh);
        assert_eq!(view[0].pos, 1114, "读到的用新的");
        assert!(view[0].present);

        assert_eq!(view[1].pos, 3200, "没读到的：**值**沿用上一拍");
        // ⚠️⚠️ 这条是重点：值沿用了，但**不许**说成"读到了" ——
        //    否则策略就会拿旧数去发命令，而它自己看不出来。
        assert!(!view[1].present, "⚠️ 沿用值 ≠ 读到了");

        // ⭐ 而且 `last` 里**记的是可信值**：下一次还会接着沿用
        let view2 = merge(&mut last, &[gone(10), gone(11)]);
        assert_eq!(view2[1].pos, 3200, "连漏两拍也还有上一拍的估值可用");
        assert!(!view2[1].present);

        // 第一拍就漏 → 上一拍里也没有 → 老老实实说没有（不是编一个 0）
        let mut empty = vec![gone(11)];
        let v = merge(&mut empty, &[gone(11)]);
        assert!(!v[0].present);
    }

    #[test]
    fn 间隔分布看的是最坏那一拍() {
        let mut s = LoopStats::default();
        s.periods_us = vec![20000, 20010, 20005, 20050, 90000];
        let p = s.periods().unwrap();
        assert_eq!(p.n, 5);
        assert_eq!(p.min, 20000);
        // ⚠️ 排序后是 [20000, 20005, 20010, 20050, 90000] → 中位取下标 2
        assert_eq!(p.median, 20010);
        assert_eq!(p.max, 90000);
        // ⭐ 最坏那一拍是 90 ms → 只有 11 Hz。**平均值会把它藏起来**：
        let avg = s.periods_us.iter().sum::<u64>() / 5;
        assert!(avg < 35000, "平均看着还行（{avg} µs），但它骗人");
        assert!((p.worst_hz() - 11.11).abs() < 0.01, "{}", p.worst_hz());
        // 一拍都没跑 → 没有分布可说（不是"0"）
        assert!(LoopStats::default().periods().is_none());
        assert!(LoopStats::default().works().is_none());
    }

    /// ⭐ **周期和预算是两本账**：周期里有一大段是**睡掉的**（在等下一个节拍），
    ///    真正占预算的是"干活花了多久"。两个都要，混起来就会得出错的结论。
    #[test]
    fn 干活耗时是另一本账() {
        let mut s = LoopStats::default();
        s.periods_us = vec![20000; 5]; // 周期稳稳 20 ms
        s.work_us = vec![3000, 3050, 3100, 3200, 9000]; // 但有一拍干了 9 ms
        assert_eq!(s.periods().unwrap().max, 20000, "节拍守住了");
        let w = s.works().unwrap();
        assert_eq!(w.max, 9000, "⚠️ 最坏那一拍干了 9 ms —— 周期的 max 看不见它");
        assert_eq!(w.median, 3100);
        assert_eq!(w.n, 5);
    }
}
