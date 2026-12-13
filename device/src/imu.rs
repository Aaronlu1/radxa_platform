//! 挂在**舵机总线**上的那颗 IMU（飞特 ID 200）—— 不是 I²C 那颗（见架构文档 F.10）。
//!
//! 数据 **12 字节** = 3 × 陀螺仪（i16）+ 3 × **半个四元数**（half）。
//! `w` 不在这 12 字节里，只能反解 —— 所以**姿态的符号是猜的**。

use robot_core::ImuReading;

/// 机身 IMU 写出去的那**一行**（key=value，和 `tofd` / `audiod` 一个形状）。
///
/// ⭐ **格式和生产它的地方住在一起** —— 因为现在有**两个**消费者：
///    · `servoprobe imu`（人看）
///    · `robotd`（写 `/run/robotd/imu.txt` 给网页看）
/// 而**解析它的那半边在 webd 里**。格式写在两边 = 迟早漂开。
///
/// ⚠️ `quat_zero=1` 是**如实说"没有姿态"** —— 绝不回落成一个 identity
///    （那会让下游收到「明明姿势未知却报直立」这种**最坏的谎**）。
pub fn imu_line(ts_ms: u128, id: u8, r: Option<&ImuReading>) -> String {
    let Some(r) = r else {
        // ⭐ 连"没读到"这一行也带单调戳 —— 它记的是**这次尝试**的时刻 ✓
        return format!(
            "ts={ts_ms} ok=0 id={id} error=no-answer mono_us={}",
            crate::clock::mono_us()
        );
    };
    let g = r.gyro;
    let mut line = format!(
        "ts={ts_ms} ok=1 id={id} gx={:.6} gy={:.6} gz={:.6}",
        g[0], g[1], g[2]
    );
    if r.quat_missing {
        line.push_str(" quat_zero=1");
    } else {
        let q = r.quat;
        line.push_str(&format!(
            " quat_zero=0 qx={:.5} qy={:.5} qz={:.5} qw={:.5}",
            q[0], q[1], q[2], q[3]
        ));
    }
    line.push_str(&format!(
        " gxb={:.4} gyb={:.4} gzb={:.4}",
        r.gravity[0], r.gravity[1], r.gravity[2]
    ));
    // ⭐ **单调戳（开机以来的 µs）**：给**跨进程对齐**用（帧 ↔ IMU ↔ 舵机）
    //    ⛔ 不是给人看"多久以前"的 —— 那个是 `ts=`（墙钟）✓ 两件事别混（见 clock.rs）
    line.push_str(&format!(" mono_us={}", crate::clock::mono_us()));
    line
}

/// 陀螺仪一个 LSB 是多少 rad/s。
///
/// 参考实现写的是 **17.5 mdps/LSB**（LSM6DSV16X 在 ±500 dps 量程下的灵敏度）：
/// `0.0175 × π/180`。⚠️ 这是**抄来的常数**，我们还没有独立验证过它 ——
/// 要验证得有"已知角速度"（转台 / 匀速转一圈），现在没有。
pub const GYRO_RAD_PER_LSB: f64 = 0.0175 * std::f64::consts::PI / 180.0;

/// 解析那 12 字节 → `ImuReading`（**设备无关的表示**）。
///
/// ⚠️ 三个 half **全 0 = SFLP 还没写表**，那不是"姿态是原点" ——
///    这时候 `quat_missing = true`，调用方**绝不能回落成 identity**
///    （参考实现原话：否则下游会收到「明明姿势未知却报直立」这种**最坏的谎**）。
pub fn parse_imu(data: &[u8]) -> Option<ImuReading> {
    if data.len() < 12 {
        return None;
    }
    let g = |i: usize| super::frame::i16_le(&data[i..i + 2]) as f64 * GYRO_RAD_PER_LSB;
    let h = |i: usize| super::frame::half_to_f32(super::frame::u16_le(&data[i..i + 2]));
    let (qx, qy, qz) = (h(6), h(8), h(10));
    let missing = qx == 0.0 && qy == 0.0 && qz == 0.0;

    let mut r = ImuReading {
        gyro: [g(0), g(2), g(4)],
        quat: [qx as f64, qy as f64, qz as f64, 0.0],
        quat_missing: missing,
        ..Default::default()
    };
    if !missing {
        // w 只能反解（转子只写了三个 half），取正 —— 所以**符号是猜的**
        let s: f64 = (qx as f64).powi(2) + (qy as f64).powi(2) + (qz as f64).powi(2);
        r.quat[3] = (1.0 - s).max(0.0).sqrt();
        r.gravity = gravity_in_body(&r);
    }
    Some(r)
}

