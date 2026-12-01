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
pub const TORQUE_ENABLE: u8 = 40;
/// 目标位置寄存器
pub const GOAL_POSITION: u8 = 42;

pub struct Bus {
    f: std::fs::File,
    /// 读超时（毫秒）。
    /// ⚠️⚠️ **控制循环最重要的一个参数**：`stty` 默认给的是 300 ms，
    ///    于是**一次没应答就白等 300 ms** —— 🧪 实测过：10 台一拍的中位是 4.8 ms，
    ///    而 P99 是 **322 ms**，那个尾巴**全是我们自己的超时**，不是总线慢。
    ///    控制循环里要把它降到几毫秒（读不到就用上一拍的值，**不能停下来等**）。
    pub timeout_ds: u8,
}

impl Bus {
    /// 打开总线。⚠️ 波特率用 `stty` 设（std 里没有 termios）——
    ///    这是"配设备"，所以这一步要能打开设备（进对组）。
    pub fn open(dev: &str, baud: u32, timeout_ds: u8) -> std::io::Result<Bus> {
        let st = Command::new("stty")
            .args([
                "-F",
                dev,
                &baud.to_string(),
                "raw",
                "-echo",
                "min",
                "0",
                "time",
                &timeout_ds.to_string(),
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
        let f = OpenOptions::new().read(true).write(true).open(dev)?;
        Ok(Bus { f, timeout_ds })
    }

    /// 发一个包，把**收到的全部字节**原样返回（不解析）。
    ///
    /// ⭐ 存在的理由：解析器只告诉我们"它认出来的那一帧"。结果**反常**时
    ///    （比如某台舵机突然一直回错误码），需要看到**线上到底有什么** ——
    ///    是设备的真实应答，还是我们自己回声的残渣。
    ///    **"看不懂结果"的时候，退回到原始字节。**
    pub fn raw_exchange(&mut self, pkt: &[u8]) -> Vec<u8> {
        if self.f.write_all(pkt).is_err() || self.f.flush().is_err() {
            return Vec::new();
        }
        let mut buf = [0u8; 256];
        let n = self.f.read(&mut buf).unwrap_or(0);
        buf[..n].to_vec()
    }

    /// 重试若干次，返回 `(解析结果, 最后一次的原始字节)`。
    ///
    /// ⚠️ **重试是必要的**：这条总线上还挂着十几台别的设备，
    ///    别的东西说话时我们可能收到半截帧。**一次读不到不代表设备不在。**
    pub fn exchange(
        &mut self,
        pkt: &[u8],
        id: u8,
        tries: usize,
    ) -> (Option<(u8, Vec<u8>)>, Vec<u8>) {
        let mut last = Vec::new();
        for _ in 0..tries {
            last = self.raw_exchange(pkt);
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
        match self.exchange(&pkt, id, tries).0 {
            Some((err, data)) => servo::servo_feedback(id, &data, err)
                .unwrap_or(JointState { id, present: false, ..Default::default() }),
            None => JointState { id, present: false, ..Default::default() },
        }
    }

    /// 读总线上的 IMU（ID 200）。
    pub fn read_bus_imu(&mut self, tries: usize) -> Option<ImuReading> {
        let pkt = frame::read_packet(BUS_IMU_ID, FEEDBACK_ADDR, 12);
        let (got, _) = self.exchange(&pkt, BUS_IMU_ID, tries);
        match got {
            Some((0, data)) => imu::parse_imu(&data),
            _ => None,
        }
    }

    /// 读力矩使能（⚠️ 写任何东西之前都该先看它 —— 那是会真的让舵机动的开关）
    pub fn torque(&mut self, id: u8) -> Option<u8> {
        let pkt = frame::read_packet(id, TORQUE_ENABLE, 1);
        match self.exchange(&pkt, id, 2).0 {
            Some((0, d)) if !d.is_empty() => Some(d[0]),
            _ => None,
        }
    }

    /// 读一个任意寄存器（给工具用）
    pub fn read_reg(&mut self, id: u8, addr: u8, len: u8, tries: usize) -> Option<(u8, Vec<u8>)> {
        let pkt = frame::read_packet(id, addr, len);
        self.exchange(&pkt, id, tries).0
    }

    /// 写一个任意寄存器（⚠️ 调用方要先过 `servo::poke_guard`）
    pub fn write_reg(&mut self, id: u8, addr: u8, val: u16, tries: usize) -> Option<u8> {
        let pkt = frame::write_packet(id, addr, val);
        self.exchange(&pkt, id, tries).0.map(|(e, _)| e)
    }

    /// 探活（PING）
    pub fn ping(&mut self, id: u8, tries: usize) -> Option<u8> {
        let pkt = frame::ping_packet(id);
        self.exchange(&pkt, id, tries).0.map(|(e, _)| e)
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
