//! 配置：常量 · 机器特有的值 · 版本戳
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

// ── 配置 ────────────────────────────────────────────────────────
pub(crate) const BIND: &str = "0.0.0.0:8080";
pub(crate) const AUTH_FILE: &str = "/etc/webd.auth"; // 一行：user:password
// ⭐ **内存里那份**（`/run/log/syslog`）—— 日志默认不写 SD 卡（低功耗 + SD 寿命）。
//    ⚠️ 路径**固定**：`log.storage` 那个开关只影响 journal 要不要【额外】落盘，
//       不影响这一份 → **关掉 SD 也能照常看日志** ✓
pub(crate) const SYSLOG: &str = "/run/log/syslog";
pub(crate) const LOG_LINES: usize = 200;
pub(crate) const REFRESH_SECS: u32 = 5;

/// ToF 守护（tofd）写的一行数据。⚠️ 格式见 board/tof/tofd.c —— 故意不用 JSON，
/// 因为 webd 零依赖，解析一行的 key=value 比引一个 JSON 库省事得多。
pub(crate) const TOF_FILE: &str = "/run/tofd/frame.txt";
/// 颜色标尺的上限（mm）。超出这个距离一律按最远配色 ——
/// ToF 量程虽然到 4 m，但 2 m 以外在室内已经很"远"了，再拉开只会让近处挤成一团。
pub(crate) const TOF_SCALE_MM: f64 = 2000.0;

/// 麦克风电平守护（audiod）写的一行数据。格式见 board/audio/audiod.sh。
pub(crate) const AUDIO_FILE: &str = "/run/audiod/level.txt";

/// ⭐ 录音/回放的**请求文件**（webd 写 → audiod 读）。
///
/// ⚠️ **webd 从这里开始会"写文件"了** —— 但它仍然**不碰设备、不起子进程**：
///    声卡归 audiod 独占，webd 只是把"我要录 5 秒"写成一个请求。
///    ⭐ 用 `ts` 当**请求号**：audiod 只处理没见过的 ts，
///      所以**谁都不用删这个文件**，也就不必给 audiod 写权限（权限模型一点没动）。
/// 🔁 MCU 类比：这就是个**命令寄存器**，audiod 在轮询它。
pub(crate) const AUDIO_REQ: &str = "/run/webd/audio-req";

/// audiod 写的"最近一次请求的状态"。格式见 board/audio/audiod.sh。
pub(crate) const AUDIO_STATUS_FILE: &str = "/run/audiod/audio-status.txt";

/// audiod 录下来的那一段。
pub(crate) const AUDIO_WAV: &str = "/run/audiod/last.wav";

/// 网页上那个按钮录多少秒。⚠️ 它同时也是**协议里的一个字段**（`secs=`），
/// 以后要做"3 秒 / 10 秒"只是改这里 + 多个按钮。
pub(crate) const REC_SECS: u32 = 5;

/// 摄像头：camd 抓的那一帧（原始 NV12）+ 一行状态。见 board/camera/camd.sh。
pub(crate) const CAM_FRAME: &str = "/run/camd/frame.nv12";
pub(crate) const CAM_STATUS_FILE: &str = "/run/camd/status.txt";
/// 和 webd 的请求文件同一个目录（webd 只写自己家）—— 见 AUDIO_REQ 的注释。
pub(crate) const CAM_REQ: &str = "/run/webd/cam-req";

/// ⭐ 判据阈值：Y 平面**空间方差**小于这个数，就认为"画面里没有结构"。
/// 一片死黑/死白的方差 ≈ 0；真实场景通常几百以上。
/// ⚠️ 它只能说明"没成一团死色"，**不能说明画面是对的** —— 所以图也要画出来给人看。

/// 机身 IMU —— 由 **robotd**（总线守护）写。格式见 `robot_device::imu::imu_line`。
///
/// ⭐ **为什么是"读文件"而不是 webd 自己去开 /dev/ttyS2**：
///    读它要先 `stty` 设 1 Mbps，那是"配设备"；而且**那条总线上还挂着舵机**，
///    要发动作指令就必须有人独占它。所以让 `robotd` 当那个人，webd 保持
///    **只读文件、不碰设备、不起子进程** —— 这条线没破。
///    🔁 2026-12-01 之前那个"那个人"是 `busd`（bash），换成 `robotd`（Rust）之后
///    **这条分工一个字都没变**，只有**目录名**跟着走了（`/run/busd` → `/run/robotd`）。
pub(crate) const BUS_IMU_FILE: &str = "/run/robotd/imu.txt";

