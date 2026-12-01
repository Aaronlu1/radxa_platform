//! **假躯体** —— 脱机跑的 [`RobotIo`] 实现。
//!
//! ⭐ 它存在的理由只有一条，但是最要紧的那条：
//!    **让控制循环在宿主机上跑得完**（架构第三节：
//!    「这段逻辑，能不能从『必须上目标』里剥出去？」）。
//!    于是判据能在 `cargo test` 里**机械检查** —— 不用上板、不用碰舵机。
//!
//! ⚠️⚠️ **它不是"真舵机的模型"**：这里没有齿隙、没有摩擦、没有堵转发热曲线、
//!    没有半双工线上的冲突。它只复现**控制循环必须面对的那几件事**：
//!
//! | 复现什么 | 为什么 |
//! |---|---|
//! | 位置**追着目标走，但有速度上限** | 舵机不是一步到位 |
//! | 读数**会漏** | 🧪 真机漏读 **0.4%** 是常态（控制层方案第 0 节） |
//! | **目标寄存器初值是 `0`** | 🧪 真机 12 台里 **11 台**就是这样（架构 F.7 那条危险） |
//! | **写目标 ≠ 开力矩** | 真机上写目标不会让关节使劲（力矩是另一回事） |
//! | 同步写**没有应答** | 🧪 真机实测 **0 台**回状态帧 |
//!
//! ⭐ **要更真的模型就往这里加，别加到 `core` 里去** —— core 那边不许知道设备。

use robot_core::{ImuReading, JointState, RobotIo};

/// 一台假舵机。
#[derive(Clone, Debug)]
pub struct FakeJoint {
    pub id: u8,
    /// 当前位置（计数 0–4095，飞特的单圈约定）
    pub pos: u16,
    /// 目标寄存器。⚠️ **初值 `0`** —— 和真舵机一样：上电**不会**把当前位置拷进来。
    ///    🧪这就是真机上那个"陈旧的 0"（架构 F.7）。
    pub goal: u16,
    /// 力矩使能（RAM 寄存器）。⚠️ 真机上我们这台是 **false**（已卸力）。
    pub torque: bool,
    pub temp: u8,
    pub status: u8,
    /// 一次"走"最多挪多少计数（≈ 速度上限）
    pub max_step: u16,
}

/// 假的舵机总线。
pub struct FakeBody {
    pub joints: Vec<FakeJoint>,
    /// 每 `drop_every` 次读**漏掉一台**（0 = 从不漏）。确定性 —— 测试要可复现。
    pub drop_every: u64,
    /// 每读一次温度加多少（0 = 不发热）。⚠️ 真机上"堵转 → 发热"就是这么来的。
    pub heat_per_read: u8,
    /// 一次读事务的时间（µs）—— 只记账，**不真的睡**（见 `simulate_time`）
    pub read_us: u64,
    /// 一条同步写的时间（µs）
    pub write_us: u64,
    /// 要不要真的睡（默认否）—— 睡着才"在时间上也像真的"，但单测会变慢
    pub simulate_time: bool,
    reads: u64,
}

impl FakeBody {
    /// 12 台，位置摊开（和真机一个量级）。
    pub fn new(ids: &[u8]) -> Self {
        let joints = ids
            .iter()
            .enumerate()
            .map(|(i, &id)| FakeJoint {
                id,
                pos: 1100 + (i as u16) * 190,
                goal: 0, // ⚠️ 陈旧的 0 —— 故意的，和真机一致
                torque: false,
                temp: 28,
                status: 0,
                max_step: 120,
            })
            .collect();
        FakeBody {
            joints,
            drop_every: 0,
            heat_per_read: 0,
            read_us: 250,
            write_us: 900,
            simulate_time: false,
            reads: 0,
        }
    }

    fn idx(&self, id: u8) -> Option<usize> {
        self.joints.iter().position(|j| j.id == id)
    }

