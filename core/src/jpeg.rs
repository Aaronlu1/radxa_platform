//! **灰度基线 JPEG 编码器**（零依赖、纯逻辑、宿主机可测）。
//!
//! ── ⭐ 为什么要自己写（2026-12-13 板上量过之后才定的）──────────────────
//!   🧪 板上**没有任何命令行编码器**（`cjpeg` / `ffmpeg` / `PIL` 全没有 ✗），
//!   而 **`libjpeg.so.62` 在、`jpeglib.h` 不在** ✗ —— 要用它就得**手抄那个大结构体**
//!   （`jpeg_compress_struct`，布局随版本变）⇒ ⛔ **ABI 对不上就是"静默坏"**，
//!   这仓库最恨这一类（"错的东西长得和对了的一模一样"）。
//!   ⭐ 而**灰度**基线 JPEG 是这套格式里最小的一种：单分量、一张量化表、两张霍夫曼表 ——
//!   正好和我们的设计同源（[D-041]：**只用 Y 平面**）✓ ⇒ 自己写反而最短、最不依赖 ✓
//!
//! ── 📐 格式（ITU T.81 的基线顺序流）────────────────────────────────
//! ```text
//! SOI │ APP0(JFIF) │ DQT │ SOF0 │ DHT(DC,AC) │ SOS │ 熵数据 │ EOI
//! ```
//! ⚠️ **表是规范里那张（Annex K）**，⛔ 不是我们发明的 —— 抄来的常数都标了出处 ✓
//! ⚠️ 熵数据里 **`0xFF` 后面要补一个 `0x00`**（不然会被当成标记 ✗）·
//!    最后一个字节不满时**补 1**（规范要求 ✓）
//!
//! [D-041]: ../../cmemory/10-决策日志.md

/// ITU T.81 Annex K 的标准亮度量化表（8×8，按行）。
/// ⚠️ 抄的是规范那张表 —— ⛔ 别改（它会同时影响体积和质量，改了要重新量）
const Q_LUMA: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, //
    12, 12, 14, 19, 26, 58, 60, 55, //
    14, 13, 16, 24, 40, 57, 69, 56, //
    14, 17, 22, 29, 51, 87, 80, 62, //
    18, 22, 37, 56, 68, 109, 103, 77, //
    24, 35, 55, 64, 81, 104, 113, 92, //
    49, 64, 78, 87, 103, 121, 120, 101, //
    72, 92, 95, 98, 112, 100, 103, 99,
];

/// 之字形扫描顺序（规范 Figure A.6）—— 量化后按这个顺序送进霍夫曼 ✓
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, //
    12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, //
    35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, //
    58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// 标准亮度 DC 霍夫曼表（规范 Annex K.3.3.1）：`BITS` = 各码长的码字数。
const DC_BITS: [u8; 17] = [0, 0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

/// 标准亮度 AC 霍夫曼表（规范 Annex K.3.3.2）
const AC_BITS: [u8; 17] = [0, 0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const AC_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, //
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0, //
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28, //
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, //
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, //
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, //
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, //
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, //
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, //
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, //
    0xf9, 0xfa,
];

/// 把标准表按 `bits` 展开成"码字 → (码长, 码值)"的查找表 ✓
fn build_huff(bits: &[u8; 17], vals: &[u8]) -> [(u16, u8); 256] {
    let mut t = [(0u16, 0u8); 256];
    let mut code: u16 = 0;
    let mut k = 0usize;
    for len in 1..=16u8 {
        for _ in 0..bits[len as usize] {
            if k < vals.len() {
                t[vals[k] as usize] = (code, len);
                k += 1;
            }
            code += 1;
        }
        code <<= 1;
    }
    t
}

/// 位写入器：MSB 在前；⭐ **写出的 `0xFF` 后面补 `0x00`**（不然会被当成标记 ✗）
struct BitWriter {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl BitWriter {
    fn new() -> BitWriter {
        BitWriter { out: Vec::new(), acc: 0, n: 0 }
    }
    fn put(&mut self, code: u16, len: u8) {
        for i in (0..len).rev() {
            let bit = (code >> i) & 1;
            self.acc = (self.acc << 1) | bit as u32;
            self.n += 1;
            if self.n == 8 {
                let b = (self.acc & 0xFF) as u8;
                self.out.push(b);
                if b == 0xFF {
                    self.out.push(0x00); // ⭐ 字节填充
                }
                self.acc = 0;
                self.n = 0;
            }
        }
    }
    /// 收尾：不满一个字节时**补 1**（规范要求的填充 ✓）
    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            let pad = 8 - self.n;
            let b = ((self.acc << pad) | ((1u32 << pad) - 1)) as u8;
            self.out.push(b);
            if b == 0xFF {
                self.out.push(0x00);
            }
        }
        self.out
    }
}

