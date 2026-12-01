//! **总线本身**：谁持有串口、怎么发事务。
//!
//! ⭐ 这是设备层里**唯一碰硬件**的地方（开 `/dev/ttyS*`、调 `stty`）——
//!    上面的人都通过 `robot_core::RobotIo` 这个接口用它。
//!    换平台/换总线，改的是这一个文件。

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::process::Command;

use robot_core::{ImuReading, JointState, RobotIo};

use crate::frame::{self, find_frame};
use crate::{imu, servo};

/// 总线上的 IMU 固定是 ID 200（见架构文档 F.10）
pub const BUS_IMU_ID: u8 = 200;
/// 舵机反馈区起点
const FEEDBACK_ADDR: u8 = 0x38;
const FEEDBACK_LEN: u8 = 15;
/// 力矩使能寄存器（⚠️ RAM 区，断电就回 0）
///
/// ⚠️⚠️ **别只写它** —— 目标位置寄存器里可能躺着一个**陈旧的 `0`**
///    （⭐ 上电**不会**把当前位置拷进目标寄存器），于是"上力"本身
///    就成了一条"走到行程起点"的命令。
///    🧪 2026-12-01：12 台里 **11 台**的目标寄存器是 `0`，而位置在 1100–3300 之间。
///    → **规矩：上力之前，目标必须先写成"当前位置"。**
pub const TORQUE_ENABLE: u8 = 40;
/// 目标位置寄存器（⚠️ **单写它不足以启动运动**，见 `arm_move`）
pub const GOAL_POSITION: u8 = 42;
/// `WritePosEx` 那个 7 字节块的起点。
///
/// ```text
/// 41     42 43     44 45     46 47
/// acc  │   pos   │   cur   │   spd      （低字节在前，2 字节一组）
/// ```
/// ⚠️ **名字仍存疑**：参考实现把这个函数参数叫 `torque`，
///    而它自己的 `reg` 表把 44 叫 `GOAL_CURRENT`（目标电流，6.5 mA/LSB）。
///    **地址和用法是清楚的，名字没有定论。**
pub const ACCEL: u8 = 41;
/// 写进 `44` 的那个数（0.1% 单位 → 980 = 98%）。
///
/// ⚠️ **它不是我们独有的魔数** —— `980` 是 EEPROM 里 `16`（最大扭矩）和
///    `48`（转矩限制）的**出厂值**（12 台全一样）。参考实现选它，
///    理由就是"和出厂上限一致"（它源码里的注释：*the same cap as `max_torque` / `TORQUE_LIMIT`*）。
pub const TORQUE_LIMIT: u16 = 980;

pub struct Bus {
    f: std::fs::File,
    /// 一次事务的**等待预算**（微秒）。
    ///
    /// ⚠️⚠️ **这个数是控制循环的分水岭**，而且**不能交给 `stty`**：
    ///    `stty` 的 `time N` 单位是 **0.1 秒** —— 最小非零值就是 **100 ms**，
    ///    控制循环要的"几毫秒"它给不了。而且它等不到**一整串**应答
    ///    （同步读的应答是分段来的，每台之间隔着它的返回延时）。
    ///    🧪 实测证据：一次同步读只收到 26 字节（第一帧还缺了 `FF FF` 头、第二帧只到一半）。
    ///    → 所以串口设成 **`min 0 time 0`（立刻返回）**，**等待由这里在用户态做**。
    pub deadline_us: u64,
}

impl Bus {
    /// 改一次事务的等待预算（控制循环用得上）
    pub fn set_deadline_us(&mut self, us: u64) {
        self.deadline_us = us;
    }
}