    pub fn pos_of(&self, id: u8) -> u16 {
        self.idx(id).map(|i| self.joints[i].pos).unwrap_or(0)
    }
    pub fn goal_of(&self, id: u8) -> u16 {
        self.idx(id).map(|i| self.joints[i].goal).unwrap_or(0)
    }
    pub fn set_pos(&mut self, id: u8, pos: u16) {
        if let Some(i) = self.idx(id) {
            self.joints[i].pos = pos;
        }
    }
    pub fn set_temp(&mut self, id: u8, temp: u8) {
        if let Some(i) = self.idx(id) {
            self.joints[i].temp = temp;
        }
    }
    /// ⚠️ 假躯体上的"开力矩" —— 真机上这一步归**上电状态机**管，不归控制循环。
    ///    （`RobotIo` 里只有 `release_all`，**没有 enable** —— 那是故意的。）
    pub fn set_torque(&mut self, id: u8, on: bool) {
        if let Some(i) = self.idx(id) {
            self.joints[i].torque = on;
        }
    }
    pub fn torque_on_count(&self) -> usize {
        self.joints.iter().filter(|j| j.torque).count()
    }

    /// 时间走一格：**有力矩**的关节朝目标挪（有速度上限）。
    pub fn step_all(&mut self) {
        for j in &mut self.joints {
            if !j.torque {
                continue;
            }
            if j.pos == j.goal {
                continue;
            }
            let d = j.goal as i32 - j.pos as i32;
            let step = d.clamp(-(j.max_step as i32), j.max_step as i32);
            j.pos = (j.pos as i32 + step).clamp(0, 4095) as u16;
        }
    }

    fn sleep(&self, us: u64) {
        if self.simulate_time && us > 0 {
            std::thread::sleep(std::time::Duration::from_micros(us));
        }
    }
}

impl RobotIo for FakeBody {
    fn read_joints(&mut self, ids: &[u8]) -> Vec<JointState> {
        // 时间前进一格（真舵机的内部闭环一直在跑）
        self.step_all();
        self.reads += 1;
        self.sleep(self.read_us);

        // 这一拍要不要漏一台？（确定性：第 N 次读漏第 N%len 台）
        let drop_id = if self.drop_every > 0 && self.reads % self.drop_every == 0 {
            ids.get(((self.reads / self.drop_every) as usize) % ids.len().max(1)).copied()
        } else {
            None
        };

        ids.iter()
            .map(|&id| match self.idx(id) {
                // ⚠️ 不在这个假躯体上的 ID → `present: false`（"没读到"和"不存在"是两件事）
                None => JointState {
                    id,
                    present: false,
                    ..Default::default()
                },
                Some(i) => {
                    if self.heat_per_read > 0 {
                        let j = &mut self.joints[i];
                        j.temp = j.temp.saturating_add(self.heat_per_read);
                    }
                    let j = &self.joints[i];
                    JointState {
                        id,
                        pos: j.pos,
                        volt: 75,
                        temp: j.temp,
                        status: j.status,
                        present: drop_id != Some(id),
                    }
                }
            })
            .collect()
    }

    fn write_goal(&mut self, id: u8, pos: u16) -> bool {
        match self.idx(id) {
            Some(i) => {
                // ⚠️ 和真舵机一样：**写目标不会开力矩**，关节不会因此使劲
                self.joints[i].goal = pos;
                true
            }
            None => false,
        }
    }

    /// ⭐ 覆盖默认实现：**一条请求写全部**（快得多）。
    ///    返回值 = 下发了几台 —— ⚠️ **不是"舵机收到了"**（真机同步写没有应答）。
    fn write_goals(&mut self, goals: &[(u8, u16)]) -> usize {
        self.sleep(self.write_us);
        let mut n = 0;
        for (id, pos) in goals {
            if let Some(i) = self.idx(*id) {
                self.joints[i].goal = *pos;
                n += 1;
            }
        }
        n
    }

    fn read_imu(&mut self) -> Option<ImuReading> {
        // 静止：重力朝下，模长 1（⭐ "有已知答案"的判据）
        Some(ImuReading {
            gravity: [0.0, 0.0, -1.0],
            quat: [0.0, 0.0, 0.0, 1.0],
            ..Default::default()
        })
    }