/// 把一个"数"按 JPEG 的规矩编码：⭐ **负数用反码**（规范 F.1.2.1.2）✓
/// 返回 (类别=位数, 位模式)
fn magnitude(v: i32) -> (u8, u16) {
    if v == 0 {
        return (0, 0);
    }
    let a = v.unsigned_abs();
    let mut size = 0u8;
    while (a >> size) > 0 {
        size += 1;
    }
    if v > 0 {
        (size, v as u16)
    } else {
        (size, (v - 1 + (1 << size)) as u16) // 反码：v<0 ⇒ v-1+2^size ✓
    }
}

/// `quality` 先按规范那套缩放成实际量化表（1..=100，越大量化越细、图越清楚/越大）
fn scaled_quant(quality: u8) -> [u16; 64] {
    let q = quality.clamp(1, 100) as i32;
    let scale = if q < 50 { 5000 / q } else { 200 - q * 2 };
    let mut t = [0u16; 64];
    for i in 0..64 {
        let v = (Q_LUMA[i] as i32 * scale + 50) / 100;
        t[i] = v.clamp(1, 255) as u16;
    }
    t
}

/// 二维 8×8 DCT-II（正交归一，规范 A.3.3）—— ⚠️ 先做 **level shift（−128）** ✓
fn dct8(block: &[f32; 64]) -> [f32; 64] {
    // 预算好余弦表：cos((2x+1)uπ/16)
    let mut c = [[0f32; 8]; 8];
    for u in 0..8 {
        for x in 0..8 {
            c[u][x] = (((2 * x + 1) as f32) * (u as f32) * std::f32::consts::PI / 16.0).cos();
        }
    }
    let cu = |u: usize| if u == 0 { 1.0 / std::f32::consts::SQRT_2 } else { 1.0 };
    // ⭐ **可分离**：先对每一【行】做 1 维 DCT，再对每一【列】做 1 维 ✓
    //    🧪 原来是朴素四重循环（每块 64×64 = **4096 次**乘加 ✗）⇒ 这样是 **1024 次**（快 4 倍 ✓），
    //    而数学上**完全一样**（二维 DCT 就是两个一维的直积 ✓）—— 两个 0.5 乘起来就是那个 1/4 ✓
    let mut tmp = [0f32; 64];
    for y in 0..8 {
        for u in 0..8 {
            let mut s = 0f32;
            for x in 0..8 {
                s += block[y * 8 + x] * c[u][x];
            }
            tmp[y * 8 + u] = 0.5 * cu(u) * s;
        }
    }
    let mut out = [0f32; 64];
    for u in 0..8 {
        for v in 0..8 {
            let mut s = 0f32;
            for y in 0..8 {
                s += tmp[y * 8 + u] * c[v][y];
            }
            out[v * 8 + u] = 0.5 * cu(v) * s;
        }
    }
    out
}

