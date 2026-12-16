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
/// ⭐ 「盯着看（租约）」的状态（camd 写的）—— ⚠️ **不是** CAM_STATUS_FILE：
///    那个是"**最近一次抓帧**"的寄存器，租约是**另一件事**（D-039）
pub(crate) const CAM_WATCH_FILE: &str = "/run/camd/watch.txt";
/// ⭐ 「人看」那条的成品：camd 每拍编出来的一张**灰度 JPEG**（1.1b）
pub(crate) const CAM_JPG: &str = "/run/camd/frame.jpg";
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

/// ⭐ **时序 trace 的三个路径**（第 2/3 步）—— 形状和 `AUDIO_REQ` 那套一样：
///    **webd 只写一个请求文件**（在它自己家 `/run/webd/`），
///    **robotd 独占设备、干活、写结果** ✓ 权限模型一点没动。
///    ⚠️ `trace-req` 里的 `ts` 当**请求号**，robotd 只处理没见过的 ⇒ **谁都不用删它** ✓
pub(crate) const TRACE_REQ: &str = "/run/webd/trace-req";
pub(crate) const TRACE_WORDS: &str = "/run/robotd/trace.words";
pub(crate) const TRACE_STATE: &str = "/run/robotd/trace.state";

/// ⭐ **一次 fetch 最多推多少字节** —— 和记录端的硬顶对上（`core::trace::MAX_RECORDS_HARD`
///    × 每条 12 字节 ≈ 24 MB）。⚠️ 超了**只推前这么多并如实报出来**，⛔ 不静默截断
pub(crate) const TRACE_FETCH_MAX: usize = 24 << 20;

/// ⭐ 推字流时**每帧装多少字节** —— 🧪 实测：一帧一条（12 B）只跑出 204 条/ms，
///    攒到 4 KB 能到 ~530 条/ms（**差的全是每帧开销**）。取 4 KB 是那个平衡点。
pub(crate) const TRACE_FRAME: usize = 4096;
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
    let ver = release_field(s, "VERSION").filter(|v| !v.is_empty())?;
    let commit = release_field(s, "BUILD_ID").unwrap_or_default();
    let dirty = release_field(s, "BUILD_DIRTY").unwrap_or_default();
    Some(format!(
        "v{ver} · {commit}{}",
        if dirty == "yes" { "（脏）" } else { "" }
    ))
}

/// 从 `/etc/radxa-platform-release` 里**取一个字段**（格式 `KEY="value"`）。
/// ⚠️ 取不到 → `None`（⛔ 不编默认值 —— 同 `parse_release` 那条）。
pub(crate) fn release_field(s: &str, k: &str) -> Option<String> {
    let pfx = format!("{k}=\"");
    s.lines()
        .find_map(|l| l.strip_prefix(pfx.as_str()))
        .map(|v| v.trim_end_matches('"').to_string())
}

/// ⭐ **这台机器（这个消费者）叫什么** —— 读 `/etc/radxa-platform-release` 的 `NAME`。
///
/// ⭐ 页面副标题（"硬件主控"）那一行就是它。**原先写死 `"Radxa Zero 3w"`** ✗ ——
///    消费者把这一套装到自己那台机器人上，页面上还写着别人的板名。
///    值来自 `board/machine.conf` 的 `machine.name` ⇒ **一处写、多处读** ✓
///    （[D-049]：出处是 `SuperDuck` 的回传单 §1.2；那条是"判据漏掉的那一处"）
/// ⚠️ 读不到 → `None` ⇒ **页面那一行不出现**（⛔ 不编一个名字出来 —— 同 `card_version` 那条）。
pub(crate) fn card_name() -> Option<String> {
    let s = fs::read_to_string("/etc/radxa-platform-release").ok()?;
    parse_release_name(&s)
}

