//! robot-device —— **设备层**：飞特总线上的东西。
//!
//! ⭐ 它实现 `robot_core::RobotIo` —— 上面的人（控制循环、工具、面板）
//!    只认那个接口，**不认串口**。换设备/换总线，改的是这一层。
//!
//! ⚠️ 这里**可以有** `/dev/ttyS2`、`stty`、寄存器地址；
//!    `robot-core` **一个都不能有**。这条线是"可移植性"的落点。

pub mod bus;
pub mod clock;
pub mod fake;
pub mod frame;
pub mod imu;
pub mod servo;

pub use bus::{Bus, ACCEL, BUS_IMU_ID, GOAL_POSITION, TORQUE_ENABLE, TORQUE_LIMIT};
