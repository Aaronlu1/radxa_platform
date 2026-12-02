//! 读传感器：ToF · 麦克风电平 · 两个 IMU（都是读文件 / 读 sysfs）
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

// ── ToF（8×8 距离矩阵）──────────────────────────────────────────
/// 一帧 ToF 数据。由 board/tof/tofd.c 写进 TOF_FILE。
pub(crate) struct TofFrame {
    pub(crate) ts_ms: i64,
    pub(crate) valid: usize,
    pub(crate) min_mm: i32,
    pub(crate) max_mm: i32,
    pub(crate) avg_mm: i32,
    pub(crate) dist: Vec<i32>,   // 64 个
    pub(crate) status: Vec<u8>,  // 64 个
}

/// 解析 tofd 写的那一行。格式：
///   ts=... valid=... min=... max=... avg=... d=1,2,...(64) s=5,5,...(64)
/// 或者出错时： ts=... error=<原因>
pub(crate) enum TofState {
    Ok(TofFrame),
    Err(String),
    Missing,
}

pub(crate) fn tof_read() -> TofState {
    match fs::read_to_string(TOF_FILE) {
        Ok(raw) => tof_parse(raw.lines().next().unwrap_or("")),
        Err(_) => TofState::Missing,
    }
}

/// ⭐ 解析单独抽出来，是为了能【在宿主机上测】——
///    "读文件"这部分没法测，但"解析"是纯函数，一条 cargo test 就够。
///    （这是这个项目反复吃到教训才立的规矩：能离线验的，别上板。）
pub(crate) fn tof_parse(line: &str) -> TofState {
    let line = line.trim();
    if line.is_empty() {
        return TofState::Missing;
    }

    let mut f = TofFrame {
        ts_ms: 0,
        valid: 0,
        min_mm: 0,
        max_mm: 0,
        avg_mm: 0,
        dist: Vec::new(),
        status: Vec::new(),
    };
    let mut err: Option<String> = None;

    for tok in line.split_whitespace() {
        let (k, v) = match tok.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        match k {
            "ts" => f.ts_ms = v.parse().unwrap_or(0),
            "valid" => f.valid = v.parse().unwrap_or(0),
            "min" => f.min_mm = v.parse().unwrap_or(0),
            "max" => f.max_mm = v.parse().unwrap_or(0),
            "avg" => f.avg_mm = v.parse().unwrap_or(0),
            "error" => err = Some(v.to_string()),
            "d" => f.dist = v.split(',').filter_map(|x| x.parse().ok()).collect(),
            "s" => f.status = v.split(',').filter_map(|x| x.parse().ok()).collect(),
            _ => {}
        }
    }

    if let Some(e) = err {
        return TofState::Err(e);
    }
    // 64 格是 VL53L5CX 的 8×8 定值；对不上就说明文件坏了
    if f.dist.len() != 64 || f.status.len() != 64 {
        return TofState::Err(format!("数据不完整（{} 格）", f.dist.len()));
    }
    TofState::Ok(f)
}



/// 距离 → 颜色。
///
/// ⭐ 按可视化规范：**顺序型编码 = 单色由浅到深，不能用彩虹**。
///    这里用蓝色顺序梯度，并且**近处亮、远处暗**（深色界面上"墨多"= 亮）。
///    ⚠️ 最暗的一步不低于 step 600（#1757ac）—— 再深就和 #191919 的底色分不开了。
pub(crate) fn tof_color(mm: i32) -> &'static str {
    // 蓝梯度（来自调色板的顺序梯度，深色面可用的那一段）
    const RAMP: [&str; 6] = [
        "#84b9f3", // step 250 —— 最近
        "#6aabf1", // 300
        "#519ced", // 350
        "#338ced", // 400
        "#2370cd", // 500
        "#1757ac", // 600 —— 最远（下限，不能再深）
    ];
    // ⚠️ 这里【不特判 0/负数】—— 那属于"没数据"的情形，
    //    而调用方已经用 .cell.none 处理掉了，根本不会走到这。
    //    走到这里就是"有距离"，0 表示贴着传感器 = 最近 = 最亮。
    //    （我最初把 0 特判成了最远色，是【测试】把它揪出来的。）
    let t = (mm as f64 / TOF_SCALE_MM).clamp(0.0, 1.0);
    let i = (t * (RAMP.len() - 1) as f64).round() as usize;
    RAMP[i.min(RAMP.len() - 1)]
}

// ── 麦克风电平 ─────────────────────────────────────────────────
pub(crate) struct AudioLevel {
    pub(crate) ts_ms: i64,
    pub(crate) peak: i32,
    pub(crate) rms: f64,
    pub(crate) dbfs: f64,
    pub(crate) n: i64,
}