    fn release_all(&mut self, ids: &[u8]) -> usize {
        let mut n = 0;
        for &id in ids {
            if let Some(i) = self.idx(id) {
                self.joints[i].torque = false;
                n += 1;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use robot_core::control::{
        ControlLoop, HoldPosition, Release, Tick, TEMPERATURE_RELEASE_C,
    };
    use std::time::Duration;

    fn ids12() -> Vec<u8> {
        vec![10, 11, 20, 21, 22, 23, 24, 30, 31, 32, 33, 34]
    }

    /// ⭐ 判据 0（控制层方案第 1 步）：**假躯体先自己站得住** ——
    ///    目标初值是陈旧的 0、力矩全关，它就该**一动不动**。
    #[test]
    fn 假躯体初始是静的() {
        let mut body = FakeBody::new(&ids12());
        let before: Vec<u16> = ids12().iter().map(|&i| body.pos_of(i)).collect();
        for _ in 0..100 {
            body.step_all();
        }
        let after: Vec<u16> = ids12().iter().map(|&i| body.pos_of(i)).collect();
        assert_eq!(before, after, "⚠️ 力矩没开，它不该动");
        assert_eq!(body.torque_on_count(), 0);
        // 目标寄存器确实是那个陈旧的 0
        assert_eq!(body.goal_of(21), 0);
    }

    /// ⭐ 判据 1（控制层方案第 1 步的验收）：**1000 拍跑得完，且每拍都写**。
    #[test]
    fn 一千拍跑得完() {
        let mut body = FakeBody::new(&ids12());
        let mut lp = ControlLoop::new(ids12(), Duration::from_millis(20), HoldPosition);
        lp.run(&mut body, 1000, false);
        assert_eq!(lp.stats.ticks, 1000);
        assert_eq!(lp.stats.ticks_all_missing, 0);
        assert_eq!(lp.stats.writes, 12 * 1000, "12 台 × 1000 拍");
        assert_eq!(lp.stats.releases, 0, "温度正常时不该卸力");
        assert_eq!(lp.stats.missed, 0, "这个假躯体没让它漏");
    }

    /// ⭐ 判据 2：**漏读不许让循环停下来**，而且**不许拿旧数去发命令**。
    #[test]
    fn 漏读照样跑_而且不写没读到的那台() {
        let mut body = FakeBody::new(&ids12());
        body.drop_every = 7; // 每 7 次读漏一台
        let mut lp = ControlLoop::new(ids12(), Duration::from_millis(20), HoldPosition);
        lp.run(&mut body, 100, false);

        assert!(lp.stats.ticks_with_miss > 0, "这个假躯体应该漏过");
        assert_eq!(lp.stats.ticks, 100, "⚠️ 漏读一次都不许少跑");
        assert!(lp.stats.missed > 0);
        // ⭐ 写数 = 总台次 - 漏掉的台次 —— 漏掉的那台**没被写**
        assert_eq!(lp.stats.writes, 12 * 100 - lp.stats.missed);
    }

    /// ⭐ 判据 3：温度到红线 → **卸力**，而且**只卸一次**（别每拍都刷总线）。
    #[test]
    fn 过热就卸力_而且只卸一次() {
        let mut body = FakeBody::new(&ids12());
        body.set_torque(21, true); // 先让它"有劲"，好看出卸力有没有生效
        body.set_temp(21, TEMPERATURE_RELEASE_C);

        let mut lp = ControlLoop::new(ids12(), Duration::from_millis(20), HoldPosition);
        let t = lp.tick(&mut body);
        assert_eq!(
            t,
            Tick::Released(Release::OverTemp {
                id: 21,
                temp: TEMPERATURE_RELEASE_C
            })
        );
        assert_eq!(body.torque_on_count(), 0, "⭐ 该全卸了");

        for _ in 0..10 {
            lp.tick(&mut body);
        }
        assert_eq!(lp.stats.releases, 1, "⚠️ 卸力只该发生一次，不是每拍一次");
        assert!(lp.is_released().is_some());

        // ⭐ 卸力**不自动恢复**：引起它的原因（过热）不会自己消失
        lp.clear_release();
        assert!(matches!(lp.tick(&mut body), Tick::Released(_)));
        assert_eq!(lp.stats.releases, 2, "清掉之后再触发，才算第二次");
    }

    /// ⭐ 发热是**积累**的：跑着跑着才越线（这条走的是真循环，不是直接塞温度）。
    ///
    /// ⚠️ 注意卸力之后**循环还在跑** —— 它必须继续读、继续看温度（否则"什么时候能恢复"
    ///    就没人知道了）。停下来的只是**写**。
    #[test]
    fn 跑着跑着热到红线就不再写了() {
        let mut body = FakeBody::new(&ids12());
        body.heat_per_read = 3; // 每拍 +3 °C
        let mut lp = ControlLoop::new(ids12(), Duration::from_millis(20), HoldPosition);
        lp.run(&mut body, 200, false);

        let r = lp.is_released().expect("200 拍 × 3 °C 早该越线了");
        assert!(matches!(r, Release::OverTemp { temp, .. } if temp >= TEMPERATURE_RELEASE_C));
        assert_eq!(lp.stats.ticks, 200, "⚠️ 循环没停 —— 它还在读、还在看温度");
        assert!(lp.stats.writes < 12 * 200, "但**越线之后就没再写过了**");
        assert_eq!(lp.stats.writes % 12, 0, "每拍要么写满 12 台，要么一台不写");
        assert_eq!(lp.stats.releases, 1, "只卸一次");
        // 越线是在第 11 拍附近（28 °C 起步，每拍 +3）→ 只写了十来拍
        assert!(lp.stats.writes <= 12 * 20, "实际写了 {}", lp.stats.writes);
    }

    /// ⭐⭐ 判据 4（今晚刚挖出来的那条危险，用假躯体**复现**它）：
    ///    **只开力矩、不写目标 → 它朝那个陈旧的 0 冲。**
    #[test]
    fn 只开力矩_它会朝那个陈旧的零冲() {
        let mut body = FakeBody::new(&[21]);
        body.set_pos(21, 3200);
        assert_eq!(body.goal_of(21), 0, "假躯体的目标也是陈旧的 0（和真机一致）");

        body.set_torque(21, true); // ⚠️ 只开力矩
        for _ in 0..60 {
            body.step_all();
        }
        assert!(
            body.pos_of(21) < 3200 - 1000,
            "⭐ 它真的朝行程起点走了：3200 → {}",
            body.pos_of(21)
        );
    }

    /// ⭐⭐ 判据 5：**先写目标、再上力 → 它不动。**
    ///    这就是 `HoldPosition` 存在的全部理由。
    #[test]
    fn 先写目标再上力_它不动() {
        let mut body = FakeBody::new(&[21]);
        body.set_pos(21, 3200);

        // ①② 循环先跑一拍：读回当前位置 → 把目标写成当前位置
        let mut lp = ControlLoop::new(vec![21], Duration::from_millis(20), HoldPosition);
        assert!(matches!(lp.tick(&mut body), Tick::Ok { wrote: 1, .. }));
        assert_eq!(body.goal_of(21), 3200, "目标已经被写成'它现在在哪'");

        // ③ 现在才上力
        body.set_torque(21, true);
        for _ in 0..60 {
            body.step_all();
        }
        assert_eq!(body.pos_of(21), 3200, "⭐ 一步都没动 —— 顺序对了");
    }

    /// ⭐ 判据 6：**定周期真的守得住**。
    ///
    /// ⚠️ 这里用 **1 ms** 跑 1000 拍（1 秒）—— 真机的 20 ms 要到板上量。
    ///    断言故意放宽：宿主机是**尽力而为**的，卡一下不该算测试失败；
    ///    ⚠️ **但"最坏那一拍"必须打出来**，因为判据看的是它，不是平均值。
    #[test]
    fn 定周期守得住() {
        let mut body = FakeBody::new(&ids12());
        let mut lp = ControlLoop::new(ids12(), Duration::from_millis(1), HoldPosition);
        lp.run(&mut body, 1000, true);

        let p = lp.stats.periods().expect("跑过了就该有分布");
        println!(
            "  定周期 1 ms × 1000 拍（宿主机）： min {} µs · 中位 {} µs · P99 {} µs · **max {} µs** → 按最坏算 {:.0} Hz",
            p.min,
            p.median,
            p.p99,
            p.max,
            p.worst_hz()
        );
        assert_eq!(p.n, 999, "1000 拍 ⇒ 999 个间隔");
        // ⚠️ 下界给到 900：`sleep` 会**略早**返回（实测中位 999 µs）——
        //    这是"尽力而为"的调度，不是 bug。判据是**别偏出一个量级**。
        assert!(
            (900..=5_000).contains(&p.median),
            "中位 {} µs 不像 1 ms 周期",
            p.median
        );
        assert!(p.max < 100_000, "最坏那一拍 {} µs —— 太离谱了", p.max);
    }
}