/// `card_name` 的**解析**（纯函数 —— 好测，同 `parse_release` 那条"能脱机验的就别上板"）。
/// ⚠️ 空值（`NAME=""`）也算**没配** → `None`（⛔ 不显示一个空名字）。
pub(crate) fn parse_release_name(s: &str) -> Option<String> {
    release_field(s, "NAME").filter(|v| !v.trim().is_empty())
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

/// ⭐ **传输层清单**（同一套协议跑在哪些载体上）—— 用户 2026-12-04 要的那个"框架"。
///
/// ⚠️ 地址是**这台机器**的事实（板子的 WiFi IP / USB gadget IP）→ 从配置读
///    （`WEBD_LINKS`，写在 `board/machine.conf` 的 webd 那行）✓
/// ⛔ **没配就是空清单** —— 页面那栏整个不出现、`carrier` 如实报 `?`。
///    不编默认地址（编了就是"把这条事实又写回代码里"）。
///
/// ⭐ 一份清单两处用：`/ws-test` 让你**选链路** · `wsconn` 判**这条连接从哪进来**。
pub(crate) fn links() -> Vec<robot_core::links::Link> {
    cfg("WEBD_LINKS")
        .map(|s| robot_core::links::parse(&s))
        .unwrap_or_default()
}

/// ⭐ **宿主机上那个 trace 面板**的地址（`/trace` 那一页嵌的就是它）。
///
/// ⚠️ 面板**跑在你电脑上**（它要写你电脑的盘、要调你的 VS Code）—— ⛔ **不在板子上**。
///
/// ⭐⭐ **两个来源，运行时的优先**（2026-12-06 加的）：
///   ① **面板自己上报的**（`/run/webd/trace-url`，面板启动时写）← 优先
///   ② 配置里的 `WEBD_TRACE_URL`（`board/machine.conf` 的 webd 那行）← 退路
///   ⚠️ **为什么要运行时那份**：面板的地址是**宿主机 WSL 的 IP**，**重启电脑就可能变**
///      ⇒ 光靠配置的话，每次变都要改配置 + `make apply`（🧪 用户 2026-12-06：
///      "电脑重启后，时序面板确实连接不上了"）。让面板**自己在启动时报一次**，
///      地址就永远跟得上，配置里那份只当兜底 ✓
///   ⛔ **两个都没有就不显示那一项** —— 不放一个点了没用的框。
pub(crate) fn trace_url() -> Option<String> {
    const RUNTIME: &str = "/run/webd/trace-url";
    if let Ok(s) = fs::read_to_string(RUNTIME) {
        let s = s.trim().to_string();
        if !s.is_empty() {
            return Some(s);
        }
    }
    cfg("WEBD_TRACE_URL")
}

/// 这个地址是不是**面板自己上报**的（页面上如实标出来：一处的地址换了，另一处要能看出是哪个）
pub(crate) fn trace_url_is_runtime() -> bool {
    fs::read_to_string("/run/webd/trace-url")
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

// ── 两条"删掉了什么、搬到哪儿去了"（⚠️ 不是文档注释 —— 下面没有条目了）─────
//
// ⚠️ 这里原来有两个常量 `IMU_DEVICE_NAME = "bmi088-accel"` / `GYRO_DEVICE_NAME = "bmg160"`
//    —— **2026-12-01 删了**，因为它们是**芯片型号**，不该住在应用层
//    （🧪 `tools/check-layers.sh` 抓出来的越层：换个 IMU 就得改网页）。
// ⭐ 现在改成**按 IIO 通道找**：`in_accel_*` 就是加速度计、`in_anglvel_*` 就是陀螺仪 ——
//    那是 **IIO 标准**，跟芯片型号无关，而且设备**自己就在声明它是什么**。
//    芯片名不再由我们写死，而是**读它自报的 `name` 显示出来**（见 `sensors.rs`）。
// ⭐ 另外：IIO 这路【不需要守护进程】—— 读数就在 sysfs 里当普通文本文件，直接读就行，
//    不用像 ToF 那样单开一个进程去独占总线（ToF 要灌固件、要先跑一段命令序列）。
//
// ⚠️ 这里原来还有两个常量 `G_STANDARD = 9.80665` / `GYRO_REST_DPS = 5.0`
//    —— **2026-12-04 删了**：判据（连同这两个阈值）早就搬到 `core::judge` 了，
//    这一份**没人用**，只是留着。⛔ **同一个阈值有两份定义**正是最坏的那种
//    "两个地方都声称自己算数" —— 改一处不改另一处就是**悄悄漂移**
//    （同一天还删了 `render_log_fragment()` 和一个没人用的 import，一个道理）。
//    ⭐ 阈值现在只有一处：`core::judge::{G_STANDARD, GYRO_REST_DPS}`。
//    ⇒ 教训：**搬走一个判据时，把它的阈值一起搬走**（别只搬函数）。