/// ⭐ **编码**：8 位灰度平面 → 基线 JPEG 字节流。
///
/// ⚠️ `y.len()` 至少要是 `w*h`（多余的不看 ✓）· 非 8 的倍数时**边缘块按边界像素补齐** ✓
pub fn encode_gray(y: &[u8], w: usize, h: usize, quality: u8) -> Vec<u8> {
    assert!(w > 0 && h > 0, "宽高不能是 0");
    assert!(y.len() >= w * h, "给的平面比 w*h 还短");
    let qt = scaled_quant(quality);
    let dc_tab = build_huff(&DC_BITS, &DC_VALS);
    let ac_tab = build_huff(&AC_BITS, &AC_VALS);

    let mut out: Vec<u8> = Vec::with_capacity(w * h / 8 + 1024);
    let seg = |out: &mut Vec<u8>, m: u8, body: &[u8]| {
        out.push(0xFF);
        out.push(m);
        let len = (body.len() + 2) as u16;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(body);
    };

    // SOI
    out.extend_from_slice(&[0xFF, 0xD8]);
    // APP0 / JFIF（⭐ 有些解码器没有它也行，但这是"规矩"）
    seg(
        &mut out,
        0xE0,
        &[
            b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
        ],
    );
    // DQT（8 位精度、表 0）—— ⚠️ 表要按**之字形**写
    {
        let mut b = vec![0x00u8];
        for &i in ZIGZAG.iter() {
            b.push(qt[i] as u8);
        }
        seg(&mut out, 0xDB, &b);
    }
    // SOF0（基线、8 位、单分量、采样 1×1、量化表 0）
    {
        let mut b = vec![8u8];
        b.extend_from_slice(&(h as u16).to_be_bytes());
        b.extend_from_slice(&(w as u16).to_be_bytes());
        b.push(1); // 分量数
        b.extend_from_slice(&[1, 0x11, 0x00]); // id=1 · 采样 1×1 · 量化表 0
        seg(&mut out, 0xC0, &b);
    }
    // DHT（DC 表 0 + AC 表 0）
    {
        let mut b = vec![0x00u8];
        b.extend_from_slice(&DC_BITS[1..]);
        b.extend_from_slice(&DC_VALS);
        b.push(0x10); // AC 表 0
        b.extend_from_slice(&AC_BITS[1..]);
        b.extend_from_slice(&AC_VALS);
        seg(&mut out, 0xC4, &b);
    }
    // SOS（单分量、DC/AC 都用表 0、谱选择 0..63、逐次逼近 0）
    seg(&mut out, 0xDA, &[1, 1, 0x00, 0x00, 0x3F, 0x00]);

    // ── 熵数据：逐 8×8 块 ──
    let mut bw = BitWriter::new();
    let mut prev_dc = 0i32;
    let mut by = 0usize;
    while by < h {
        let mut bx = 0usize;
        while bx < w {
            // 取块（⚠️ 超出边界的按**边界像素**补 —— 不然边缘会花 ✓）
            let mut blk = [0f32; 64];
            for yy in 0..8 {
                for xx in 0..8 {
                    let sy = (by + yy).min(h - 1);
                    let sx = (bx + xx).min(w - 1);
                    blk[yy * 8 + xx] = y[sy * w + sx] as f32 - 128.0; // ⭐ level shift
                }
            }
            let d = dct8(&blk);
            // 量化 + 之字形
            let mut zz = [0i32; 64];
            for k in 0..64 {
                let i = ZIGZAG[k];
                let v = d[i] / qt[i] as f32;
                zz[k] = v.round() as i32;
            }
            // DC：和上一块**差分**
            let diff = zz[0] - prev_dc;
            prev_dc = zz[0];
            let (s, bits) = magnitude(diff);
            let (code, len) = dc_tab[s as usize];
            bw.put(code, len);
            if s > 0 {
                bw.put(bits, s);
            }
            // AC：零游程 + 类别；⛔ 连续 16 个零以上要用 ZRL(0xF0)
            let mut run = 0usize;
            for k in 1..64 {
                if zz[k] == 0 {
                    run += 1;
                    continue;
                }
                while run >= 16 {
                    let (c, l) = ac_tab[0xF0];
                    bw.put(c, l);
                    run -= 16;
                }
                let (s, bits) = magnitude(zz[k]);
                let sym = (run as u8) << 4 | s;
                let (c, l) = ac_tab[sym as usize];
                bw.put(c, l);
                bw.put(bits, s);
                run = 0;
            }
            if run > 0 {
                let (c, l) = ac_tab[0x00]; // EOB
                bw.put(c, l);
            }
            bx += 8;
        }
        by += 8;
    }
    out.extend_from_slice(&bw.finish());
    // EOI
    out.extend_from_slice(&[0xFF, 0xD9]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 找标记（⚠️ 只在**段结构**里找，别去熵数据里瞎找 —— 那里面也有 0xFF 但后面被填充过 ✓）
    fn has_marker(j: &[u8], m: u8) -> bool {
        j.windows(2).any(|w| w[0] == 0xFF && w[1] == m)
    }

    #[test]
    fn 头尾和几个必需的段都在() {
        let y = vec![128u8; 16 * 16];
        let j = encode_gray(&y, 16, 16, 80);
        assert_eq!(&j[..2], &[0xFF, 0xD8], "开头必须是 SOI");
        assert_eq!(&j[j.len() - 2..], &[0xFF, 0xD9], "结尾必须是 EOI");
        for (m, what) in [
            (0xE0u8, "APP0/JFIF"),
            (0xDB, "DQT"),
            (0xC0, "SOF0"),
            (0xC4, "DHT"),
            (0xDA, "SOS"),
        ] {
            assert!(has_marker(&j, m), "少了 {what}（FF{m:02X}）");
        }
    }

    /// ⚠️ **熵数据里不许出现"没被填充的 0xFF"** —— 那是 JPEG 最容易写坏的地方
    #[test]
    fn 熵数据里的ff都要被填充() {
        // 造一张有强边缘的图（熵数据会很长，FF 容易出现）
        let mut y = vec![0u8; 64 * 64];
        for i in 0..y.len() {
            y[i] = ((i * 7) % 256) as u8;
        }
        let j = encode_gray(&y, 64, 64, 90);
        // 从 SOS 之后到 EOI 之前 = 熵数据（⚠️ 段头 2 + 长度 2 + 6 字节参数）
        let sos = j.windows(2).position(|w| w[0] == 0xFF && w[1] == 0xDA).unwrap();
        let data = &j[sos + 2 + 2 + 6..j.len() - 2];
        let mut i = 0;
        while i < data.len() {
            if data[i] == 0xFF {
                assert_eq!(data[i + 1], 0x00, "熵数据里有个没填充的 FF（位置 {i}）");
                i += 1;
            }
            i += 1;
        }
    }

    #[test]
    fn 纯色图会很小_而且块越少越小() {
        let a = encode_gray(&vec![100u8; 8 * 8], 8, 8, 75);
        let b = encode_gray(&vec![100u8; 64 * 64], 64, 64, 75);
        // 纯色的 AC 全 0 ⇒ 每块只有 DC 差分 + EOB ⇒ 大的那张主要多出 DC 的字节 ✓
        assert!(a.len() < 400, "8×8 纯色不该这么大：{}", a.len());
        assert!(b.len() > a.len(), "块多了当然更大");
        assert!(b.len() < 8 * 8 * 64 / 4, "纯色图压缩比不该这么差：{}", b.len());
    }

    #[test]
    fn 质量越低越小() {
        let mut y = vec![0u8; 64 * 64];
        for i in 0..y.len() {
            y[i] = ((i * 13 + (i / 64) * 29) % 256) as u8;
        }
        let hi = encode_gray(&y, 64, 64, 95);
        let lo = encode_gray(&y, 64, 64, 20);
        assert!(lo.len() < hi.len(), "低质量该更小：{} vs {}", lo.len(), hi.len());
    }

    /// ⚠️ 非 8 的倍数（边缘块要按边界像素补）—— ⛔ 不能 panic、不能越界
    #[test]
    fn 尺寸不是8的倍数也要能编() {
        let y = vec![200u8; 13 * 7];
        let j = encode_gray(&y, 13, 7, 75);
        assert_eq!(&j[..2], &[0xFF, 0xD8]);
        assert_eq!(&j[j.len() - 2..], &[0xFF, 0xD9]);
        // SOF0 里记的宽高该是**原尺寸**（不是补齐后的 ✓）
        let p = j.windows(2).position(|w| w[0] == 0xFF && w[1] == 0xC0).unwrap();
        assert_eq!(u16::from_be_bytes([j[p + 5], j[p + 6]]), 7, "高");
        assert_eq!(u16::from_be_bytes([j[p + 7], j[p + 8]]), 13, "宽");
    }
}