impl Bus {
    /// 打开总线。⚠️ 波特率用 `stty` 设（std 里没有 termios）——
    ///    这是"配设备"，所以这一步要能打开设备（进对组）。
    ///
    /// ⭐⭐ **它会占住这条线**（独占锁）—— 见下面那段注释。
    pub fn open(dev: &str, baud: u32, deadline_us: u64) -> std::io::Result<Bus> {
        let f = OpenOptions::new().read(true).write(true).open(dev)?;

        // ⭐⭐ **所有权唯一：这条半双工线上同时只能有一个进程。**
        //
        // ⚠️⚠️ 光靠"大家记得别同时开"**不是机制，是约定** —— 而这个坑已经踩过：
        //    两个进程交错着在同一对线上收发，**看到的是噪声**，
        //    而且症状会**伪装成"硬件坏了"**（架构 F.7 那条打不通的排查）。
        //    🧪 我每次手工读数都得先 `systemctl stop busd` —— 那是"**我记得**",
        //       不是"**系统不让**"。这一条就是把它从约定变成机制。
        //
        // → 开设备的时候**顺手加一把锁**：拿不到就**明确失败**，说清大概率是谁。
        // ⚠️ 它是 **advisory**（建议性）锁：**所有走 [`Bus::open`] 的进程**都受约束；
        //    绕过它直接 open 设备的（比如 `stty` 自己）不受约束 —— 够用了，
        //    因为我们这边**只有这一个入口**。
        if let Err(e) = f.try_lock() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!(
                    "{dev} 已经被别的进程占着（{e:?}）—— 拒绝打开。\n\
                     ⚠️ 这条半双工线上**只能有一个进程**：两个进程交错着收发 = 噪声，\n\
                       而且症状会**伪装成「硬件坏了」**（架构 F.7 那条排查就是这个坑）。\n\
                     先看是谁占着：\n\
                       sudo fuser -v {dev}        # 谁开着这个设备\n\
                       systemctl status busd      # 大概率是它（它是常态的持有者）\n\
                     要么停掉它，要么别在这一刻读。"
                ),
            ));
        }

        // ⭐ 锁到手了，**现在才**去配这条线（顺序要紧：别人正在用的时候别去改它的参数）
        let st = Command::new("stty")
            .args([
                "-F",
                dev,
                &baud.to_string(),
                "raw",
                "-echo",
                "min",
                "0",
                // ⚠️ `time 0` = **立刻返回**（有多少读多少）—— 等待由 `expect()` 在用户态做。
                //    为什么不用 `time 3`：它的单位是 **0.1 秒**（最小非零值 100 ms），
                //    控制循环要的"几毫秒"它给不了；而且它**等不到一整串**同步读应答。
                "time",
                "0",
            ])
            .status();
        match st {
            Ok(s) if s.success() => {}
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    format!("设 {dev} 失败（stty 要能打开这个设备；试试 sudo）"),
                ))
            }
        }
        // ⭐ `f` 在前面就开好了（**锁也是那时候拿的**）—— 这里只需要把它装进 Bus。
        //    ⚠️ 锁的寿命 = `f` 的寿命 = `Bus` 的寿命：**`Bus` 一析构就把线让出来**，
        //       进程被 kill 也一样（内核收回去）—— 不会留下"锁死了但没人用"的状态。
        Ok(Bus { f, deadline_us })
    }

    /// 发一个包，把**收到的全部字节**原样返回（不解析）。
    ///
    /// ⭐ 存在的理由：解析器只告诉我们"它认出来的那一帧"。结果**反常**时
    ///    （比如某台舵机突然一直回错误码），需要看到**线上到底有什么** ——
    ///    是设备的真实应答，还是我们自己回声的残渣。
    ///    **"看不懂结果"的时候，退回到原始字节。**
    pub fn raw_exchange(&mut self, pkt: &[u8]) -> Vec<u8> {
        self.expect(pkt, 0)
    }

    /// 发一包，然后**读到"够了"或者超预算**。
    ///
    /// **为什么要自己等**：同步读的应答是**分段**来的（每台之间隔着它的返回延时），
    /// 一次 `read()` 只拿到第一段 —— 🧪 实测就是这样（26 字节，第一帧还缺了头）。
    /// ⚠️ 而 `stty` 的等待粒度是 0.1 s，太粗 —— 所以串口设成立刻返回，等待在这里做。
    ///
    /// `want`：期望的字节数（0 = 不设目标，等一小会儿看有什么）。
    pub fn expect(&mut self, pkt: &[u8], want: usize) -> Vec<u8> {
        self.expect_with(pkt, want, self.deadline_us)
    }

    /// 同 `expect`，但**这一次**用指定的预算。
    ///
    /// ⚠️ 为什么需要它：**同步写基本没有应答**（🧪 实测收到 0 台）——
    ///    按"每台 6 字节"去等，就**白白等满整个预算**（6 ms），
    ///    于是"同步写"看起来比顺序写还慢 ✗ 那根本不是总线时间。
    ///    → 写这类**发出去就算数**的命令，给一个**短预算**（够收到状态帧即可）。
    pub fn expect_with(&mut self, pkt: &[u8], want: usize, budget_us: u64) -> Vec<u8> {
        if self.f.write_all(pkt).is_err() || self.f.flush().is_err() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let t0 = std::time::Instant::now();
        loop {
            let mut buf = [0u8; 1024];
            match self.f.read(&mut buf) {
                Ok(0) => {}   // `time 0`：没数据就立刻回来 → 我们小睡一下再问
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(_) => break,
            }
            if want > 0 && out.len() >= want {
                break;
            }
            if t0.elapsed().as_micros() as u64 >= budget_us {
                break;
            }
            // ⚠️ 小睡而不是死转：1 Mbps 下一个字节 ~8 µs，50 µs 的粒度足够，
            //    又不至于把 CPU 烧掉（这条总线是电池供电的）
            std::thread::sleep(std::time::Duration::from_micros(50));
        }
        out
    }

    /// 重试若干次，返回 `(解析结果, 最后一次的原始字节)`。
    ///
    /// ⚠️ **重试是必要的**：这条总线上还挂着十几台别的设备，
    ///    别的东西说话时我们可能收到半截帧。**一次读不到不代表设备不在。**
    ///
    /// `want`：**这一条命令该收多少字节**（应答帧 = 头2 + ID1 + LEN1 + 错误码1 + 数据n + 校验1 = n+6）。
    /// ⚠️ 不传的话就得**一直等到预算用完** —— 🧪 实测过：10 台逐个读因此从 4.4 ms 变成 61 ms。
    ///    **知道该收多少，就要收够就返回。**
    pub fn exchange(
        &mut self,
        pkt: &[u8],
        id: u8,
        tries: usize,
        want: usize,
    ) -> (Option<(u8, Vec<u8>)>, Vec<u8>) {
        let mut last = Vec::new();
        for _ in 0..tries {
            last = self.expect(pkt, want);
            if let Some(frame) = find_frame(&last, id, pkt) {
                return (Some(frame), last);
            }
        }
        (None, last)
    }

    /// 读一台的反馈区 → `JointState`。
    /// ⚠️ **读不到也返回 `present: false`**，不返回 `None` ——
    ///    "没读到"和"不存在"是两件事，上层要能分开处理。
    pub fn read_joint(&mut self, id: u8, tries: usize) -> JointState {
        let pkt = frame::read_packet(id, FEEDBACK_ADDR, FEEDBACK_LEN);
        match self.exchange(&pkt, id, tries, FEEDBACK_LEN as usize + 6).0 {
            Some((err, data)) => servo::servo_feedback(id, &data, err)
                .unwrap_or(JointState { id, present: false, ..Default::default() }),
            None => JointState { id, present: false, ..Default::default() },
        }
    }

    /// ⭐⭐ **同步读**：**一条请求读多台** —— 控制循环能省时间就靠它。
    ///
    /// ⚠️⚠️ **全有或全无**（参考实现量过）：只要**有一台没应答**，
    ///    这条事务就整拍失败 —— 它**不会**给"短答复"。
    ///    所以返回 `None` 的意思是"这一拍没读到"，而**不是**"这些设备不存在"。
    ///    调用方**要保留上一拍的值**，别把一次没读到当成新闻。
    ///
    /// ⚠️ 另一条直接后果：**ID 表里只能放真的装着的那些** ——
    ///    少一台就整拍读不到（这正是 `machine.conf` 里那张表要准的原因）。
    ///
    /// `sdk_len`：LEN 字段的两种算法（见 `frame::sync_read_packet`）。
    pub fn read_joints_sync(&mut self, ids: &[u8], sdk_len: bool) -> (Option<Vec<JointState>>, Vec<u8>) {
        let pkt = frame::sync_read_packet(FEEDBACK_ADDR, FEEDBACK_LEN, ids, sdk_len);
        // ⚠️ 期望长度 = 每台一帧：头(FF FF) + ID + LEN + 错误码 + 15 字节 + 校验 = 21
        let raw = self.expect(&pkt, ids.len() * 21);
        let frames = frame::find_all_frames(&raw, &pkt);
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            // ⚠️ 少一台就整个 None —— 见上面那条
            let f = match frames.iter().find(|(fid, _, _)| *fid == id) {
                Some(f) => f,
                None => return (None, raw),
            };
            match servo::servo_feedback(id, &f.2, f.1) {
                Some(js) => out.push(js),
                None => return (None, raw),
            }
        }
        (Some(out), raw)
    }

    /// ⭐⭐ **同步写**：一条请求把 N 台的目标位置一起写下去。
    ///
    /// ⚠️⚠️ **这是"会真的让它动"的操作**（力矩开着的话）——
    ///    调用方**必须自己确认力矩状态**，这不是总线层的责任。
    ///    控制循环里的规矩（架构文档 F.7）：**写之前先读 `addr 40` 看力矩**。
    ///
    /// 返回：写了几台（拿到的应答帧数）。⚠️ 同步写的应答**没有数据段**，
    /// 每台只回一个状态帧（`FF FF ID 02 <错误码> <校验>`）。
    pub fn write_goals_sync(&mut self, targets: &[(u8, u16)]) -> usize {
        let items: Vec<(u8, Vec<u8>)> = targets
            .iter()
            .map(|(id, pos)| (*id, vec![(pos & 0xFF) as u8, (pos >> 8) as u8]))
            .collect();
        let pkt = frame::sync_write_packet(GOAL_POSITION, 2, &items);
        // ⚠️ 实测**这些舵机不回状态帧** → 不能按"每台 6 字节"去等（会白等满预算）。
        //    给一个短预算：有应答就收，没有就当它收到了（写的位置是"它现在的位置"，即便没写进去也不会有事）。
        // ⚠️ 实测这些舵机【不回】同步写的应答（0 台）→ 等待是白等。
        //    给个很小的窗口：万一有回的就收下。**写没有应答**这件事本身很重要：
        //    控制循环只能靠"下一拍读回来的位置"判断写有没有生效。
        let raw = self.expect_with(&pkt, 0, 300);
        frame::find_all_frames(&raw, &pkt).len()
    }

    /// 读总线上的 IMU（ID 200）。
    pub fn read_bus_imu(&mut self, tries: usize) -> Option<ImuReading> {
        let pkt = frame::read_packet(BUS_IMU_ID, FEEDBACK_ADDR, 12);
        let (got, _) = self.exchange(&pkt, BUS_IMU_ID, tries, 12 + 6);
        match got {
            Some((0, data)) => imu::parse_imu(&data),
            _ => None,
        }
    }

    /// 读力矩使能（⚠️ 写任何东西之前都该先看它 —— 那是会真的让舵机动的开关）
    pub fn torque(&mut self, id: u8) -> Option<u8> {
        let pkt = frame::read_packet(id, TORQUE_ENABLE, 1);
        match self.exchange(&pkt, id, 2, 1 + 6).0 {
            Some((0, d)) if !d.is_empty() => Some(d[0]),
            _ => None,
        }
    }

    /// 读一个任意寄存器（给工具用）
    pub fn read_reg(&mut self, id: u8, addr: u8, len: u8, tries: usize) -> Option<(u8, Vec<u8>)> {
        let pkt = frame::read_packet(id, addr, len);
        self.exchange(&pkt, id, tries, len as usize + 6).0
    }

    /// 写一个任意寄存器（⚠️ 调用方要先过 `servo::poke_guard`）
    pub fn write_reg(&mut self, id: u8, addr: u8, val: u16, tries: usize) -> Option<u8> {
        let pkt = frame::write_packet(id, addr, val);
        self.exchange(&pkt, id, tries, 6).0.map(|(e, _)| e)
    }

    /// 写一段**多字节**（寄存器表左边那一列，按地址顺序）。
    pub fn write_block(&mut self, id: u8, addr: u8, data: &[u8], tries: usize) -> Option<u8> {
        let pkt = frame::write_block_packet(id, addr, data);
        self.exchange(&pkt, id, tries, 6).0.map(|(e, _)| e)
    }

    /// ⭐⭐ **启动一次运动** —— 参考实现量出来的做法。
    ///
    /// ⚠️⚠️ **光写目标位置（42）不够**：那样 `44` 还是 0，
    ///    HD1910 的固件**不"武装"这次运动** → 舵机不使劲 → **不动**。
    ///    （参考实现原话：*leave goal-torque at 0 and do not arm a move*。）
    ///    → 必须写 **7 字节块 @ ACCEL(41)**：`acc(1) | pos(2) | cur(2) | spd(2)`。
    ///    其中 `acc=0` 和 `speed=0` 都表示**最大**（不是"零速"）。
    ///
    /// ✅ **我们的块和参考实现逐字节一致**（`encode_write_pos_ex()`，
    ///    那边还有一条测试钉着这个布局）—— 所以"块格式写错"这条基本可以排除。
    ///
    /// 🧪 **2026-12-01 实测（ID 10）：块确实写进去了，但一步没走。**
    ///    `move … 10 +20`：位置 `1114` → 回读 `addr 42` = **`1134`**（= 1114 + 20），
    ///    而实际位置停在 `1113`。⭐ 12 台里**只有这一台**的目标寄存器不是 `0`。
    ///
    /// ⚠️ **⚠️ 定论之前别把它当"已验证的武装方法"**：
    ///    缺一个**对照组** —— 同一条命令打一台**已知能动**的舵机（ID 11）。
    ///    它动 → 那台 ID 10 确实坏了；它不动 → **问题在我们这边**（尽管和参考实现一样）。
    ///    📌 2026-12-01 决定先搁置（"关于舵机，先这样"）。
    ///
    /// ⚠️ 这是**会真的让它动**的操作。调用方负责：写之前确认力矩/机械状态、
    ///    写完**卸力**（`release_all`）。
    pub fn arm_move(&mut self, id: u8, pos: u16, torque: u16) -> Option<u8> {
        let block = frame::write_pos_ex(pos, torque);
        self.write_block(id, ACCEL, &block, 3)
    }

    /// 探活（PING）
    pub fn ping(&mut self, id: u8, tries: usize) -> Option<u8> {
        let pkt = frame::ping_packet(id);
        self.exchange(&pkt, id, tries, 6).0.map(|(e, _)| e)
    }
}

