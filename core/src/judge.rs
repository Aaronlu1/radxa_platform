//! **判据** —— "这块读数算不算正常"。
//!
//! ⭐ 这些之所以住在 `core` 而不是配置文件里：**它们要能被单测**。
//!    这一路反复立的规矩是"判据要**有已知答案**"（`|g|≈9.8`、静止≈0、模长=1.000…），
//!    而"有已知答案"的前提是**你能把它写成一个能跑的断言** —— 配置里写不出断言。
//!
//! ⛔ 别把这里的阈值搬进 `machine.conf`：那是拿可测性换"看着整齐"。

use crate::State;

/// 重力加速度的公认值 —— ⭐ 页面上那个"自然界有已知答案"的判据就是它。
pub const G_STANDARD: f64 = 9.80665;
/// ⭐ 陀螺仪的自检判据：**静止时角速度必须是 0**。实测静止噪声约 0.3 °/s，
///    所以 5 °/s 这个门槛留了十几倍余量。
pub const GYRO_REST_DPS: f64 = 5.0;
/// ⭐ 摄像头那张图的判据：**空间方差**小于这个数就认为"画面里没有结构"。
/// 一片死黑/死白的方差 ≈ 0；真实场景通常几百以上。
/// ⚠️ 它只能说明"没成一团死色"，**不能说明画面是对的** —— 所以图也要给人看。
pub const CAM_FLAT_VAR: f64 = 25.0;

/// 加速度计合模长 → (状态, 说明)。⭐ 判据是"有已知答案"的：静止必须是 9.8。
pub fn accel_verdict(g: f64) -> (State, &'static str) {
    if (g - G_STANDARD).abs() < 0.3 {
        (State::Good, "对得上重力")
    } else if (g - G_STANDARD).abs() < 1.5 {
        (State::Warning, "接近重力但偏了 —— 在动？")
    } else if g < 1.0 {
        (State::Critical, "几乎为零 —— 没在测")
    } else {
        (State::Warning, "和重力差得多 —— 标定不对？")
    }
}

/// 合角速度（度/秒）→ (状态, 说明)。
/// ⭐ 判据本身就是"自然界有已知答案"：**静止 = 0**。
pub fn gyro_verdict(dps: f64) -> (State, &'static str) {
    if dps < GYRO_REST_DPS {
        (State::Good, "静止 —— 就是 0，对上了")
    } else if dps < 30.0 {
        (State::Warning, "有轻微晃动 —— 拿稳再看")
    } else {
        (State::Warning, "正在转动 —— 松手静止后应回到 0")
    }
}

/// 摄像头那一帧：亮度均值 + 空间方差 → (状态, 一句话)。
/// ⭐ 判据是**方差**（"画面里有没有结构"），不是"抓到帧了没"。
pub fn camera_verdict(w: usize, h: usize, mean: f64, var: f64) -> (State, String) {
    if var < CAM_FLAT_VAR {
        (
            State::Warning,
            format!("{w}×{h} · 画面一片纯色（方差 {var:.0}，均值 {mean:.0}）"),
        )
    } else {
        (
            State::Good,
            format!("{w}×{h} · 有画面结构（方差 {var:.0}）"),
        )
    }
}

/// 反解出的**重力方向模长** → 状态。⭐ 必须有已知答案：**它必须是 1.000**。
pub fn gravity_verdict(magnitude: f64) -> (State, &'static str) {
    if (magnitude - 1.0).abs() < 0.02 {
        (State::Good, "必须是 1.000")
    } else {
        (State::Warning, "不是 1 —— 四元数/反解有问题")
    }
}

/// ToF 那一格有没有有效读数。⚠️ `status` 是设备给的**状态位**，不是距离。
pub fn tof_cell_valid(status: u8) -> bool {
    status != 255 && status != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 加速度计判据() {
        assert_eq!(accel_verdict(G_STANDARD).0, State::Good);
        assert_eq!(accel_verdict(9.76).0, State::Good, "实测 9.76 要算对得上");
        assert_eq!(accel_verdict(G_STANDARD + 0.29).0, State::Good);
        assert_eq!(accel_verdict(G_STANDARD + 0.31).0, State::Warning);
        // ⚠️ 几乎为零和"偏了"是两件事：前者是**没在测**（Critical），后者是可能在动
        assert_eq!(accel_verdict(0.2).0, State::Critical);
        assert_eq!(accel_verdict(20.0).0, State::Warning);
    }

    #[test]
    fn 陀螺仪静止判据() {
        assert_eq!(gyro_verdict(0.0).0, State::Good);
        // 实测静止噪声约 0.3 °/s —— 必须落在 good 里，否则页面会一直报黄
        assert_eq!(gyro_verdict(0.3).0, State::Good);
        assert_eq!(gyro_verdict(GYRO_REST_DPS - 0.01).0, State::Good);
        assert_eq!(gyro_verdict(GYRO_REST_DPS + 0.01).0, State::Warning);
        assert_eq!(gyro_verdict(300.0).0, State::Warning);
    }

    #[test]
    fn 重力模长判据() {
        assert_eq!(gravity_verdict(1.0).0, State::Good);
        assert_eq!(gravity_verdict(0.9999).0, State::Good);
        // ⚠️ 3.23 那种（四元数不是单位长度）必须报出来 —— 真踩过
        assert_eq!(gravity_verdict(3.23).0, State::Warning);
        assert_eq!(gravity_verdict(0.0).0, State::Warning);
    }

    #[test]
    fn 摄像头方差判据_死色和真画面要分开() {
        assert_eq!(camera_verdict(640, 480, 16.0, 0.3).0, State::Warning, "一片死黑");
        assert_eq!(camera_verdict(640, 480, 90.0, 3195.0).0, State::Good);
        // ⚠️ 方差大但很暗（没自动曝光那次）：仍算"有结构"，因为判据只管结构
        assert_eq!(camera_verdict(640, 480, 19.0, 385.0).0, State::Good);
    }

    #[test]
    fn tof_格的有效判据() {
        assert!(tof_cell_valid(5));
        assert!(tof_cell_valid(6));
        assert!(!tof_cell_valid(255), "255 = 无数据");
        assert!(!tof_cell_valid(0), "0 = 没目标");
    }
}