/// ⭐ 舵机总线的**契约文件**（`robotd` 写的，内容是一整块描述好的面板）。
/// 判据和排版都在 `robot-device`（Rust，有测试），webd 这边**一行硬件知识都没有**。
pub(crate) const SERVO_PANEL_FILE: &str = "/run/robotd/servo-panel";
/// 电平条的刻度下限（dBFS）。比这更安静的就算 0%。
/// ⚠️ 用 dB 而不是线性 RMS —— 线性的表在安静环境下几乎是死的，看不出动静。
pub(crate) const AUDIO_FLOOR_DB: f64 = -60.0;

/// **这张卡是什么版本** —— 读构建时写进去的 `/etc/radxa-platform-release`。
///
/// ⭐ 它回答的是「**手里这张卡是哪次构建**」。🧪 这个需求是真吃过亏才有的：
///    烧出来的卡少了两个服务，而**老卡上完全看不出来** —— 只能拆开看。
///
/// 格式仿 `/etc/os-release`（`KEY="value"`），由 `tools/make-image.sh` 写。
/// ⚠️ 读不到就**什么都不显示**（`None`）—— **绝不编一个版本号出来**，
///    因为一个假版本号比没有版本号更坏（你会拿它当依据）。
pub(crate) fn card_version() -> Option<String> {
    let s = fs::read_to_string("/etc/radxa-platform-release").ok()?;
    parse_release(&s)
}

/// `/etc/radxa-platform-release` 的**解析**（纯函数 —— 好测）。
///
/// ⚠️ 判据在这儿而不是在文件读取那儿：**能脱机验的就别上板**。
///    ⚠️ 读不到 `VERSION`（或它是空的）→ `None`，**不编**。
pub(crate) fn parse_release(s: &str) -> Option<String> {
    let get = |k: &str| {
        let pfx = format!("{k}=\"");
        s.lines()
            .find_map(|l| l.strip_prefix(pfx.as_str()))
            .map(|v| v.trim_end_matches('"').to_string())
    };
    let ver = get("VERSION").filter(|v| !v.is_empty())?;
    let commit = get("BUILD_ID").unwrap_or_default();
    let dirty = get("BUILD_DIRTY").unwrap_or_default();
    Some(format!(
        "v{ver} · {commit}{}",
        if dirty == "yes" { "（脏）" } else { "" }
    ))
}

/// 读一条**机器特有的配置**。
///
/// ⭐ 值来自 `board/machine.conf` 的环境变量列 —— 构建/部署时写成 systemd drop-in
///    （`webd.service.d/machine.conf` 的 `Environment=`）。
///
/// ⚠️⚠️ **应用层不许写死硬件事实**（芯片型号、设备名、挂在哪条总线上）——
///    那些是**这台机器**的事，归**配置层**。🧪 `tools/check-layers.sh` 会抓。
///    要读就**在这儿读**；⚠️ 没配就**如实说"没配"**（`None`），
///    **别编一个默认值** —— 编默认值等于把那条事实又写回代码里了。
pub(crate) fn cfg(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|s| !s.trim().is_empty())
}

/// ⚠️ 这里原来有两个常量 `IMU_DEVICE_NAME = "bmi088-accel"` / `GYRO_DEVICE_NAME = "bmg160"`
///    —— **2026-12-01 删了**，因为它们是**芯片型号**，不该住在应用层
///    （🧪 `tools/check-layers.sh` 抓出来的越层：换个 IMU 就得改网页）。
///
/// ⭐ 现在改成**按 IIO 通道找**：`in_accel_*` 就是加速度计、`in_anglvel_*` 就是陀螺仪 ——
///    那是 **IIO 标准**，跟芯片型号无关，而且设备**自己就在声明它是什么**。
///    → 见 [`iio_find_in`]。芯片名不再由我们写死，而是**读它自报的 `name` 显示出来**。
///
/// ⭐ 另外：这个【不需要守护进程】—— IIO 把读数就放在 sysfs 里当普通文本文件，
///    直接读就行，不用像 ToF 那样单开一个进程去独占总线。
///    （原因：ToF 要灌固件、要先跑一段命令序列；加速度计只是几个寄存器，
///      内核驱动已经把它们映射成文件了。）
/// 重力加速度的公认值。⭐ 这是页面上的自检判据 —— 见 render_imu()。
pub(crate) const G_STANDARD: f64 = 9.80665;
/// ⭐ 陀螺仪的自检判据：**静止时角速度必须是 0**。
///    和加速度计那条一样，这是"**自然界有已知答案**"的一类判据 ——
///    不依赖任何参考实现：**拿稳板子不动，读数就该是 0**。
///    实测静止噪声约 0.3 °/s，所以 5 °/s 这个门槛留了十几倍余量。
pub(crate) const GYRO_REST_DPS: f64 = 5.0;