/// ⭐ `Bus` 实现 `RobotIo` —— **上层只认这个接口，不认串口**。
impl RobotIo for Bus {
    fn read_joints(&mut self, ids: &[u8]) -> Vec<JointState> {
        ids.iter().map(|&id| self.read_joint(id, 2)).collect()
    }

    fn write_goal(&mut self, id: u8, pos: u16) -> bool {
        self.write_reg(id, GOAL_POSITION, pos, 2) == Some(0)
    }

    /// ⭐ 覆盖默认实现：**一条请求写全部**。
    ///
    /// ⚠️ 返回的是**下发了几台**，不是"几台应答了" ——
    ///    `write_goals_sync` 内部拿到的是应答帧数，而 🧪 **这些舵机根本不回同步写**
    ///    （实测 0 台）。**写有没有生效，只能靠下一拍读回来的位置判断。**
    fn write_goals(&mut self, goals: &[(u8, u16)]) -> usize {
        let _acks = self.write_goals_sync(goals);
        goals.len()
    }

    fn read_imu(&mut self) -> Option<ImuReading> {
        self.read_bus_imu(2)
    }

    fn release_all(&mut self, ids: &[u8]) -> usize {
        // ⭐ 安全出口：写 0 到力矩使能（RAM 区，不是 EEPROM —— 别搞混，那条会改 ID）
        let mut ok = 0;
        for &id in ids {
            if self.write_reg(id, TORQUE_ENABLE, 0, 2) == Some(0) {
                ok += 1;
            }
        }
        ok
    }
}
