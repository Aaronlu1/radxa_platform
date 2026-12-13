//! `camjpeg` —— 把 camd 那一帧（**NV12 的 Y 平面**）编成**灰度 JPEG**。
//!
//! ```text
//! camjpeg <in.nv12> <w> <h> <scale> <quality> <out.jpg>
//! ```
//! · `scale`：`1` = 原尺寸 · `2` = 每 2×2 **取平均**成 1 个像素 · `4` = 每 4×4 …
//!   ⭐ 为什么要它：给"人看"那条路，**够看就行** —— 边长减半、数据量降 4 倍 ✓
//!   ⚠️ 用**取平均**而不是"抽点"：抽点会起摩尔纹（画面里的细纹会变成假的粗纹 ✗）
//! · `quality`：1..=100（⛔ 别指望它是"百分比质量"，它只是量化表的缩放 ✓）
//!
//! ⚠️ **只看 Y 平面**（前 `w*h` 字节）—— 色彩在后面的 UV 里，本工具**不看**
//!    （🔁 [D-041]：我们这条路**只用 Y** ✓；要看彩色是另一条路）
//!
//! ⭐ 输出一行 key=value 给调用方（camd 要把它写进状态）：`out=WxH bytes=… us=… quality=… scale=…`
//!
//! 🔁 为什么自己写编码器（而不用 libjpeg）：见 [`robot_core::jpeg`] 开头那段 ——
//!    板上**只有 `.so`、没有头文件** ⇒ 用它就得手抄那个大结构体 ⇒ ABI 一错就静默坏 ✗

use robot_core::jpeg;

fn die(msg: &str) -> ! {
    eprintln!("{msg}");
    std::process::exit(2);
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 7 {
        die("用法：camjpeg <in.nv12> <w> <h> <scale> <quality> <out.jpg>");
    }
    let w: usize = a[2].parse().unwrap_or_else(|_| die("w 得是个整数"));
    let h: usize = a[3].parse().unwrap_or_else(|_| die("h 得是个整数"));
    // ⚠️ `parse::<T>()` 这里**必须显式标类型** —— 后面跟着 `.max()`/`.clamp()` 时，
    //    编译器没法从 `die()`（返回 `!`）那个闭包推出来 ✗（🧪 第一版就是这儿编不过）
    let scale: usize = a[4].parse::<usize>().unwrap_or_else(|_| die("scale 得是个整数")).max(1);
    let quality: u8 = a[5].parse::<u8>().unwrap_or_else(|_| die("quality 得是个整数")).clamp(1, 100);
    if w == 0 || h == 0 {
        die("宽/高不能是 0");
    }

    let raw = match std::fs::read(&a[1]) {
        Ok(v) => v,
        Err(e) => die(&format!("读不了 {}：{e}", a[1])),
    };
    if raw.len() < w * h {
        die(&format!(
            "文件比 w*h 还短：{} < {}（这是 NV12 的 Y 平面吗？）",
            raw.len(),
            w * h
        ));
    }

    let (ow, oh) = ((w + scale - 1) / scale, (h + scale - 1) / scale);
    let mut y = vec![0u8; ow * oh];
    if scale == 1 {
        y.copy_from_slice(&raw[..w * h]);
    } else {
        for oy in 0..oh {
            for ox in 0..ow {
                let (mut s, mut n) = (0u32, 0u32);
                for dy in 0..scale {
                    for dx in 0..scale {
                        // ⚠️ 越界就夹到边界（不然右边/下边会多一条假的暗边 ✓）
                        let sy = (oy * scale + dy).min(h - 1);
                        let sx = (ox * scale + dx).min(w - 1);
                        s += raw[sy * w + sx] as u32;
                        n += 1;
                    }
                }
                y[oy * ow + ox] = (s / n) as u8;
            }
        }
    }

    let t0 = std::time::Instant::now();
    let jpg = jpeg::encode_gray(&y, ow, oh, quality);
    let us = t0.elapsed().as_micros();

    if let Err(e) = std::fs::write(&a[6], &jpg) {
        die(&format!("写不了 {}：{e}", a[6]));
    }
    println!(
        "out={}x{} bytes={} us={} quality={} scale={}",
        ow, oh, jpg.len(), us, quality, scale
    );
}