/// 解析 audiod 写的那一行：
///   ts=... peak=... rms=... dbfs=... n=...
pub(crate) fn audio_parse(line: &str) -> Option<AudioLevel> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut a = AudioLevel { ts_ms: 0, peak: 0, rms: 0.0, dbfs: -99.0, n: 0 };
    for tok in line.split_whitespace() {
        let (k, v) = match tok.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        match k {
            "ts" => a.ts_ms = v.parse().unwrap_or(0),
            "peak" => a.peak = v.parse().unwrap_or(0),
            "rms" => a.rms = v.parse().unwrap_or(0.0),
            "dbfs" => a.dbfs = v.parse().unwrap_or(-99.0),
            "n" => a.n = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    if a.n <= 0 {
        return None;
    }
    Some(a)
}

pub(crate) fn audio_read() -> Option<AudioLevel> {
    fs::read_to_string(AUDIO_FILE)
        .ok()
        .and_then(|raw| audio_parse(raw.lines().next().unwrap_or("")))
}

/// dBFS → 电平条宽度（%）。0 dBFS = 满，-60 dBFS = 空。
pub(crate) fn audio_bar_pct(dbfs: f64) -> f64 {
    ((dbfs - AUDIO_FLOOR_DB) / (0.0 - AUDIO_FLOOR_DB) * 100.0).clamp(0.0, 100.0)
}

// ── 麦克风：录音 / 回放 ─────────────────────────────────────────
/// audiod 写的"最近一次请求"的状态。
#[derive(Default)]
pub(crate) struct AudioCmdStatus {
    pub(crate) ts_ms: i64,
    pub(crate) state: String,
    pub(crate) cmd: String,
    pub(crate) secs: u32,
    pub(crate) ok: Option<bool>,
    pub(crate) bytes: u64,
    pub(crate) error: String,
}

/// 解析 audiod 写的那一行：`ts=… state=idle cmd=rec ok=1 secs=5 bytes=320044`
pub(crate) fn audio_status_parse(line: &str) -> Option<AudioCmdStatus> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut s = AudioCmdStatus::default();
    for tok in line.split_whitespace() {
        let (k, v) = match tok.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        match k {
            "ts" => s.ts_ms = v.parse().unwrap_or(0),
            "state" => s.state = v.to_string(),
            "cmd" => s.cmd = v.to_string(),
            "secs" => s.secs = v.parse().unwrap_or(0),
            "ok" => s.ok = Some(v == "1"),
            "bytes" => s.bytes = v.parse().unwrap_or(0),
            "error" => s.error = v.to_string(),
            _ => {}
        }
    }
    if s.state.is_empty() {
        return None;
    }
    Some(s)
}

/// 请求行的格式。⭐ 纯函数，好测 —— 它同时也是**给 audiod 的协议**。
pub(crate) fn request_line(cmd: &str, ts_ms: i64) -> String {
    if cmd == "rec" {
        format!("ts={ts_ms} cmd=rec secs={REC_SECS}")
    } else {
        format!("ts={ts_ms} cmd={cmd}")
    }
}

/// 把请求写进"命令寄存器"。
/// ⚠️ **原子**（先写临时文件再 rename）：audiod 每 0.25 秒在读这个文件，
///    不能让它读到写了一半的行。
pub(crate) fn write_request(line: &str) -> std::io::Result<()> {
    write_request_to(AUDIO_REQ, line)
}

/// 同上，指定"命令寄存器"是哪一个 —— 现在有两个：音频、摄像头。
pub(crate) fn write_request_to(path: &str, line: &str) -> std::io::Result<()> {
    let tmp = format!("{path}.tmp");
    fs::write(&tmp, format!("{line}\n"))?;
    fs::rename(&tmp, path)
}

// ── IMU（BMI088 加速度计）─────────────────────────────────────