/// 把「世界系竖直向下」反旋回**传感器系** → 得到重力方向。
///
/// ⭐ 这样机身和头部就能用**同一个判据**比：静止时模长必须是 **1.000**（见 `ImuReading`）。
fn gravity_in_body(r: &ImuReading) -> [f64; 3] {
    let (w, x, y, z) = (r.quat[3], -r.quat[0], -r.quat[1], -r.quat[2]); // 取共轭（单位四元数=逆）
    let v = [0.0, 0.0, -1.0]; // 世界系"竖直向下"
    let t = [
        2.0 * (y * v[2] - z * v[1]),
        2.0 * (z * v[0] - x * v[2]),
        2.0 * (x * v[1] - y * v[0]),
    ];
    [
        v[0] + w * t[0] + (y * t[2] - z * t[1]),
        v[1] + w * t[1] + (z * t[0] - x * t[2]),
        v[2] + w * t[2] + (x * t[1] - y * t[0]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 解析静态的那_12_字节() {
        // ⭐ **板上的真实字节**（2026-12-01 从 /dev/ttyS2 读的）——
        //    ⚠️ 我第一版是手编的，编错了（反解出的重力模长 3.23），
        //    测试挂了才发现：**样板要用真数据**，编的只能证明"我编得自洽"。
        let d: [u8; 12] = [226, 255, 16, 0, 255, 255, 154, 29, 106, 24, 47, 174];
        let r = parse_imu(&d).expect("12 字节应该解析得出来");
        // 陀螺仪 raw -30 → rad/s（静止，量级就该是 0.00x）
        assert!((r.gyro[0] - (-30.0 * GYRO_RAD_PER_LSB)).abs() < 1e-12);
        assert!(r.gyro_magnitude() < 0.02, "静止读数该远小于 0.02 rad/s");
        assert!(!r.quat_missing);
        // 重力方向：模长必须 ≈ 1（有已知答案的判据）
        let m = r.gravity_magnitude();
        assert!((m - 1.0).abs() < 1e-3, "重力模长应≈1，实际 {m}");
        // 这块板当时是平的 → 重力基本在 -z
        assert!(r.gravity[2] < -0.99, "实际 {:?}", r.gravity);
        // ⚠️ 短帧必须拒绝
        assert!(parse_imu(&d[..11]).is_none());
    }

    #[test]
    fn 四元数三个_half_全零要认出来是没数据() {
        let d = [0xE4, 0xFF, 0x0F, 0x00, 0xFC, 0xFF, 0, 0, 0, 0, 0, 0];
        let r = parse_imu(&d).expect("帧还是完整的");
        assert!(r.quat_missing, "全 0 必须被认成「没数据」");
        // ⭐ 而且**不能**顺手给一个 identity（那会让下游以为"它是直立的"）
        assert_eq!(r.gravity, [0.0, 0.0, 0.0], "没数据时不该编一个重力方向出来");
        // 但陀螺仪那部分仍然是有效的
        assert!(r.gyro[0] < 0.0);
    }

    /// ⭐ 写出去的那一行 —— **webd 的那半边靠它解析**，所以字段名和形状都是契约。
    #[test]
    fn 那一行的格式() {
        // 没读到 → 如实说没读到（不是编一行 0）
        let l = imu_line(1796115981368, 200, None);
        // ⚠️ 不硬比整行：`mono_us` 是**运行时**的值 ⇒ 比"形状 + 键都在"才是契约 ✓
        assert!(
            l.starts_with("ts=1796115981368 ok=0 id=200 error=no-answer"),
            "{l}"
        );
        assert!(l.contains("mono_us="), "每一行都要带单调戳（对齐靠它）：{l}");

        // 正常 → 该有的字段一个不少
        let d: [u8; 12] = [226, 255, 16, 0, 255, 255, 154, 29, 106, 24, 47, 174];
        let r = parse_imu(&d).unwrap();
        let l = imu_line(1, 200, Some(&r));
        for k in ["ts=1", "ok=1", "id=200", "gx=", "gy=", "gz=", "quat_zero=0", "qx=", "qy=", "qz=", "qw=", "gxb=", "gyb=", "gzb=", "mono_us="] {
            assert!(l.contains(k), "少了 {k}：{l}");
        }

        // ⚠️ SFLP 没写表 → **必须**带 quat_zero=1（下游据此"保留上次好值"，而不是当成直立）
        let z = [0xE4, 0xFF, 0x0F, 0x00, 0xFC, 0xFF, 0, 0, 0, 0, 0, 0];
        let rz = parse_imu(&z).unwrap();
        let lz = imu_line(2, 200, Some(&rz));
        assert!(lz.contains("quat_zero=1"), "{lz}");
        assert!(!lz.contains("qw="), "没姿态的时候不该编一个 qw 出来：{lz}");
    }
}