/// 在某个目录里按**名字**找一个 IIO 设备，顺便把它那个量程文件读出来。
/// ⭐ 不能写死 `iio:deviceN` —— 编号取决于内核枚举顺序，会变。
///   （板上现在是 `device1`=加速度计、`device2`=陀螺仪，但**换个内核就可能对调**。）
///
/// ⚠️⚠️ **踩过的坑：循环里【不能】用 `?`。**
///    第一版写的是 `fs::read_to_string(p.join("name")).ok()?` ——
///    那个 `?` 的意思是"**这个条目读不到就整个放弃搜索**"。
///    而 /sys/bus/iio/devices/ 里有个 `iio_sysfs_trigger`，**它没有 name 文件**。
///    于是：读到它 → 失败 → 直接 return None → **永远走不到后面那个真设备**。
///    症状是页面写"没找到加速度计"，而板上 `ls /sys/bus/iio/devices/` 明明有。
///    ⭐ 而且 readdir 顺序不保证 —— 这类 bug 会**时好时坏**。
///
///    → **"找一个东西"的模式：坏条目要 `continue`，不是 `?`。**
/// 在 IIO 目录族里找**具备某个通道**的那个设备。
///
/// ⭐⭐ **按【通道】找，不按【设备名】找。**
///    IIO 是**标准接口**：加速度计一定有 `in_accel_*`，陀螺仪一定有 `in_anglvel_*` ——
///    **这等于设备自己声明了它是什么**，跟它是哪颗芯片无关。
///    ⚠️ 而按名字找（`name == "bmi088-accel"`）就是**把芯片型号写进应用层** ——
///      换个 IMU 就得改网页。🧪 这正是 `tools/check-layers.sh` 抓出来的越层。
///
/// 返回 `(设备目录, 量程, 它自报的名字)`。
/// ⭐ 名字是**返回去给人看的**，不是拿来当判据的 ——
///    页面于是显示「它到底是谁」，而不是「我们以为它是谁」。
pub(crate) fn iio_find_in(base: &str, scale_file: &str) -> Option<(String, f64, String)> {
    for entry in fs::read_dir(base).ok()? {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue, // 坏条目跳过，不放弃
        };
        let p = entry.path();
        // ⭐ 这一个判据就够了：**具备这个通道 = 它就是这类设备**
        //    （顺带把 `iio_sysfs_trigger` 那种没有通道的条目自然排除了）
        if !p.join(scale_file).exists() {
            continue;
        }
        let name = fs::read_to_string(p.join("name"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let scale = fs::read_to_string(p.join(scale_file))
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(1.0);
        return Some((p.to_string_lossy().into_owned(), scale, name));
    }
    None
}

pub(crate) fn imu_find_in(base: &str) -> Option<(String, f64, String)> {
    // 加速度计的量程文件是 in_accel_scale
    iio_find_in(base, "in_accel_scale")
}

pub(crate) fn gyro_find_in(base: &str) -> Option<(String, f64, String)> {
    // ⚠️ 陀螺仪的量程文件是 **in_anglvel_scale** —— 不是 in_accel_scale。
    //    两个设备在同一个目录族里，**传错文件名会静默退化成 scale=1.0**（见 iio_find_in 的兜底），
    //    页面上就会显示一个"看起来有数、其实差 4000 倍"的读数。
    iio_find_in(base, "in_anglvel_scale")
}

pub(crate) fn imu_find() -> Option<(String, f64, String)> {
    imu_find_in("/sys/bus/iio/devices")
}

pub(crate) fn gyro_find() -> Option<(String, f64, String)> {
    gyro_find_in("/sys/bus/iio/devices")
}

pub(crate) fn imu_read() -> Option<ImuReading> {
    let (dir, scale, _who) = imu_find()?;
    let get = |f: &str| -> Option<f64> {
        fs::read_to_string(format!("{dir}/{f}")).ok()?.trim().parse::<f64>().ok()
    };
    Some(ImuReading {
        accel: [
            get("in_accel_x_raw")? * scale,
            get("in_accel_y_raw")? * scale,
            get("in_accel_z_raw")? * scale,
        ],
        ..Default::default()
    })
}

// ── IMU（BMI088 陀螺仪 / bmg160）──────────────────────────────
/// 一个角速度读数（存的是 **rad/s**，SI 单位）。
pub(crate) struct GyroReading {
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) z: f64,
}

impl GyroReading {
    /// 合角速度（rad/s）。静止时**必须**是 0 —— 这就是它的自检判据。
    pub(crate) fn magnitude(&self) -> f64 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
    /// 换成度/秒。⚠️ 页面上显示用这个 —— rad/s 的静止噪声是 0.00x，
    /// 读起来全是 0，看不出"到底动没动"；度/秒是同一个物理量的另一个单位，直观得多。
    pub(crate) fn dps(&self) -> (f64, f64, f64) {
        const R2D: f64 = 180.0 / std::f64::consts::PI;
        (self.x * R2D, self.y * R2D, self.z * R2D)
    }
}



pub(crate) fn gyro_read() -> Option<GyroReading> {
    let (dir, scale, _who) = gyro_find()?;
    let get = |f: &str| -> Option<f64> {
        fs::read_to_string(format!("{dir}/{f}")).ok()?.trim().parse::<f64>().ok()
    };
    Some(GyroReading {
        x: get("in_anglvel_x_raw")? * scale,
        y: get("in_anglvel_y_raw")? * scale,
        z: get("in_anglvel_z_raw")? * scale,
    })
}
