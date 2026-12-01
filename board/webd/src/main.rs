// webd —— 板上的网页控制台：登录 + 看日志
//
// 设计取舍（v1）：
//   · **零外部依赖** —— 只用 std。所以 HTTP、Base64 都要自己写一点点。
//     好处：不需要 sysroot 里那些额外库，"交叉编译 → 部署"这条链最干净。
//   · **HTTP Basic 认证** —— 浏览器原生弹登录框，不用自己搞 session。
//     ⚠️ 明文（只 base64），**只在可信局域网里用**。要上公网必须先套 TLS。
//   · 页面颜色取自数据可视化参考调色板；⚠️ **状态不靠颜色单独表意** ——
//     每个状态都带图标 + 文字（色盲/打印也读得出来）。

use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;

// ── 配置 ────────────────────────────────────────────────────────
const BIND: &str = "0.0.0.0:8080";
const AUTH_FILE: &str = "/etc/webd.auth"; // 一行：user:password
const SYSLOG: &str = "/var/log/syslog";
const LOG_LINES: usize = 200;
const REFRESH_SECS: u32 = 5;

/// ToF 守护（tofd）写的一行数据。⚠️ 格式见 board/tof/tofd.c —— 故意不用 JSON，
/// 因为 webd 零依赖，解析一行的 key=value 比引一个 JSON 库省事得多。
const TOF_FILE: &str = "/run/tofd/frame.txt";
/// 颜色标尺的上限（mm）。超出这个距离一律按最远配色 ——
/// ToF 量程虽然到 4 m，但 2 m 以外在室内已经很"远"了，再拉开只会让近处挤成一团。
const TOF_SCALE_MM: f64 = 2000.0;

/// 麦克风电平守护（audiod）写的一行数据。格式见 board/audio/audiod.sh。
const AUDIO_FILE: &str = "/run/audiod/level.txt";

/// ⭐ 录音/回放的**请求文件**（webd 写 → audiod 读）。
///
/// ⚠️ **webd 从这里开始会"写文件"了** —— 但它仍然**不碰设备、不起子进程**：
///    声卡归 audiod 独占，webd 只是把"我要录 5 秒"写成一个请求。
///    ⭐ 用 `ts` 当**请求号**：audiod 只处理没见过的 ts，
///      所以**谁都不用删这个文件**，也就不必给 audiod 写权限（权限模型一点没动）。
/// 🔁 MCU 类比：这就是个**命令寄存器**，audiod 在轮询它。
const AUDIO_REQ: &str = "/run/webd/audio-req";

/// audiod 写的"最近一次请求的状态"。格式见 board/audio/audiod.sh。
const AUDIO_STATUS_FILE: &str = "/run/audiod/audio-status.txt";

/// audiod 录下来的那一段。
const AUDIO_WAV: &str = "/run/audiod/last.wav";

/// 网页上那个按钮录多少秒。⚠️ 它同时也是**协议里的一个字段**（`secs=`），
/// 以后要做"3 秒 / 10 秒"只是改这里 + 多个按钮。
const REC_SECS: u32 = 5;

/// 摄像头：camd 抓的那一帧（原始 NV12）+ 一行状态。见 board/camd/camd.sh。
const CAM_FRAME: &str = "/run/camd/frame.nv12";
const CAM_STATUS_FILE: &str = "/run/camd/status.txt";
/// 和 webd 的请求文件同一个目录（webd 只写自己家）—— 见 AUDIO_REQ 的注释。
const CAM_REQ: &str = "/run/webd/cam-req";

/// ⭐ 判据阈值：Y 平面**空间方差**小于这个数，就认为"画面里没有结构"。
/// 一片死黑/死白的方差 ≈ 0；真实场景通常几百以上。
/// ⚠️ 它只能说明"没成一团死色"，**不能说明画面是对的** —— 所以图也要画出来给人看。
const CAM_FLAT_VAR: f64 = 25.0;

/// 机身 IMU —— 由 **busd**（舵机/IMU 总线守护）写。格式见 board/busd/busd.sh。
///
/// ⭐ **为什么是"读文件"而不是 webd 自己去开 /dev/ttyS2**：
///    读它要先 `stty` 设 1 Mbps，那是"配设备"；而且**那条总线上还挂着 15 个舵机**，
///    以后发动作指令必须有人独占它。所以让 busd 当那个人，webd 保持
///    **只读文件、不碰设备、不起子进程** —— 这条线没破。
const BUS_IMU_FILE: &str = "/run/busd/imu.txt";

/// ⭐ 舵机总线的**契约文件**（busd 写的，内容是 `servoprobe panel` 的输出）。
/// 它和上面那些"原始数据文件"不是一回事：**它已经是一块描述好的面板了** ——
/// 判据在 `servoprobe`（Rust，有测试），webd 这边**一行硬件知识都没有**。
const SERVO_PANEL_FILE: &str = "/run/busd/servo-panel";
/// 电平条的刻度下限（dBFS）。比这更安静的就算 0%。
/// ⚠️ 用 dB 而不是线性 RMS —— 线性的表在安静环境下几乎是死的，看不出动静。
const AUDIO_FLOOR_DB: f64 = -60.0;

/// IMU（BMI088 加速度计）在 IIO 里的设备名。
///
/// ⭐ 这个【不需要守护进程】—— IIO 把读数就放在 sysfs 里当普通文本文件，
///    直接读就行，不用像 ToF 那样单开一个进程去独占总线。
///    （原因：ToF 要灌固件、要先跑一段命令序列；加速度计只是几个寄存器，
///      内核驱动已经把它们映射成文件了。）
const IMU_DEVICE_NAME: &str = "bmi088-accel";
/// 陀螺仪那一半。⚠️ **名字不是 bmi088-gyro** —— BMI088 是【一颗封装里两颗芯】，
/// 而它的陀螺仪和 Bosch 上一代 **BMG160 寄存器兼容**（chip id 都是 `0x0F`），
/// 所以板上是**复用现成的 `bmg160` 驱动**认它，IIO 里的名字就叫 `bmg160`。
const GYRO_DEVICE_NAME: &str = "bmg160";
/// 重力加速度的公认值。⭐ 这是页面上的自检判据 —— 见 render_imu()。
const G_STANDARD: f64 = 9.80665;
/// ⭐ 陀螺仪的自检判据：**静止时角速度必须是 0**。
///    和加速度计那条一样，这是"**自然界有已知答案**"的一类判据 ——
///    不依赖任何参考实现：**拿稳板子不动，读数就该是 0**。
///    实测静止噪声约 0.3 °/s，所以 5 °/s 这个门槛留了十几倍余量。
const GYRO_REST_DPS: f64 = 5.0;

fn main() {
    let listener = match TcpListener::bind(BIND) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("webd: 绑不上 {BIND}: {e}");
            std::process::exit(1);
        }
    };
    println!("webd 起来了，听 {BIND}");

    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                // 每个连接一个线程。够用了 —— 这是局域网里的单人面板。
                thread::spawn(move || {
                    let _ = handle(s);
                });
            }
            Err(e) => eprintln!("webd: accept 出错: {e}"),
        }
    }
}

fn handle(mut s: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(s.try_clone()?);

    // ── 请求行 ──
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        return Ok(());
    }
    // ⭐ 请求行里是**整个 target**（含 `?g=hat` 这种查询串）—— 要拆开：
    //   路径用来路由，查询串里带的是"调试模式选中的子菜单"。
    let target = line.split_whitespace().nth(1).unwrap_or("/").to_string();
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target, String::new()),
    };
    let group = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("g="))
        .map(Group::from_key)
        .unwrap_or(Group::Soc);

    // ── 头 ──
    let mut auth_header = String::new();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h)? == 0 {
            break;
        }
        if h == "\r\n" || h == "\n" {
            break;
        }
        // ⚠️ 踩过的坑：这里**不能把整行转小写再匹配** ——
        //    Basic 后面的 base64 是【大小写敏感】的，一转就全毁了。
        //    只把【头名】做大小写无关比较，值原样保留。
        if let Some((name, value)) = h.split_once(':') {
            if name.eq_ignore_ascii_case("authorization") {
                auth_header = value.trim().to_string();
            }
        }
    }

    // ── 路由 ──
    // /health 不鉴权 —— 监控要用（而它只说"活着"，不吐信息）
    if path == "/health" {
        return respond(&mut s, 200, "text/plain; charset=utf-8", "ok\n");
    }

    if !check_auth(&auth_header) {
        let _ = write!(
            s,
            "HTTP/1.1 401 Unauthorized\r\n\
             WWW-Authenticate: Basic realm=\"webd\", charset=\"UTF-8\"\r\n\
             Content-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return Ok(());
    }

    match path.as_str() {
        // ⭐ 两个视图是**两个路由**（不是 query 参数）：可收藏、无 JS 也能切换。
        //    工作模式在 `/`（平时就看这个），调试模式在 `/debug`。
        "/" => {
            let body = render_work();
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        "/debug" => {
            let body = render_debug(group);
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        // ── 局部刷新用的两个"片段"接口 ──
        // ⭐⭐ 为什么是 **HTML 片段**而不是 JSON：
        //    渲染逻辑已经在服务端了（Panel → HTML）。返回片段 = **同一份渲染代码**，
        //    浏览器那边只要 `innerHTML = 返回值`，**不用在手写 JSON 解析 + 客户端模板**，
        //    也不会出现"服务端渲染的和 JS 渲染的对不上"这种漂移。
        //    （而且 webd 零依赖：手写 JSON 还得自己做转义，容易出洞。）
        "/api/work" => {
            let body = render_work_rows();
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        "/api/debug" => {
            let body = render_debug_cards(group);
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        "/log" => {
            let body = render_log_fragment();
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        // ── 麦克风的两个"动作" ──
        // ⚠️ 它们**故意不在首页上直接触发**：首页每 5 秒自动刷新，
        //    直接在首页上放个动作链接，会**每 5 秒重复录一次**。
        //    所以是"点一下 → 换个页面 → 干完自动跳回来"。
        "/rec" => action_rec(&mut s),
        "/play" => action_play(&mut s),
        "/rec.wav" => serve_wav(&mut s),
        // ── 摄像头 ──
        "/cam" => action_cam(&mut s),
        "/cam.bmp" => serve_cam_bmp(&mut s),
        _ => respond(&mut s, 404, "text/plain; charset=utf-8", "not found\n"),
    }
}

fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &str) -> std::io::Result<()> {
    respond_bytes(s, code, ctype, body.as_bytes())
}

/// 回一段**二进制**（WAV 用）。和 respond 的区别只有一处：长度算的是**字节**不是字符。
fn respond_bytes(s: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    respond_bytes_ttl(s, code, ctype, body, 0)
}

/// 同上，但可以给一个缓存时间。
/// ⭐ **摄像头那帧需要它**：URL 里带着 `?t=<毫秒>`，同一帧的内容**永远不会变** ——
///    所以让它缓存住，否则每次刷新都要重传 300 KB。
///    ⚠️ 别的接口一律 `no-store`（那些是"当前状态"，缓存了就成假的了）。
fn respond_bytes_ttl(
    s: &mut TcpStream,
    code: u16,
    ctype: &str,
    body: &[u8],
    ttl_secs: u32,
) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        404 => "Not Found",
        _ => "OK",
    };
    let cache = if ttl_secs == 0 {
        "no-store".to_string()
    } else {
        format!("max-age={ttl_secs}")
    };
    write!(
        s,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
         Cache-Control: {cache}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    s.write_all(body)?;
    s.flush()
}

// ── 认证 ────────────────────────────────────────────────────────
fn check_auth(header: &str) -> bool {
    // 形如 "basic dXNlcjpwYXNz"
    let b64 = match header.split_whitespace().nth(1) {
        Some(v) => v,
        None => return false,
    };
    let raw = match b64_decode(b64) {
        Some(v) => v,
        None => return false,
    };
    let got = match String::from_utf8(raw) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let want = match fs::read_to_string(AUTH_FILE) {
        Ok(v) => v.trim().to_string(),
        Err(_) => return false, // 没配凭据 = 一律拒绝（fail closed）
    };
    // ⚠️ 定长比较省了；局域网单人面板，不做时序攻击防护
    got == want
}

/// 极简 base64 解码（std 里没有）。够用就行。
///
/// ⚠️ **踩过的坑**：`buf` 必须【每次取完字节就掩掉已消费的位】。
///    不掩的话 `buf <<= 6` 累积几轮就溢出 u32 ——
///    release 构建下溢出是【静默回绕】（不 panic），解出来的字节全错。
///    表现是"正确密码也 401"，很难看出是解码器的锅。
fn b64_decode(s: &str) -> Option<Vec<u8>> {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0u32;
    for c in s.bytes() {
        if c == b'=' || c == b'\n' || c == b'\r' {
            continue;
        }
        let v = T.iter().position(|&x| x == c)? as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1u32 << bits) - 1; // ← 关键：只留下还没用的位
        }
    }
    Some(out)
}

// ── 系统信息（全走 /proc 和 /sys，不起子进程）────────────────────
fn read_trim(p: &str) -> String {
    fs::read_to_string(p)
        .map(|v| v.trim().to_string())
        .unwrap_or_else(|_| "—".into())
}

fn uptime_human() -> String {
    let raw = read_trim("/proc/uptime");
    let secs = raw
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{d} 天 {h} 时")
    } else if h > 0 {
        format!("{h} 时 {m} 分")
    } else {
        format!("{m} 分")
    }
}

fn mem_human() -> String {
    let s = fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let get = |k: &str| -> u64 {
        s.lines()
            .find(|l| l.starts_with(k))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    };
    let total = get("MemTotal:");
    let avail = get("MemAvailable:");
    let pct = if total > 0 {
        (total - avail) * 100 / total
    } else {
        0
    };
    format!("{:.1}/{:.1} GiB", (total - avail) as f64 / 1048576.0, total as f64 / 1048576.0)
        .to_string()
        + &format!(" ({pct}%)")
}

fn temp_c() -> Option<f64> {
    let raw = read_trim("/sys/class/thermal/thermal_zone0/temp");
    raw.parse::<f64>().ok().map(|v| v / 1000.0)
}

// ── 日志尾巴 ────────────────────────────────────────────────────
fn tail(path: &str, n: usize) -> String {
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return format!("（打不开 {path}：{e}）"),
    };
    // ⚠️ 从尾部读，别整个读进来 —— /var/log 挂在 zram 上，可能有几十 MB
    let size = f.metadata().map(|m| m.len()).unwrap_or(0);
    let want = 256 * 1024u64;
    let start = size.saturating_sub(want);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return "（定位失败）".into();
    }
    let mut buf = Vec::new();
    if f.read_to_end(&mut buf).is_err() {
        return "（读取失败）".into();
    }
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    // 从尾部取 n 行；如果是从半截开始的，丢掉第一行（可能是断的）
    let skip = if start > 0 { 1 } else { 0 };
    let body = lines[skip.min(lines.len())..].to_vec();
    let take = body.len().saturating_sub(n);
    body[take..].join("\n")
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

// ── ToF（8×8 距离矩阵）──────────────────────────────────────────
/// 一帧 ToF 数据。由 board/tof/tofd.c 写进 TOF_FILE。
struct TofFrame {
    ts_ms: i64,
    valid: usize,
    min_mm: i32,
    max_mm: i32,
    avg_mm: i32,
    dist: Vec<i32>,   // 64 个
    status: Vec<u8>,  // 64 个
}

/// 解析 tofd 写的那一行。格式：
///   ts=... valid=... min=... max=... avg=... d=1,2,...(64) s=5,5,...(64)
/// 或者出错时： ts=... error=<原因>
enum TofState {
    Ok(TofFrame),
    Err(String),
    Missing,
}

fn tof_read() -> TofState {
    match fs::read_to_string(TOF_FILE) {
        Ok(raw) => tof_parse(raw.lines().next().unwrap_or("")),
        Err(_) => TofState::Missing,
    }
}

/// ⭐ 解析单独抽出来，是为了能【在宿主机上测】——
///    "读文件"这部分没法测，但"解析"是纯函数，一条 cargo test 就够。
///    （这是这个项目反复吃到教训才立的规矩：能离线验的，别上板。）
fn tof_parse(line: &str) -> TofState {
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

/// 单元格是否"有有效读数"
fn tof_cell_valid(status: u8) -> bool {
    status != 255 && status != 0
}

/// 距离 → 颜色。
///
/// ⭐ 按可视化规范：**顺序型编码 = 单色由浅到深，不能用彩虹**。
///    这里用蓝色顺序梯度，并且**近处亮、远处暗**（深色界面上"墨多"= 亮）。
///    ⚠️ 最暗的一步不低于 step 600（#1757ac）—— 再深就和 #191919 的底色分不开了。
fn tof_color(mm: i32) -> &'static str {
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
struct AudioLevel {
    ts_ms: i64,
    peak: i32,
    rms: f64,
    dbfs: f64,
    n: i64,
}

/// 解析 audiod 写的那一行：
///   ts=... peak=... rms=... dbfs=... n=...
fn audio_parse(line: &str) -> Option<AudioLevel> {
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

fn audio_read() -> Option<AudioLevel> {
    fs::read_to_string(AUDIO_FILE)
        .ok()
        .and_then(|raw| audio_parse(raw.lines().next().unwrap_or("")))
}

/// dBFS → 电平条宽度（%）。0 dBFS = 满，-60 dBFS = 空。
fn audio_bar_pct(dbfs: f64) -> f64 {
    ((dbfs - AUDIO_FLOOR_DB) / (0.0 - AUDIO_FLOOR_DB) * 100.0).clamp(0.0, 100.0)
}

// ── 麦克风：录音 / 回放 ─────────────────────────────────────────
/// audiod 写的"最近一次请求"的状态。
#[derive(Default)]
struct AudioCmdStatus {
    ts_ms: i64,
    state: String,
    cmd: String,
    secs: u32,
    ok: Option<bool>,
    bytes: u64,
    error: String,
}

/// 解析 audiod 写的那一行：`ts=… state=idle cmd=rec ok=1 secs=5 bytes=320044`
fn audio_status_parse(line: &str) -> Option<AudioCmdStatus> {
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
fn request_line(cmd: &str, ts_ms: i64) -> String {
    if cmd == "rec" {
        format!("ts={ts_ms} cmd=rec secs={REC_SECS}")
    } else {
        format!("ts={ts_ms} cmd={cmd}")
    }
}

/// 把请求写进"命令寄存器"。
/// ⚠️ **原子**（先写临时文件再 rename）：audiod 每 0.25 秒在读这个文件，
///    不能让它读到写了一半的行。
fn write_request(line: &str) -> std::io::Result<()> {
    write_request_to(AUDIO_REQ, line)
}

/// 同上，指定"命令寄存器"是哪一个 —— 现在有两个：音频、摄像头。
fn write_request_to(path: &str, line: &str) -> std::io::Result<()> {
    let tmp = format!("{path}.tmp");
    fs::write(&tmp, format!("{line}\n"))?;
    fs::rename(&tmp, path)
}

/// 动作页：干完自动跳回首页。
///
/// ⭐ 为什么要单独一页：首页每 5 秒自动刷新 —— 动作要是挂在首页上，
///    就会被**每 5 秒重复触发一次**。这样"点一次 = 做一次"。
fn render_action(title: &str, note: &str, wait: u64) -> String {
    format!(
        r#"<!doctype html>
<html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="refresh" content="{wait}; url=/">
<title>{title}</title>
<style>
  body {{ margin:0; background:#0b0b0b; color:#efefef;
         font:14px/1.65 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace; }}
  .wrap {{ max-width:620px; margin:0 auto; padding:34px 18px; }}
  h1 {{ font-size:17px; margin:0 0 12px; }}
  p {{ color:#9c9c9c; }} code {{ color:#efefef; }}
  a {{ color:#84b9f3; }}
</style></head><body><div class="wrap">
<h1>{title}</h1><p>{note}</p>
<p><a href="/">← 回状态页</a>（{wait} 秒后自动回去）</p>
</div></body></html>"#
    )
}

fn do_action(s: &mut TcpStream, cmd: &str, title: &str, note_ok: &str, wait: u64) -> std::io::Result<()> {
    let body = match write_request(&request_line(cmd, now_ms())) {
        Ok(()) => render_action(title, note_ok, wait),
        Err(e) => render_action(
            "⚠️ 请求没发出去",
            &format!(
                "写不了 <code>{AUDIO_REQ}</code>：{}<br>\
                 ⚠️ webd 的 unit 里有 <code>RuntimeDirectory=webd</code> 吗？\
                 （没有的话它没权限在自己的 /run 目录里建文件）",
                html_escape(&e.to_string())
            ),
            8,
        ),
    };
    respond(s, 200, "text/html; charset=utf-8", &body)
}

fn action_rec(s: &mut TcpStream) -> std::io::Result<()> {
    do_action(
        s,
        "rec",
        "🎙 正在录音…",
        &format!(
            "录 <b>{REC_SECS} 秒</b>。⚠️ 这几秒里<b>电平条会停</b> —— 麦克风被让出去了（独占的必然代价）。<br>\
             录完回到状态页，就能<b>下载</b>（在电脑上听）或<b>回放</b>（机器边上的人听）。"
        ),
        REC_SECS as u64 + 4,
    )
}

fn action_play(s: &mut TcpStream) -> std::io::Result<()> {
    do_action(
        s,
        "play",
        "🔊 正在回放…",
        "把最近录的那一段从扬声器放出来。⚠️ <b>这一段只有机器边上的人听得到</b> —— 你要听请点「下载」。",
        10,
    )
}

/// 抓一帧（把请求写进 camd 的命令寄存器）。
fn action_cam(s: &mut TcpStream) -> std::io::Result<()> {
    let body = match write_request_to(CAM_REQ, &format!("ts={} cmd=snap", now_ms())) {
        Ok(()) => render_action(
            "📷 正在抓帧…",
            "抓完这一页会自己更新（新帧带新的时间戳，图会跟着换）。",
            5,
        ),
        Err(e) => render_action(
            "⚠️ 请求没发出去",
            &format!("写不了 <code>{CAM_REQ}</code>：{}", html_escape(&e.to_string())),
            8,
        ),
    };
    respond(s, 200, "text/html; charset=utf-8", &body)
}

/// 把摄像头那一帧的 **Y 平面**当灰度图回出去。
/// ⭐ 缓存 60 秒：URL 里带 `?t=<毫秒>`，同一帧内容不变 —— 不缓存就是每次刷新重传 300 KB。
fn serve_cam_bmp(s: &mut TcpStream) -> std::io::Result<()> {
    let st = fs::read_to_string(CAM_STATUS_FILE)
        .ok()
        .and_then(|raw| cam_status_parse(raw.lines().next().unwrap_or("")));
    let (w, h) = match &st {
        Some(s) if s.w > 0 && s.h > 0 => (s.w, s.h),
        _ => (640, 480),
    };
    match fs::read(CAM_FRAME) {
        Ok(f) if f.len() >= w * h => {
            let bmp = nv12_y_to_bmp(&f[..w * h], w, h);
            respond_bytes_ttl(s, 200, "image/bmp", &bmp, 60)
        }
        Ok(_) => respond(s, 404, "text/plain; charset=utf-8", "帧是空的\n"),
        Err(_) => respond(s, 404, "text/plain; charset=utf-8", "还没有抓过帧\n"),
    }
}

/// 把录音当二进制回出去。⚠️ 它和别的路由一样**在鉴权之后** —— 录音不是公开的。
fn serve_wav(s: &mut TcpStream) -> std::io::Result<()> {
    match fs::read(AUDIO_WAV) {
        // 44 是 WAV 头 —— 比它还小就说明没录到东西
        Ok(b) if b.len() > 44 => respond_bytes(s, 200, "audio/wav", &b),
        Ok(_) => respond(s, 404, "text/plain; charset=utf-8", "录音文件是空的\n"),
        Err(_) => respond(s, 404, "text/plain; charset=utf-8", "还没有录音\n"),
    }
}

// ── IMU（BMI088 加速度计）─────────────────────────────────────
/// 一个加速度读数（已经换算成 m/s²）。
struct ImuReading {
    x: f64,
    y: f64,
    z: f64,
}

impl ImuReading {
    /// 模长。静止时**必须**等于重力加速度 —— 这就是页面上的自检判据。
    fn magnitude(&self) -> f64 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
    /// 相对重力方向算倾角（度）。把加速度计当"水平仪"用。
    /// 返回 (俯仰, 横滚)，绕 x / 绕 y。
    fn tilt_deg(&self) -> (f64, f64) {
        let m = self.magnitude();
        if m < 1e-6 {
            return (0.0, 0.0);
        }
        let pitch = (self.y / m).asin().to_degrees();
        let roll = (-self.x / m).asin().to_degrees();
        (pitch, roll)
    }
}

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
fn iio_find_in(base: &str, want: &str, scale_file: &str) -> Option<(String, f64)> {
    for entry in fs::read_dir(base).ok()? {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue, // 坏条目跳过，不放弃
        };
        let p = entry.path();
        // ⚠️ 读不到 name 的（比如 iio_sysfs_trigger）就跳过 —— 这才是这里该做的
        let name = match fs::read_to_string(p.join("name")) {
            Ok(s) => s,
            Err(_) => continue,
        };
        if name.trim() != want {
            continue;
        }
        let scale = fs::read_to_string(p.join(scale_file))
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(1.0);
        return Some((p.to_string_lossy().into_owned(), scale));
    }
    None
}

fn imu_find_in(base: &str) -> Option<(String, f64)> {
    // 加速度计的量程文件是 in_accel_scale
    iio_find_in(base, IMU_DEVICE_NAME, "in_accel_scale")
}

fn gyro_find_in(base: &str) -> Option<(String, f64)> {
    // ⚠️ 陀螺仪的量程文件是 **in_anglvel_scale** —— 不是 in_accel_scale。
    //    两个设备在同一个目录族里，**传错文件名会静默退化成 scale=1.0**（见 iio_find_in 的兜底），
    //    页面上就会显示一个"看起来有数、其实差 4000 倍"的读数。
    iio_find_in(base, GYRO_DEVICE_NAME, "in_anglvel_scale")
}

fn imu_find() -> Option<(String, f64)> {
    imu_find_in("/sys/bus/iio/devices")
}

fn gyro_find() -> Option<(String, f64)> {
    gyro_find_in("/sys/bus/iio/devices")
}

fn imu_read() -> Option<ImuReading> {
    let (dir, scale) = imu_find()?;
    let get = |f: &str| -> Option<f64> {
        fs::read_to_string(format!("{dir}/{f}")).ok()?.trim().parse::<f64>().ok()
    };
    Some(ImuReading {
        x: get("in_accel_x_raw")? * scale,
        y: get("in_accel_y_raw")? * scale,
        z: get("in_accel_z_raw")? * scale,
    })
}

// ── IMU（BMI088 陀螺仪 / bmg160）──────────────────────────────
/// 一个角速度读数（存的是 **rad/s**，SI 单位）。
struct GyroReading {
    x: f64,
    y: f64,
    z: f64,
}

impl GyroReading {
    /// 合角速度（rad/s）。静止时**必须**是 0 —— 这就是它的自检判据。
    fn magnitude(&self) -> f64 {
        (self.x * self.x + self.y * self.y + self.z * self.z).sqrt()
    }
    /// 换成度/秒。⚠️ 页面上显示用这个 —— rad/s 的静止噪声是 0.00x，
    /// 读起来全是 0，看不出"到底动没动"；度/秒是同一个物理量的另一个单位，直观得多。
    fn dps(&self) -> (f64, f64, f64) {
        const R2D: f64 = 180.0 / std::f64::consts::PI;
        (self.x * R2D, self.y * R2D, self.z * R2D)
    }
}

/// 合角速度（度/秒）→ (状态, 说明)。
/// ⭐ 抽成纯函数是为了**能在宿主机上测** —— 判据逻辑不该靠"上板看一眼"。
fn gyro_verdict(dps: f64) -> (State, &'static str) {
    if dps < GYRO_REST_DPS {
        (State::Good, "静止 —— 就是 0，对上了")
    } else if dps < 30.0 {
        (State::Warning, "有轻微晃动 —— 拿稳再看")
    } else {
        (State::Warning, "正在转动 —— 松手静止后应回到 0")
    }
}

fn gyro_read() -> Option<GyroReading> {
    let (dir, scale) = gyro_find()?;
    let get = |f: &str| -> Option<f64> {
        fs::read_to_string(format!("{dir}/{f}")).ok()?.trim().parse::<f64>().ok()
    };
    Some(GyroReading {
        x: get("in_anglvel_x_raw")? * scale,
        y: get("in_anglvel_y_raw")? * scale,
        z: get("in_anglvel_z_raw")? * scale,
    })
}

// ── IMU · 机身（舵机总线 ID 200）───────────────────────────────
/// 机身 IMU 的一次采样（busd 写的一行）。
struct BodyImuSample {
    ts_ms: i64,
    ok: bool,
    error: String,
    /// 角速度 rad/s（传感器系）
    gyro: [f64; 3],
    /// 四元数 x,y,z,w。`None` = SFLP 还没写表（⚠️ 那**不是**"姿态是原点"）
    quat: Option<[f64; 4]>,
    /// 重力方向（传感器系，单位向量）
    grav: [f64; 3],
}

/// 解析 busd 写的那一行。格式：
///   ts=… ok=1 id=200 gx= gy= gz= quat_zero=0 qx= qy= qz= qw= gxb= gyb= gzb=
///   ts=… ok=0 id=200 error=…
/// ⭐ 纯函数，**在宿主机上就能测** —— 这一路的规矩：能离线验的别上板。
fn body_imu_parse(line: &str) -> Option<BodyImuSample> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut s = BodyImuSample {
        ts_ms: 0,
        ok: false,
        error: String::new(),
        gyro: [0.0; 3],
        quat: None,
        grav: [0.0; 3],
    };
    let mut quat_zero = false;
    let mut q = [0.0f64; 4];
    for tok in line.split_whitespace() {
        let (k, v) = match tok.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        match k {
            "ts" => s.ts_ms = v.parse().unwrap_or(0),
            "ok" => s.ok = v == "1",
            "error" => s.error = v.to_string(),
            "gx" => s.gyro[0] = v.parse().unwrap_or(0.0),
            "gy" => s.gyro[1] = v.parse().unwrap_or(0.0),
            "gz" => s.gyro[2] = v.parse().unwrap_or(0.0),
            "quat_zero" => quat_zero = v == "1",
            "qx" => q[0] = v.parse().unwrap_or(0.0),
            "qy" => q[1] = v.parse().unwrap_or(0.0),
            "qz" => q[2] = v.parse().unwrap_or(0.0),
            "qw" => q[3] = v.parse().unwrap_or(0.0),
            "gxb" => s.grav[0] = v.parse().unwrap_or(0.0),
            "gyb" => s.grav[1] = v.parse().unwrap_or(0.0),
            "gzb" => s.grav[2] = v.parse().unwrap_or(0.0),
            _ => {}
        }
    }
    s.quat = if quat_zero { None } else { Some(q) };
    Some(s)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 数据有多旧。⭐ **这件事必须显示出来** —— 因为 busd 的规矩是
/// "SFLP 没写表时保留上次好值"，也就是说**文件里的值可能是旧的**。
/// 不显示新鲜度的话，一个冻住的姿态看起来和真的静止一模一样。
fn ago_text(ts_ms: i64, now: i64) -> String {
    if ts_ms <= 0 {
        return "时间戳无效".into();
    }
    let d = (now - ts_ms).max(0) as f64 / 1000.0;
    if d < 1.5 {
        "刚刚".into()
    } else if d < 60.0 {
        format!("{d:.1} 秒前")
    } else {
        format!("{:.0} 分前", d / 60.0)
    }
}


/// 距离 → 单元格里的文字颜色。
/// ⚠️ 规范：**文字用文字色，不能穿系列色**。但这里是"数字压在色块上"，
///    属于色块内标签 —— 亮底色用深字、暗底色用亮字。
fn tof_text_color(mm: i32) -> &'static str {
    if mm <= TOF_SCALE_MM as i32 / 2 {
        "#0b0b0b"
    } else {
        "#efefef"
    }
}

// ══════════════════════════════════════════════════════════════
// 面板模型：**一套数据，两种视图**
//
// ⭐ 为什么要这个抽象：以前每加一个模块就复制一段 HTML 模板，于是
//    render_page 越来越长、越来越难改 —— **"笨重"的根子在这儿**。
//    现在：**模块 = 一条数据**（`Panel`），排版交给两个渲染器：
//      · render_work()  —— 工作模式：每模块一行，**一屏看完**
//      · render_debug() —— 调试模式：卡片 + 原始值 + 动作
//
// ⛔ **页面文案的硬规矩：`note` 最多一行，而且只写「怎么判断对不对」。**
//    原理、缘由、踩过的坑 —— 一律进 docs/Linux-知识地图.md。
//    （这条是被用户点出来的："文字描述不够精简太啰嗦"。页面是仪表，
//      不是说明书 —— **上一版就是被我自己写成了说明书。**）
// ══════════════════════════════════════════════════════════════

/// 一个模块（或一行）的健康状态。
/// ⚠️ 它是**三重的**：颜色 + 图标 + 文字，绝不能只靠颜色表意（色盲/打印要读得出来）。
#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Good,
    Warning,
    Serious,
    Critical,
    /// 没有数据源（不是"坏"，是"还没接"）—— ⚠️ 别和 Critical 混为一谈
    Muted,
    /// 正在做事（录音/回放）
    Busy,
}

impl State {
    fn cls(self) -> &'static str {
        match self {
            State::Good => "good",
            State::Warning => "warning",
            State::Serious => "serious",
            State::Critical => "critical",
            State::Muted => "muted",
            State::Busy => "busy",
        }
    }
    fn icon(self) -> &'static str {
        match self {
            State::Good => "●",
            State::Warning => "▲",
            State::Serious => "▲",
            State::Critical => "■",
            State::Muted => "○",
            State::Busy => "◐",
        }
    }
    fn text(self) -> &'static str {
        match self {
            State::Good => "正常",
            State::Warning => "注意",
            State::Serious => "异常",
            State::Critical => "故障",
            State::Muted => "未接入",
            State::Busy => "进行中",
        }
    }
    /// ⚠️ "未接入"（Muted）**排在正常之下** —— 它表示"这一格还没接数据源"，
    ///    不该把整块面板判成故障。
    fn rank(self) -> u8 {
        match self {
            State::Muted => 0,
            State::Good => 1,
            State::Busy => 2,
            State::Warning => 3,
            State::Serious => 4,
            State::Critical => 5,
        }
    }
    /// 取更严重的那个（工作模式每模块只有一个健康位）
    fn worst(self, other: State) -> State {
        if other.rank() > self.rank() {
            other
        } else {
            self
        }
    }
}

/// 面板里的一行：标签 + 值（+ 可选的行内说明）。
struct Row {
    /// ⚠️ 用 `String` 不用 `&'static str` —— 有些标签是**算出来的**（比如 "ID 10"）。
    ///    早先为了塞进 &'static 用过 `Box::leak`，那是**每次刷新漏一批内存**，
    ///    在一个每几秒重画一次的页面上就是慢性泄漏。
    label: String,
    value: String,
    state: Option<State>,
    hint: Option<&'static str>,
}

impl Row {
    fn new(label: impl Into<String>, value: String) -> Row {
        Row { label: label.into(), value, state: None, hint: None }
    }
    fn st(mut self, s: State) -> Row {
        self.state = Some(s);
        self
    }
    fn hint(mut self, h: &'static str) -> Row {
        self.hint = Some(h);
        self
    }
}

/// 一个按钮。
///
/// ⚠️ `on=false` 时渲染成**灰的、不隐藏** —— 隐藏会让人以为"按钮没了"。
///
/// ⚠️⚠️ `nav` 是**必须分开的**（踩过）：
///   · `nav=false` → 动作类（录音/回放/抓帧）：`onclick=act()` 走 fetch、**不跳页**
///   · `nav=true`  → **导航/下载类**（下载录音）：必须是**普通链接**！
///   ⭐ 一开始给所有按钮都套了 `act()`，于是「下载录音」被劫持 ——
///     `return false` 把浏览器导航拦住了，URL 的内容被 fetch 下来**直接丢掉**，
///     表现就是**点了没反应、文件也下不来**。**"动作"和"下载"不是一回事。**
struct Action {
    /// ⚠️ `String` 不是 `&'static str` —— 契约里的按钮标签是读出来的
    ///    （我刚在这里写过 `Box::leak`，那正是前面警告过的"每刷新漏一批内存"。）
    label: String,
    href: String,
    on: bool,
    nav: bool,
}

/// 调试模式的**子菜单**：按【物理单元】分，不按"我加的顺序"。
///
/// ⭐ 理由：调试的时候你手上摸的是**一块板/一条线**，不是"一个功能"。
///    SoC 本体是芯片自己的事；HAT 上那几样（音频/头部 IMU/ToF/摄像头）
///    是**同一块小板**上的东西；舵机总线是**一条线**上的东西。
/// ⚠️ 而且分组带来一个额外好处：**没选中的组不刷新** ——
///    摄像头那张内联图（~103 KB）只在选中 HAT 时才传，
///    其余子菜单每拍只有 1~2 KB。
#[derive(Clone, Copy, PartialEq)]
enum Group {
    Soc,
    Hat,
    Bus,
}

impl Group {
    const ALL: [Group; 3] = [Group::Soc, Group::Hat, Group::Bus];

    fn key(self) -> &'static str {
        match self {
            Group::Soc => "soc",
            Group::Hat => "hat",
            Group::Bus => "bus",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Group::Soc => "SoC 本体",
            Group::Hat => "HAT（i2c-2 / i2c-3）",
            Group::Bus => "舵机总线（ttyS2）",
        }
    }
    fn from_key(k: &str) -> Group {
        match k {
            "hat" => Group::Hat,
            "bus" => Group::Bus,
            _ => Group::Soc,
        }
    }
}

struct Panel {
    /// ⭐ 它属于哪个子菜单 —— 见 `Group` 的注释
    group: Group,
    /// ⚠️ 都是 `String` 不是 `&'static str`：**契约是从文件里读出来的**
    ///    （和 `Row.label` 同一个教训 —— 算出来的字符串塞不进 &'static，
    ///      早先为此用过 `Box::leak`，那是每刷新一次漏一批）。
    title: String,
    /// 它挂在哪条总线上 —— ⭐ 分组按**总线**，因为调硬件就是总线视角
    bus: String,
    state: State,
    /// ⭐ 工作模式那一行显示的东西：**一个关键数**（不是全部）
    summary: String,
    rows: Vec<Row>,
    actions: Vec<Action>,
    /// 特殊可视化（ToF 的 8×8 热图、电平条）—— 一般面板没有
    body: Option<String>,
    /// ⛔ 最多一行，只写"怎么判断对不对"
    note: Option<String>,
}

// ══════════════════════════════════════════════════════════════
// 模块契约：**模块自描述自己那一块**
//
// ⭐ 为什么要有它：以前每加一个模块，webd 里要加三处（解析器 + 面板函数 + 注册），
//    构建侧还有四五处 —— **一共八处**。契约把这件电压成
//    「**模块自己把面板描述出来**」，webd 只负责取文件 → 解析 → 渲染：
//
//        group=bus                       ← 归哪个子菜单
//        title=舵机总线
//        bus=ttyS2
//        state=good                      ← 判据的结果（**谁懂谁判**）
//        summary=10/10 在 · 7.3–7.5 V    ← 工作模式那一行
//        row=在 / 问|10/10|good           ← 标签|值[|状态]
//        row=ID 20|pos 2128 · 7.5 V|good
//        note=读得到反馈 = 它在           ← 最多一行
//        action=📷 抓一帧|cmd:snap        ← 标签|href[|off]
//        body=image:/run/camd/frame.nv12  ← 特殊可视化（webd 负责变成图）
//
// ⚠️⚠️ **三条规矩，都是踩出来的**：
//  ① **契约只解决"怎么描述"，不解决"怎么判"。**
//     判据留在**懂它、而且能单测**的地方：`|g|≈9.8` 那种仍在 Rust 里（servoprobe / 下面的 panel_*），
//     有测试护着。⛔ **不要**把判据搬进配置文件 —— 那会把可测的东西变成不可测的，
//     是拿正确性换整洁。
//  ② 分隔符是 `|`，**值里不许出现 `|` 或换行**（不做转义：这是内部契约，
//     不是给人手写的；真撞上就在产出侧改掉那个值）。
//  ③ 缺 `title` 或没有 `state` → **整块丢掉**。宁可这块不显示，
//     也不要渲染一个半截的面板 —— 「看着有数、其实缺一半」是最坏的那种假象。
// ══════════════════════════════════════════════════════════════

fn contract_parse(text: &str) -> Option<Panel> {
    let mut p = Panel {
        group: Group::Soc,
        title: String::new(),
        bus: String::new(),
        state: State::Muted, // 没有 state 就保持 Muted，下面会据此拒绝
        summary: String::new(),
        rows: Vec::new(),
        actions: Vec::new(),
        body: None,
        note: None,
    };
    let mut has_state = false;
    let mut has_title = false;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = match line.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        let v = v.trim();
        match k {
            "group" => p.group = Group::from_key(v),
            "title" => {
                p.title = v.to_string();
                has_title = true;
            }
            "bus" => p.bus = v.to_string(),
            "state" => {
                p.state = state_from_str(v);
                has_state = true;
            }
            "summary" => p.summary = v.to_string(),
            "note" => p.note = Some(v.to_string()),
            "row" => {
                let f: Vec<&str> = v.split('|').collect();
                if f.len() >= 2 {
                    let mut r = Row::new(f[0].to_string(), f[1].to_string());
                    if let Some(s) = f.get(2) {
                        r = r.st(State::Muted); // 占位，下面按字符串覆盖
                        r.state = Some(state_from_str(s));
                    }
                    p.rows.push(r);
                }
            }
            "action" => {
                let f: Vec<&str> = v.split('|').collect();
                if f.len() >= 2 {
                    // ⚠️ 默认 `nav: false`（动作类）—— 导航/下载类要显式写 `|nav`
                    let on = f.get(2).map(|x| *x != "off").unwrap_or(true);
                    let nav = f.get(3).map(|x| *x == "nav").unwrap_or(false);
                    p.actions.push(Action {
                        label: f[0].to_string(),
                        href: f[1].to_string(),
                        on,
                        nav,
                    });
                }
            }
            "body" => {
                // `body=image:<NV12 路径>|<宽>|<高>` —— ⚠️ **尺寸写在契约里**，
                // 不让 webd 去猜（隐式耦合是以后最难看的那种 bug）
                if let Some(rest) = v.strip_prefix("image:") {
                    let f: Vec<&str> = rest.split('|').collect();
                    if f.len() >= 3 {
                        if let (Ok(w), Ok(h)) = (f[1].parse(), f[2].parse()) {
                            p.body = nv12_to_data_uri(f[0], w, h);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if !has_title || !has_state {
        return None;
    }
    if p.bus.is_empty() {
        p.bus = "—".into();
    }
    Some(p)
}

fn state_from_str(s: &str) -> State {
    match s.trim() {
        "good" => State::Good,
        "warning" => State::Warning,
        "serious" => State::Serious,
        "critical" => State::Critical,
        "busy" => State::Busy,
        _ => State::Muted,
    }
}

/// 契约文件读不到时给的那一块：**位置和名字都还在，只是说"没数据"** ——
/// 而不是让页面空一格，也不是换个名字。
fn missing_panel(title: &str, group: Group, path: &str) -> Panel {
    Panel {
        group,
        title: title.to_string(),
        bus: "—".into(),
        state: State::Muted,
        summary: "无数据".into(),
        rows: vec![Row::new("契约文件", path.to_string()).st(State::Muted)],
        actions: vec![],
        body: None,
        note: Some("写它的那个守护起了吗？".into()),
    }
}

/// ⭐⭐ **注册表**：加一个模块 = 在这里加一行。
///
/// 两种来源，区别在**判据在谁手里**：
///  · `Builtin`  —— webd 自己读平台数据 + 判（判据在 Rust 里，能单测）
///  · `Contract` —— 模块自描述（判据在模块自己那边，webd **一行都不用懂**）
///
/// ⚠️ 刻意**没有**做成"配置驱动的规则语言"：判据必须待在一个能单测的地方。
const PROVIDERS: &[Source] = &[
    Source::Builtin(panel_soc),
    Source::Builtin(panel_accel),
    Source::Builtin(panel_audio),
    Source::Builtin(panel_camera),
    Source::Builtin(panel_head_imu),
    Source::Builtin(panel_tof),
    Source::Builtin(panel_body_imu),
    // ⭐ 舵机总线已经是"自描述"的了：判据在 `servoprobe panel`（Rust，有测试），
    //    busd 把它的输出写进这个文件 —— **webd 这边一行硬件知识都没有**。
    Source::Contract {
        path: SERVO_PANEL_FILE,
        title: "舵机总线",
        group: Group::Bus,
    },
];

enum Source {
    Builtin(fn() -> Panel),
    /// ⭐ **契约来源要自带"身份"（叫什么、属于哪一组）** —— 不能等文件来了才知道。
    ///    ⚠️ 这是测试抓出来的：早先读不到时拿**路径**当标题，
    ///    于是页面上的模块名会**随"守护起没起"变来变去**。
    ///    用户该看到"舵机总线（没数据）"，而不是"（/run/busd/servo-panel）"。
    Contract {
        path: &'static str,
        title: &'static str,
        group: Group,
    },
}

/// 加速度计合模长 → (状态, 说明)。⭐ 判据是"有已知答案"的：静止必须是 9.8。
fn accel_verdict(g: f64) -> (State, &'static str) {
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

fn panel_soc() -> Panel {
    let (temp_txt, temp_state) = match temp_c() {
        Some(t) if t >= 80.0 => (format!("{t:.0} °C"), State::Critical),
        Some(t) if t >= 65.0 => (format!("{t:.0} °C"), State::Warning),
        Some(t) => (format!("{t:.0} °C"), State::Good),
        None => ("—".into(), State::Muted),
    };
    let mem = mem_human();
    let mem_pct: u32 = mem
        .rsplit('(')
        .next()
        .and_then(|v| v.trim_end_matches([')', '%']).parse().ok())
        .unwrap_or(0);
    let mem_state = if mem_pct >= 90 {
        State::Critical
    } else if mem_pct >= 75 {
        State::Warning
    } else {
        State::Good
    };
    Panel {
        group: Group::Soc,
        title: "SoC 本体".into(),
        bus: "SoC".into(),
        state: temp_state.worst(mem_state),
        summary: format!("{temp_txt} · 内存 {mem_pct}%"),
        rows: vec![
            Row::new("运行时长", uptime_human()),
            Row::new("内存", mem).st(mem_state),
            Row::new("CPU 温度", temp_txt).st(temp_state),
        ],
        actions: vec![],
        body: None,
        note: None,
    }
}

fn panel_accel() -> Panel {
    // ⚠️ 这里只看【设备节点在不在】—— 那是"加速器横切三层"里**最外面那一层**。
    //    节点在 ≠ 真能跑（NPU 就是：跑通要看耗时，19 ms 才是证据）。
    let checks: [(&'static str, &str); 5] = [
        ("NPU", "/dev/dri/card1"),
        ("RGA", "/dev/rga"),
        ("VPU", "/dev/mpp_service"),
        ("ISP/CIF", "/dev/video0"),
        ("DMA", "/dev/dma_heap"),
    ];
    let mut rows = Vec::new();
    let mut miss = 0;
    for (name, path) in checks {
        let ok = fs::metadata(path).is_ok();
        if !ok {
            miss += 1;
        }
        rows.push(
            Row::new(name, if ok { "有节点".into() } else { "没有".into() })
                .st(if ok { State::Good } else { State::Critical }),
        );
    }
    Panel {
        group: Group::Soc,
        title: "加速器".into(),
        bus: "SoC".into(),
        state: if miss == 0 { State::Good } else { State::Serious },
        summary: if miss == 0 {
            "节点齐".into()
        } else {
            format!("缺 {miss} 个")
        },
        rows,
        actions: vec![],
        body: None,
        note: Some("只看节点在不在 —— ⚠️ 节点在 ≠ 真能跑".into()),
    }
}

fn panel_audio() -> Panel {
    let lvl = audio_read();
    let cmd = fs::read_to_string(AUDIO_STATUS_FILE)
        .ok()
        .and_then(|raw| audio_status_parse(raw.lines().next().unwrap_or("")));
    let busy = cmd
        .as_ref()
        .map(|s| s.state == "recording" || s.state == "playing")
        .unwrap_or(false);
    let has_wav = fs::metadata(AUDIO_WAV).map(|m| m.len() > 44).unwrap_or(false);

    let mut rows = Vec::new();
    let (mut state, summary) = match &lvl {
        Some(a) => {
            rows.push(Row::new("电平", format!("{:.0} dBFS", a.dbfs)));
            rows.push(Row::new("峰值", format!("{} / 32768", a.peak)));
            rows.push(Row::new("RMS", format!("{:.0}", a.rms)));
            (State::Good, format!("{:.0} dBFS", a.dbfs))
        }
        None => (State::Muted, "无数据".into()),
    };

    let last = match &cmd {
        None => "还没有录音".to_string(),
        Some(s) if s.state == "recording" => format!("正在录 {} 秒…", s.secs),
        Some(s) if s.state == "playing" => "正在回放…".to_string(),
        Some(s) => match (s.cmd.as_str(), s.ok) {
            ("rec", Some(true)) => format!(
                "录了 {} 秒 · {} KB · {}",
                s.secs,
                s.bytes / 1024,
                ago_text(s.ts_ms, now_ms())
            ),
            ("play", Some(true)) => format!("回放过 · {}", ago_text(s.ts_ms, now_ms())),
            (c, Some(true)) => format!("{c} 完成 · {}", ago_text(s.ts_ms, now_ms())),
            (c, Some(false)) => format!("{c} 失败：{}", s.error),
            (c, None) => format!("{c} · {}", ago_text(s.ts_ms, now_ms())),
        },
    };
    rows.push(Row::new("录音/回放", last));

    if busy {
        state = State::Busy;
    }
    let meter = lvl.as_ref().map(|a| {
        format!(
            "<div class=\"meter\"><i style=\"width:{:.1}%\"></i></div>",
            audio_bar_pct(a.dbfs)
        )
    });
    Panel {
        group: Group::Hat,
        title: "音频（codec · mic · 喇叭）".into(),
        bus: "i2c-3".into(),
        state,
        summary,
        rows,
        actions: vec![
            Action { label: "🎙 录音 5 秒".into(), href: "/rec".into(), on: !busy, nav: false },
            Action { label: "🔊 回放".into(), href: "/play".into(), on: !busy && has_wav, nav: false },
            // ⭐ nav: true —— 这是**下载**，必须让浏览器自己去取，不能 fetch 完丢掉
            Action { label: "⬇ 下载录音".into(), href: "/rec.wav".into(), on: has_wav, nav: true },
        ],
        body: meter,
        note: Some("👋 拍一下手 —— 这一行要跳；下载来的 WAV 能在你电脑上听".into()),
    }
}

fn panel_head_imu() -> Panel {
    let acc = imu_read();
    let gyr = gyro_read();
    let mut rows = Vec::new();
    let mut state = State::Good;

    match &acc {
        Some(a) => {
            let g = a.magnitude();
            let (s, hint) = accel_verdict(g);
            state = state.worst(s);
            rows.push(Row::new("合加速度 |g|", format!("{g:.2} m/s²")).st(s).hint(hint));
            let (pitch, roll) = a.tilt_deg();
            rows.push(Row::new("倾角", format!("俯仰 {pitch:+.1}° · 横滚 {roll:+.1}°")));
            rows.push(Row::new(
                "三轴",
                format!("x {:+.2} · y {:+.2} · z {:+.2}", a.x, a.y, a.z),
            ));
        }
        None => {
            state = State::Critical;
            rows.push(Row::new("合加速度 |g|", "没找到设备".into()).st(State::Critical));
        }
    }
    match &gyr {
        Some(w) => {
            let dps = w.magnitude() * 180.0 / std::f64::consts::PI;
            let (s, hint) = gyro_verdict(dps);
            state = state.worst(s);
            rows.push(Row::new("合角速度 |ω|", format!("{dps:.1} °/s")).st(s).hint(hint));
            let (dx, dy, dz) = w.dps();
            rows.push(Row::new(
                "三轴角速度",
                format!("x {dx:+.1} · y {dy:+.1} · z {dz:+.1}"),
            ));
        }
        None => {
            state = state.worst(State::Critical);
            rows.push(Row::new("合角速度 |ω|", "没找到设备".into()).st(State::Critical));
        }
    }

    let summary = match (&acc, &gyr) {
        (Some(a), Some(w)) => format!(
            "|g| {:.1} · |ω| {:.1}",
            a.magnitude(),
            w.magnitude() * 180.0 / std::f64::consts::PI
        ),
        _ => "缺设备".into(),
    };
    Panel {
        group: Group::Hat,
        title: "头部 IMU（BMI088）".into(),
        bus: "i2c-3".into(),
        state,
        summary,
        rows,
        actions: vec![],
        body: None,
        note: Some("判据：|g| 怎么翻都该 ≈9.8；|ω| 静止该 ≈0（动了才不为 0）".into()),
    }
}

fn panel_tof() -> Panel {
    match tof_read() {
        TofState::Missing => Panel {
            group: Group::Hat,
            title: "ToF（VL53L5CX）".into(),
            bus: "i2c-3".into(),
            state: State::Muted,
            summary: "无数据".into(),
            rows: vec![],
            actions: vec![],
            body: None,
            note: Some("tofd 起了吗？（systemctl status tofd）".into()),
        },
        TofState::Err(e) => Panel {
            group: Group::Hat,
            title: "ToF（VL53L5CX）".into(),
            bus: "i2c-3".into(),
            state: State::Critical,
            summary: e.clone(),
            rows: vec![Row::new("错误", e).st(State::Critical)],
            actions: vec![],
            body: None,
            note: Some("i2c3 的引脚复用换过来了吗？（架构 F.9）".into()),
        },
        TofState::Ok(f) => {
            let mut g = String::new();
            g.push_str("<div class=\"tof-grid\">");
            for i in 0..64 {
                let st = f.status[i];
                let mm = f.dist[i];
                if tof_cell_valid(st) && mm > 0 {
                    g.push_str(&format!(
                        "<div class=\"cell\" style=\"background:{};color:{}\">{}</div>",
                        tof_color(mm),
                        tof_text_color(mm),
                        mm
                    ));
                } else {
                    // ⚠️ 无效格【不靠颜色】区分：没有色块 + 一个破折号
                    g.push_str("<div class=\"cell none\">–</div>");
                }
            }
            g.push_str("</div>");
            let state = if f.valid == 0 { State::Warning } else { State::Good };
            Panel {
                group: Group::Hat,
                title: "ToF（VL53L5CX）".into(),
                bus: "i2c-3".into(),
                state,
                summary: format!("最近 {} mm", f.min_mm),
                rows: vec![
                    Row::new("有效格", format!("{}/64", f.valid)),
                    Row::new("最近 / 最远", format!("{} / {} mm", f.min_mm, f.max_mm)),
                    Row::new("平均", format!("{} mm", f.avg_mm)),
                ],
                actions: vec![],
                body: Some(g),
                note: Some("手移近 → 格子变亮、数字变小（有方向性才算证明）".into()),
            }
        }
    }
}

fn panel_body_imu() -> Panel {
    let parsed = fs::read_to_string(BUS_IMU_FILE)
        .ok()
        .and_then(|raw| body_imu_parse(raw.lines().next().unwrap_or("")));

    let s = match parsed {
        None => {
            return Panel {
                group: Group::Bus,
                title: "机身 IMU（总线 ID 200）".into(),
                bus: "ttyS2".into(),
                state: State::Muted,
                summary: "无数据".into(),
                rows: vec![],
                actions: vec![],
                body: None,
                note: Some("busd 起了吗？（systemctl status busd）".into()),
            }
        }
        Some(s) => s,
    };
    if !s.ok {
        return Panel {
            group: Group::Bus,
            title: "机身 IMU（总线 ID 200）".into(),
            bus: "ttyS2".into(),
            state: State::Critical,
            summary: format!("没读到：{}", s.error),
            rows: vec![Row::new("错误", s.error.clone()).st(State::Critical)],
            actions: vec![],
            body: None,
            note: None,
        };
    }

    let r2d = 180.0 / std::f64::consts::PI;
    let mag = (s.gyro[0].powi(2) + s.gyro[1].powi(2) + s.gyro[2].powi(2)).sqrt() * r2d;
    let (gs, ghint) = gyro_verdict(mag);
    let grav = ImuReading { x: s.grav[0], y: s.grav[1], z: s.grav[2] };
    let (pitch, roll) = grav.tilt_deg();
    let gm = grav.magnitude();
    let ast = if (gm - 1.0).abs() < 0.02 { State::Good } else { State::Warning };
    let age = ago_text(s.ts_ms, now_ms());
    let stale = (now_ms() - s.ts_ms) > 3000;

    let quat = match s.quat {
        Some(q) => format!("x {:+.3} y {:+.3} z {:+.3} w {:+.3}", q[0], q[1], q[2], q[3]),
        // ⚠️ SFLP 没写表时【不编一个"直立"出来】
        None => "SFLP 还没写表（不是「姿态为 0」）".into(),
    };

    Panel {
        group: Group::Bus,
        title: "机身 IMU（总线 ID 200）".into(),
        bus: "ttyS2".into(),
        state: gs.worst(ast),
        summary: format!("|ω| {mag:.1} °/s · |g| {gm:.3}"),
        rows: vec![
            Row::new("合角速度 |ω|", format!("{mag:.1} °/s")).st(gs).hint(ghint),
            Row::new(
                "三轴角速度",
                format!("x {:+.1} · y {:+.1} · z {:+.1}", s.gyro[0] * r2d, s.gyro[1] * r2d, s.gyro[2] * r2d),
            ),
            Row::new("姿态（重力方向）", format!("俯仰 {pitch:+.1}° · 横滚 {roll:+.1}°")).st(ast),
            Row::new("重力模长", format!("{gm:.3}")).st(ast).hint("必须是 1.000"),
            Row::new("四元数", quat),
            Row::new("数据新鲜度", age).st(if stale { State::Warning } else { State::Good }),
        ],
        actions: vec![],
        body: None,
        note: Some("⭐ 这块才是【躯干】姿态；头部那块测的是【头】（会跟脖子转）".into()),
    }
}

/// 极简 base64 **编码**（`b64_decode` 的镜像；std 里没有）。
fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// 把 Y 平面**隔点抽样**成一半大小（640×480 → 320×240）。
/// ⭐ 卡片只有 ~296px 宽，**传 640 是白费**；而且内联进 HTML 之后，
///    每一帧的体积直接乘 4/3（base64）—— 抽样把 308 KB 压到 77 KB，值得。
fn half_scale(y: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let (nw, nh) = (w / 2, h / 2);
    let mut out = Vec::with_capacity(nw * nh);
    for r in (0..nh * 2).step_by(2) {
        let base = r * w;
        out.extend((0..nw * 2).step_by(2).map(|c| y[base + c]));
    }
    (out, nw, nh)
}

/// 算一张**拉伸查找表**：把像素按**帧内**的 1% / 99% 分位拉到 0..255。
///
/// ⭐⭐ 为什么必须做：这台机器**没有自动曝光**（没跑 rkaiq），实测抓出来
///    **mean 20/255** —— 图里明明有东西（提亮 4 倍能看清房间和桌上的物件），
///    但在页面上就是**一块黑的**，用户的原话是"图片看不到，好像坏了"。
///    → 出图时按帧内亮度拉伸，**看得见**；而**判据（mean/var）仍然报原始值**，
///      所以"能看见"不会把"其实很暗"这件事盖掉。
///
/// ⚠️ 用**分位数**而不是 min/max：单个坏点或一点高光就能把 min/max 拉到两端，
///    那样拉伸等于没做（一个热像素就把整幅图压扁）。
/// ⚠️ 它**放大噪声**：很暗的帧提亮之后会变糙 —— 这是诚实的代价，
///    所以页面上同时写着原始亮度，别让人以为相机就这水平。
fn auto_levels_lut(y: &[u8]) -> [u8; 256] {
    let mut hist = [0u32; 256];
    for &v in y {
        hist[v as usize] += 1;
    }
    let total: u32 = y.len() as u32;
    let mut lo = 0usize;
    let mut acc = 0u32;
    for (i, h) in hist.iter().enumerate() {
        acc += h;
        if acc > total / 100 {
            lo = i;
            break;
        }
    }
    let mut hi = 255usize;
    let mut acc = 0u32;
    for (i, h) in hist.iter().enumerate() {
        acc += h;
        if acc >= total * 99 / 100 {
            hi = i;
            break;
        }
    }
    if hi <= lo {
        hi = lo + 1; // 纯色帧：别除以 0
    }
    let mut lut = [0u8; 256];
    for (i, slot) in lut.iter_mut().enumerate() {
        let t = ((i as f64 - lo as f64) / (hi - lo) as f64).clamp(0.0, 1.0);
        // ⭐ 拉伸之后再套一道 **gamma 2.2**（显示用的标准 gamma）：
        //    只做线性拉伸的时候，这一帧的直方图太集中（绝大多数像素挤在 16–20），
        //    结果**暗的还是暗的**（实测均值反而从 19.9 掉到 12.2）。
        //    抬完暗部之后，均值 ~48，画面能看清了。
        // ⚠️ 代价是**噪声一起被抬起来**（很暗的帧提亮就是会糙）—— 这是诚实的代价。
        *slot = (t.powf(1.0 / 2.2) * 255.0).round() as u8;
    }
    lut
}

/// 把 NV12 的 **Y 平面**写成 **8 位灰度 BMP**。
///
/// ⭐ 为什么是 BMP 不是 PNG：PNG 要 DEFLATE（zlib），而 webd 是**零依赖**的 ——
///    为了一张灰度图自己实现一遍压缩不值得。BMP 8 位 + 灰度调色板
///    就是"54 字节文件头 + 1024 字节调色板 + 裸像素"，浏览器原生就认。
///    **够用、且一个依赖都不加。**
///
/// ⚠️ 两处格式上的坑：① 每行要 **4 字节对齐**（补 0）；② BMP 是**自下而上**存的。
fn nv12_y_to_bmp(y: &[u8], w: usize, h: usize) -> Vec<u8> {
    let row = (w + 3) & !3; // 4 字节对齐
    let pix = row * h;
    let mut out = Vec::with_capacity(1078 + pix);
    // ── BITMAPFILEHEADER ──
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&((54 + 1024 + pix) as u32).to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(54u32 + 1024).to_le_bytes()); // 像素数据偏移
    // ── BITMAPINFOHEADER ──
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes()); // 正 = 自下而上
    out.extend_from_slice(&1u16.to_le_bytes()); // 平面数
    out.extend_from_slice(&8u16.to_le_bytes()); // 每像素 8 位
    out.extend_from_slice(&0u32.to_le_bytes()); // 不压缩
    out.extend_from_slice(&(pix as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes()); // 2835 px/m = 72 dpi
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&256u32.to_le_bytes()); // 调色板 256 色
    out.extend_from_slice(&256u32.to_le_bytes());
    // ── 灰度调色板：第 i 项就是 (i,i,i,0) ──
    for i in 0..256u32 {
        out.extend_from_slice(&[i as u8, i as u8, i as u8, 0]);
    }
    // ── 像素（自下而上）──
    // ⭐ 出图时按帧内亮度拉伸（见 auto_levels_lut 的注释：没自动曝光，原始图太暗）
    let lut = auto_levels_lut(y);
    for y0 in (0..h).rev() {
        let s = y0 * w;
        out.extend(y[s..s + w].iter().map(|&v| lut[v as usize]));
        out.resize(out.len() + (row - w), 0); // 行尾补齐
    }
    out
}

/// 摄像头状态（camd 写的一行）。
#[derive(Default)]
struct CamStatus {
    ts_ms: i64,
    state: String,
    ok: Option<bool>,
    w: usize,
    h: usize,
    bytes: u64,
    mean: f64,
    var: f64,
    error: String,
    note: String,
    gain: u32,
    exp: u32,
    tries: u32,
}

fn cam_status_parse(line: &str) -> Option<CamStatus> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut s = CamStatus::default();
    for tok in line.split_whitespace() {
        let (k, v) = match tok.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        match k {
            "ts" => s.ts_ms = v.parse().unwrap_or(0),
            "state" => s.state = v.to_string(),
            "ok" => s.ok = Some(v == "1"),
            "w" => s.w = v.parse().unwrap_or(0),
            "h" => s.h = v.parse().unwrap_or(0),
            "bytes" => s.bytes = v.parse().unwrap_or(0),
            "mean" => s.mean = v.parse().unwrap_or(0.0),
            "var" => s.var = v.parse().unwrap_or(0.0),
            "error" => s.error = v.to_string(),
            "note" => s.note = v.to_string(),
            "gain" => s.gain = v.parse().unwrap_or(0),
            "exp" => s.exp = v.parse().unwrap_or(0),
            "steps" => s.tries = v.parse().unwrap_or(0), // camd 的软件 AE 收敛用了几步
            _ => {}
        }
    }
    if s.state.is_empty() {
        return None;
    }
    Some(s)
}

/// 把当前那一帧做成 `<img src="data:image/bmp;base64,…">`。
///
/// ⭐ **按帧时间戳缓存**：同一帧只读盘+编码一次 —— 页面每几秒就重画一遍，
///    不缓存的话每次都白读 460 KB 再 base64 一遍。
/// ⚠️ 用 `Mutex<Option<…>>` 而不是每帧重算：这是唯一一块**要跨请求记住**的状态，
///    而且它只是缓存，**锁的粒度小、丢了也不影响正确性**（大不了重算）。
fn nv12_to_data_uri(path: &str, w: usize, h: usize) -> Option<String> {
    // ⭐ 缓存按 **(路径, mtime)** —— 帧没换就不用重新读盘 + 编码。
    //    以前是按"帧时间戳"缓存；改成 mtime 之后**任何 NV12 文件都能用同一个函数**
    //    （契约里 `body=image:…` 就是走这条路）。
    let key = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0)
        })
        .unwrap_or(0);
    static CACHE: std::sync::Mutex<Option<(String, i64, String)>> = std::sync::Mutex::new(None);
    {
        let g = CACHE.lock().ok()?;
        if let Some((cached_path, cached_key, uri)) = g.as_ref() {
            if cached_path == path && *cached_key == key {
                return Some(uri.clone());
            }
        }
    }
    let frame = fs::read(path).ok()?;
    if frame.len() < w * h {
        return None;
    }
    let (small, nw, nh) = half_scale(&frame[..w * h], w, h);
    let bmp = nv12_y_to_bmp(&small, nw, nh);
    let uri = format!(
        "<img class=\"cam\" src=\"data:image/bmp;base64,{}\" alt=\"抓的一帧（灰度，已提亮）\">",
        b64_encode(&bmp)
    );
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((path.to_string(), key, uri.clone()));
    }
    Some(uri)
}

/// 摄像头面板。
fn panel_camera() -> Panel {
    // 传感器认没认：看 sysfs 里有没有那个 v4l 节点（这是"最外面一层"，够了吗？不够，
    // 所以下面还有【抓帧 + 方差】那条真判据）。
    let sensor = fs::read_dir("/sys/class/video4linux")
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .any(|e| {
                    fs::read_to_string(e.path().join("name"))
                        .map(|n| n.contains("imx219"))
                        .unwrap_or(false)
                })
        })
        .unwrap_or(false);

    let st = fs::read_to_string(CAM_STATUS_FILE)
        .ok()
        .and_then(|raw| cam_status_parse(raw.lines().next().unwrap_or("")));

    let (state, summary) = match &st {
        None => (State::Muted, "无数据".into()),
        Some(s) if s.state == "capturing" => (State::Busy, "正在抓帧…".into()),
        Some(s) if s.ok == Some(false) => (State::Critical, format!("抓帧失败：{}", s.error)),
        Some(s) if s.ok == Some(true) && s.var < CAM_FLAT_VAR => (
            State::Warning,
            format!("{}×{} · 画面一片纯色（方差 {:.0}）", s.w, s.h, s.var),
        ),
        Some(s) if s.ok == Some(true) => (
            State::Good,
            format!("{}×{} · 有画面结构（方差 {:.0}）", s.w, s.h, s.var),
        ),
        Some(_) => (State::Muted, "还没抓过帧".into()),
    };

    let age = st.as_ref().map(|s| ago_text(s.ts_ms, now_ms())).unwrap_or_default();
    let rows = vec![
        Row::new("传感器", if sensor { "imx219 认了".into() } else { "没认出来".into() })
            .st(if sensor { State::Good } else { State::Critical })
            .hint("i2c-2 @0x10"),
        Row::new(
            "上次抓帧",
            match &st {
                Some(s) if s.state == "capturing" => "正在抓…".into(),
                Some(s) if s.ok == Some(true) => format!("{}×{} · {} KB · {}", s.w, s.h, s.bytes / 1024, age),
                Some(s) if s.ok == Some(false) => format!("失败（{}）· {}", s.error, age),
                Some(s) => format!("{} · {}", s.note, age),
                None => "—".into(),
            },
        ),
        Row::new(
            "亮度均值",
            st.as_ref().map(|s| format!("{:.0} / 255", s.mean)).unwrap_or_else(|| "—".into()),
        ),
        Row::new(
            "画面结构（方差）",
            st.as_ref().map(|s| format!("{:.0}", s.var)).unwrap_or_else(|| "—".into()),
        )
        .st(match &st {
            Some(s) if s.ok == Some(true) && s.var < CAM_FLAT_VAR => State::Warning,
            Some(s) if s.ok == Some(true) => State::Good,
            _ => State::Muted,
        })
        .hint("≈0 = 一片死色"),
        Row::new(
            "增益 / 曝光",
            match &st {
                // ⚠️ 这台没跑 3A（rkaiq），所以这两个数是 camd **爬阶梯**试出来的
                Some(s) if s.gain > 0 => format!("{} / {} · 收敛 {} 步", s.gain, s.exp, s.tries),
                _ => "—".into(),
            },
        )
        .hint("软件 AE（不是 rkaiq）"),
    ];

    // ⭐ 把图**画出来** —— 平台的意义就是"看得见"。
    //
    // ⚠️⚠️ **内联成 data URI，不用 `<img src="/cam.bmp">`**（这是个真踩过的坑）：
    //   `<img>` 是一个**独立的子资源请求**，而浏览器**不会把"页面 URL 里带的凭据"
    //   转发给它** —— 那个请求拿到 401，页面上就是一张**破图**。
    //   （用 `curl` 取 /cam.bmp 是好的、把它单独当页面打开也是好的 ——
    //     只有"作为子资源去取"这条路会断。**所以从服务端怎么测都测不出来。**）
    //   → 内联之后**没有第二次请求**，也就没有这个问题。
    //   代价是 HTML 变大：所以图**抽成一半**（640→320）≈ 77 KB → base64 约 103 KB。
    //   ⭐ 而且按帧的时间戳**缓存**：同一帧只编码一次，不是每次刷新都算。
    let body = match &st {
        Some(s) if s.ok == Some(true) && s.w > 0 && s.h > 0 => nv12_to_data_uri(CAM_FRAME, s.w, s.h),
        _ => None,
    };

    Panel {
        group: Group::Hat,
        title: "摄像头（imx219 + ISP）".into(),
        bus: "i2c-2".into(),
        state,
        summary,
        rows,
        actions: vec![Action {
            label: "📷 抓一帧".into(),
            href: "/cam".into(),
            on: st.as_ref().map(|s| s.state != "capturing").unwrap_or(true),
            nav: false,
        }],
        body,
        note: Some("软件 AE 目标亮度 90；出图另做对比度拉伸（暗场景兜底）".into()),
    }
}

/// ⭐ **加一个模块 = 在 PROVIDERS 里加一行**（见那里的注释）。
/// 这里只是"把那张表跑一遍"，不再有模块名字。
fn build_panels() -> Vec<Panel> {
    PROVIDERS
        .iter()
        .filter_map(|src| match src {
            Source::Builtin(f) => Some(f()),
            Source::Contract { path, title, group } => Some(
                fs::read_to_string(path)
                    .ok()
                    .and_then(|t| contract_parse(&t))
                    .unwrap_or_else(|| missing_panel(title, *group, path)),
            ),
        })
        .collect()
}

// ── 渲染器 ──────────────────────────────────────────────────────
/// ⚠️ CSS 用 const + push_str 拼，**不用 format!** —— CSS 里 `{}` 太多，
///    走 format! 就得把每个大括号写成 `{{ }}`，改一次错一次。
const CSS: &str = r#"
:root{color-scheme:dark;
 --plane:#0b0b0b;--surface:#191919;--ink:#efefef;--ink2:#9c9c9c;
 --border:rgba(255,255,255,.10);
 --good:#0aac23;--warning:#fbb315;--serious:#f18a59;--critical:#dc3c3d;}
*{box-sizing:border-box}
body{margin:0;background:var(--plane);color:var(--ink);
 font:13px/1.45 system-ui,-apple-system,"Segoe UI","Noto Sans CJK SC",sans-serif;}
.wrap{max-width:1180px;margin:0 auto;padding:14px 14px 30px}
header{display:flex;align-items:baseline;gap:10px;margin-bottom:12px;flex-wrap:wrap}
h1{font-size:14px;margin:0;font-weight:600}
.sub{color:var(--ink2);font-size:11px}
.spacer{flex:1}
.tabs{display:flex;border:1px solid var(--border);border-radius:8px;overflow:hidden}
.tabs a{padding:4px 11px;font-size:11px;color:var(--ink2);text-decoration:none}
.tabs a.on{background:var(--surface);color:var(--ink)}
.rate{color:var(--ink2);font-size:11px}
.rate select{background:var(--surface);color:var(--ink);border:1px solid var(--border);
 border-radius:6px;padding:3px 5px;font-size:11px;font-family:inherit}
/* 状态：色 + 图标 + 文字，三重编码 */
.dot{display:inline-flex;justify-content:center;width:13px;font-size:12px}
.good{color:var(--good)}.warning{color:var(--warning)}
.serious{color:var(--serious)}.critical{color:var(--critical)}
.muted{color:var(--ink2)}.busy{color:var(--warning)}
/* 工作模式：一屏，每模块一行 */
.work{border:1px solid var(--border);border-radius:10px;background:var(--surface);overflow:hidden}
.wrow{display:grid;grid-template-columns:16px 170px 56px 46px 1fr;align-items:center;
 gap:8px;padding:7px 12px;border-top:1px solid var(--border);font-size:12px}
.wrow:first-child{border-top:0}
.wname{font-weight:600}
.wbus{color:var(--ink2);font-size:10px}
.wstate{font-size:11px}
.wval{text-align:right;font-variant-numeric:tabular-nums}
/* ── 调试模式的子菜单 ──
   ⭐ 每组带一个状态点 + 文字：**只看得到选中那组时，别组的问题必须还能看见**，
      否则"更清晰"就变成了"看不见"。 */
.subtabs{display:flex;flex-wrap:wrap;gap:6px;margin-bottom:9px}
.subtabs a{display:inline-flex;align-items:center;gap:6px;padding:5px 11px;
 border:1px solid var(--border);border-radius:8px;background:var(--surface);
 color:var(--ink2);text-decoration:none;font-size:11.5px}
.subtabs a:hover{border-color:#519ced}
.subtabs a.on{color:var(--ink);border-color:#519ced}
.subtabs .sstate{font-size:10px;opacity:.85}
.subtabs a.on .sstate{opacity:1}
/* 调试模式：卡片 */
/* ⚠️ align-items:start 是必须的：不然同一行的卡片会被拉到一样高，
   于是短卡（SoC）下面空一大块、长卡（ToF）把整行撑高 —— 白扔屏幕。 */
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(340px,1fr));gap:8px;
 align-items:start}
.card{background:var(--surface);border:1px solid var(--border);border-radius:10px;padding:10px 12px}
.chead{display:flex;align-items:center;gap:6px;margin-bottom:8px}
.chead b{font-size:12px}
.chip{font-size:10px;color:var(--ink2);border:1px solid var(--border);border-radius:5px;padding:1px 5px}
.cstate{font-size:10px;margin-left:auto}
.rows{display:grid;gap:3px}
.row{display:flex;gap:6px;font-size:11.5px;align-items:baseline}
.k{color:var(--ink2);min-width:84px;flex:none}
.v{font-variant-numeric:tabular-nums;display:flex;align-items:baseline;gap:5px;flex-wrap:wrap}
.hint{color:var(--ink2);font-size:10.5px}
.acts{display:flex;flex-wrap:wrap;gap:6px;margin-top:9px}
.btn{display:inline-block;padding:5px 10px;border-radius:7px;border:1px solid var(--border);
 background:var(--plane);color:var(--ink);text-decoration:none;font-size:11.5px}
.btn:hover{border-color:#519ced}
.btn.off{color:var(--ink2);border-style:dashed}
.cnote{margin:8px 0 0;color:var(--ink2);font-size:10.5px;line-height:1.4}
/* ToF 热图：单色顺序梯度（近亮远暗），无效格不靠颜色 */
.tof-grid{display:grid;grid-template-columns:repeat(8,1fr);gap:2px;background:var(--plane);
 border:1px solid var(--border);border-radius:8px;padding:2px;max-width:296px;margin:9px 0 4px}
.cell{aspect-ratio:1;display:flex;align-items:center;justify-content:center;
 font-size:10px;font-variant-numeric:tabular-nums;border-radius:3px}
.cell.none{background:#232323;color:var(--ink2)}
.meter{height:10px;background:var(--plane);border:1px solid var(--border);border-radius:5px;
 overflow:hidden;max-width:296px;margin:8px 0 2px}
.meter i{display:block;height:100%;background:#519ced}
/* 摄像头那一帧：灰度图，宽度撑满卡片、不拉变形 */
.cam{display:block;width:100%;max-width:296px;height:auto;margin:9px 0 2px;
 border:1px solid var(--border);border-radius:8px;background:var(--plane)}
details{margin-top:12px;border:1px solid var(--border);border-radius:10px;background:var(--surface)}
summary{cursor:pointer;padding:8px 12px;font-size:11px;color:var(--ink2)}
details pre{margin:0;padding:0 12px 12px;max-height:50vh;overflow:auto;font-size:11px;
 line-height:1.5;white-space:pre-wrap;word-break:break-all;
 font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
footer{color:var(--ink2);font-size:10.5px;margin-top:12px}
footer a{color:var(--ink2)}
"#;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Work,
    Debug,
}

/// 页面上那段 JS。
///
/// ⭐⭐ **为什么不再用整页刷新（`<meta refresh>`）**：
///    ① 整页刷新会**打断阅读、丢滚动位置**，日志还会跳；
///    ② 更讨厌的是 —— **点一个按钮（比如"录音"）跳走再回来，页面就回到初始态**
///       （用户的原话："我点某个按钮，一刷新就会回到初始态"）。
///    → 所以改成：**局部换内容**（`innerHTML` 换掉那一块），页面不动。
///      ⭐ 而且按钮也走 fetch 触发，**不跳页**，所以模式和滚动位置都留着。
///
/// ⚠️ 它是**原生 JS、无依赖**（同 webd 的零依赖原则）：只用 fetch + innerHTML。
///    没有 JS 时页面**仍然是完整的**（服务端渲染好的），只是不会自动更新 ——
///    按钮还是普通链接，照常能用。
const JS: &str = r#"
(function () {
  var el = document.getElementById('live');
  var api = el.dataset.api;            // 当前模式对应的片段接口
  var timer = null;

  // ⭐ 默认值由服务端注入（WEB_DEFAULT_RATE）—— 一个数只有一处定义，
  //    不会出现"服务端以为是 5 秒、JS 里写死 3 秒"这种对不上。
  function rate() {
    var d = window.WEB_DEFAULT_RATE || 5;
    return +(localStorage.getItem('webd.rate') || d);
  }

  function tick() {
    // ⚠️ **每次都从 dataset 现读** —— 切了子菜单之后 api 会变，
    //    在初始化时读一次（闭包捕获）就会一直刷老那一组。
    var api = el.dataset.api;
    fetch(api, { cache: 'no-store' })
      .then(function (r) { return r.ok ? r.text() : null; })
      .then(function (t) { if (t !== null) el.innerHTML = t; })
      .catch(function () { /* 板子忙/断线：这一拍不更新，下一拍再来 */ });
  }

  function schedule() {
    if (timer) clearInterval(timer);
    timer = setInterval(tick, rate() * 1000);
  }

  window.setRate = function (v) {
    localStorage.setItem('webd.rate', v);
    schedule();
  };

  // ⭐ 动作按钮：fetch 触发 + 立刻刷一次，**不跳页**（跳页 = 回到初始态）
  window.act = function (a) {
    fetch(a.getAttribute('href'), { cache: 'no-store' })
      .then(function () { setTimeout(tick, 400); });
    return false;
  };

  // ⭐ 调试模式的子菜单：切过去就只刷那一组。
  //    链接本身是 `href="/debug?g=…"` —— **没 JS 时它就是普通跳转**（照样能用）。
  window.tab = function (a) {
    var api = a.getAttribute('data-api');
    fetch(api, { cache: 'no-store' })
      .then(function (r) { return r.ok ? r.text() : null; })
      .then(function (t) {
        if (t !== null) {
          el.innerHTML = t;
          el.dataset.api = api;      // ⭐ 之后每拍只刷这一组
        }
      });
    return false;
  };

  var sel = document.getElementById('rate');
  if (sel) sel.value = String(rate());
  schedule();
  // 先等页面画完再开始轮询，避免一上来就抢带宽
  window.addEventListener('load', function () { setTimeout(tick, 200); });
})();
"#;

fn page_shell(mode: Mode, inner: &str) -> String {
    let host = html_escape(&read_trim("/etc/hostname"));
    let kern = html_escape(&read_trim("/proc/sys/kernel/osrelease"));
    let (w_on, d_on, api) = match mode {
        Mode::Work => (" class=\"on\"", "", "/api/work"),
        Mode::Debug => ("", " class=\"on\"", "/api/debug"),
    };
    let mut h = String::with_capacity(8192 + inner.len());
    h.push_str("<!doctype html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\n");
    h.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n");
    // ⚠️ 这里【故意没有】meta refresh —— 整页刷新已经换掉了，见 JS 那段注释
    h.push_str(&format!(
        "<title>webd · {host}</title>\n<style>{CSS}</style></head><body><div class=\"wrap\">\n"
    ));
    h.push_str(&format!(
        "<header><h1>webd</h1><span class=\"sub\">{host} · {kern}</span>\
         <span class=\"spacer\"></span>\
         <label class=\"rate\">刷新 <select id=\"rate\" onchange=\"setRate(this.value)\">\
           <option value=\"1\">1 秒</option><option value=\"2\">2 秒</option>\
           <option value=\"5\">5 秒</option><option value=\"10\">10 秒</option>\
           <option value=\"30\">30 秒</option></select></label>\
         <nav class=\"tabs\"><a{w_on} href=\"/\">工作</a><a{d_on} href=\"/debug\">调试</a></nav></header>\n"
    ));
    // ⭐ 只有这一块会被换掉 —— 头、尾、模式、滚动位置都不动
    h.push_str(&format!("<div id=\"live\" data-api=\"{api}\">\n{inner}\n</div>\n"));
    h.push_str(
        "<footer>局域网明文（Basic 认证）· 别暴露到公网\
         <noscript> · ⚠️ 没开 JS：页面不会自动更新，手动刷新即可</noscript></footer>\n",
    );
    h.push_str(&format!(
        "<script>window.WEB_DEFAULT_RATE={REFRESH_SECS};</script>\n<script>{JS}</script>\n"
    ));
    h.push_str("</div></body></html>");
    h
}

/// **工作模式**：每模块一行，一屏看完 —— 只回答"这台机器现在正不正常"。
fn render_work() -> String {
    page_shell(Mode::Work, &render_work_rows())
}

/// 工作模式那几行的**片段**（局部刷新换的就是这一块）。
fn render_work_rows() -> String {
    let panels = build_panels();
    let mut rows = String::new();
    for p in &panels {
        rows.push_str(&format!(
            "<div class=\"wrow\">\
               <span class=\"dot {cls}\">{ic}</span>\
               <span class=\"wname\">{title}</span>\
               <span class=\"wbus\">{bus}</span>\
               <span class=\"wstate {cls}\">{stext}</span>\
               <span class=\"wval\">{val}</span>\
             </div>",
            cls = p.state.cls(),
            ic = p.state.icon(),
            title = html_escape(&p.title),
            bus = p.bus,
            stext = p.state.text(),
            val = html_escape(&p.summary),
        ));
    }
    format!("<div class=\"work\">\n{rows}</div>")
}

/// 一个组里**最坏的状态** —— 子菜单标签上那个点用它。
///
/// ⭐ 这是"分组视图"的**必要配套**：当屏幕上只看得到选中的那一组时，
///    **别的组出了问题必须还能在某处看见** ——
///    否则"更清晰"就变成了"看不见"，那是拿可见性换整洁，不划算。
fn group_state(panels: &[Panel], g: Group) -> State {
    // ⚠️ 起点是 **Muted 不是 Good**（测试抓出来的）：
    //    从 Good 起折叠的话，"这一组全是【未接入】"会报成 **正常** —— 那是骗人的。
    //    Muted 在 worst() 里排在 Good 之下（行级合并需要那样），
    //    所以这里从 Muted 起：全未接入 → Muted ✓；有一个正常 → Good ✓。
    panels
        .iter()
        .filter(|p| p.group == g)
        .fold(State::Muted, |acc, p| acc.worst(p.state))
}

/// 子菜单标签栏（每组带一个状态点 + 文字）。
fn render_subtabs(panels: &[Panel], cur: Group) -> String {
    let mut s = String::from("<nav class=\"subtabs\">");
    for g in Group::ALL {
        let st = group_state(panels, g);
        let on = if g == cur { " class=\"on\"" } else { "" };
        s.push_str(&format!(
            "<a{on} href=\"/debug?g={key}\" data-api=\"/api/debug?g={key}\" onclick=\"return tab(this)\">\
             <span class=\"dot {cls}\">{ic}</span>{title}\
             <span class=\"sstate {cls}\">{stext}</span></a>",
            key = g.key(),
            cls = st.cls(),
            ic = st.icon(),
            title = g.title(),
            stext = st.text(),
        ));
    }
    s.push_str("</nav>");
    s
}

/// **调试模式**：卡片 + 原始值 + 判据 + 动作 —— 独立测任何一个模块。
/// `g` 是当前选中的子菜单：**只渲染那一组**（也意味着别组的数据不刷新）。
fn render_debug(g: Group) -> String {
    let log = format!(
        "<details><summary>日志 · /var/log/syslog 最后 {LOG_LINES} 行（点开）</summary>\
         <pre>{}</pre></details>",
        html_escape(&tail(SYSLOG, LOG_LINES))
    );
    // ⚠️ 日志**不参与自动刷新**（200 行每一次都传一遍太浪费，而且会打断阅读）——
    //    它只在打开页面时抓一次，要看新的就手动刷。
    page_shell(Mode::Debug, &format!("{}\n{log}", render_debug_cards(g)))
}

/// 调试模式那一组卡片的**片段**（不含日志）。
fn render_debug_cards(g: Group) -> String {
    let panels = build_panels();
    let tabs = render_subtabs(&panels, g);
    let mut cards = String::new();
    for p in panels.iter().filter(|p| p.group == g) {
        let mut rows = String::new();
        for r in &p.rows {
            let dot = match r.state {
                Some(s) => format!(
                    "<span class=\"dot {} {}\">{}</span>",
                    s.cls(),
                    s.cls(),
                    s.icon()
                ),
                None => String::new(),
            };
            let hint = match r.hint {
                Some(x) => format!("<span class=\"hint\">{}</span>", html_escape(x)),
                None => String::new(),
            };
            rows.push_str(&format!(
                "<div class=\"row\"><span class=\"k\">{}</span><span class=\"v\">{}{}{}</span></div>",
                html_escape(&r.label),
                dot,
                html_escape(&r.value),
                hint
            ));
        }
        let acts: String = p
            .actions
            .iter()
            .map(|a| {
                if !a.on {
                    format!("<span class=\"btn off\">{}</span>", a.label)
                } else if a.nav {
                    // ⭐ 导航/下载类：**什么都不加**。加了 onclick 就下不来了。
                    format!("<a class=\"btn\" href=\"{}\">{}</a>", a.href, a.label)
                } else {
                    // ⭐ 动作类：走 fetch、不跳页（跳页会把模式/滚动位置全丢掉）。
                    //    href 留着当无 JS 的退路。
                    format!(
                        "<a class=\"btn\" href=\"{}\" onclick=\"return act(this)\">{}</a>",
                        a.href, a.label
                    )
                }
            })
            .collect();
        let acts = if acts.is_empty() {
            String::new()
        } else {
            format!("<div class=\"acts\">{acts}</div>")
        };
        let body = p.body.clone().unwrap_or_default();
        let note = match &p.note {
            Some(n) => format!("<p class=\"cnote\">{}</p>", html_escape(n)),
            None => String::new(),
        };
        cards.push_str(&format!(
            "<section class=\"card\">\
               <div class=\"chead\">\
                 <span class=\"dot {cls}\">{ic}</span><b>{title}</b>\
                 <span class=\"chip\">{bus}</span>\
                 <span class=\"cstate {cls}\">{stext}</span>\
               </div>\
               <div class=\"rows\">{rows}</div>{body}{acts}{note}\
             </section>\n",
            cls = p.state.cls(),
            ic = p.state.icon(),
            title = html_escape(&p.title),
            bus = p.bus,
            stext = p.state.text(),
        ));
    }
    // ⚠️ 这里**只返回卡片**，不套 page_shell —— 它是给局部刷新用的片段。
    //    （踩过：改名时把原来的 page_shell 调用留在里面了，于是
    //      `/api/debug` 每次返回**整页**，而 JS 把整页塞进 #live ——
    //      页面上就出现了两个页头。**"片段"和"整页"必须泾渭分明。**）
    format!("{tabs}\n<div class=\"grid\">\n{cards}</div>")
}

fn render_log_fragment() -> String {
    format!("<pre class=\"log\">{}</pre>", html_escape(&tail(SYSLOG, LOG_LINES)))
}

// ── 测试 ────────────────────────────────────────────────────────
// ⭐ 存在的理由：上一版有【两个 bug】（整行转小写毁了 base64、解码器 buf 溢出），
//    而它们都在**纯函数**里 —— `cargo test` 在宿主机上就能抓到，
//    **根本不用部署到板子上**。这就是"能离线验的就别上板"。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_解得出凭据() {
        // "k:pass" 的 base64 是 "azpwYXNz"
        assert_eq!(b64_decode("azpwYXNz").unwrap(), b"k:pass".to_vec());
    }

    #[test]
    fn base64_长串也不会溢出() {
        // 回归测试：旧版 buf 不掩位，长度一上来就溢出 u32（release 下静默回绕）
        // "user:password" 这种长度必须也对
        let enc = "dXNlcjpwYXNzd29yZA==";
        assert_eq!(b64_decode(enc).unwrap(), b"user:password".to_vec());
    }

    #[test]
    fn base64_补位等于号被忽略() {
        assert_eq!(b64_decode("YQ==").unwrap(), b"a".to_vec());
        assert_eq!(b64_decode("YWI=").unwrap(), b"ab".to_vec());
        assert_eq!(b64_decode("YWJj").unwrap(), b"abc".to_vec());
    }

    #[test]
    fn base64_大小写敏感() {
        // ⚠️ 这条是给"整行转小写"那个 bug 立的碑
        assert_ne!(b64_decode("azpwYXNz").unwrap(), b64_decode("azpwyxnz").unwrap());
    }

    #[test]
    fn 头名大小写无关但值不动() {
        // 模拟 check_auth 里的头解析
        let h = "Authorization: Basic azpwYXNz";
        let (name, value) = h.split_once(':').unwrap();
        assert!(name.eq_ignore_ascii_case("authorization"));
        assert_eq!(value.trim(), "Basic azpwYXNz"); // ← 值必须原样，不能转小写
    }

    #[test]
    fn html_转义挡住注入() {
        assert_eq!(html_escape("<script>&"), "&lt;script&gt;&amp;");
    }

    // ── ToF ─────────────────────────────────────────────────────
    /// 造一行和 tofd.c 写出来的一模一样的数据
    fn fake_line(valid_idx: &[usize], mm: i32) -> String {
        let d: Vec<String> = (0..64)
            .map(|i| if valid_idx.contains(&i) { mm.to_string() } else { "0".into() })
            .collect();
        let s: Vec<String> = (0..64)
            .map(|i| if valid_idx.contains(&i) { "5".into() } else { "255".into() })
            .collect();
        format!(
            "ts=1733000000000 valid={} min={} max={} avg={} d={} s={}",
            valid_idx.len(), mm, mm, mm,
            d.join(","), s.join(",")
        )
    }

    #[test]
    fn 解析_todf_那一行() {
        let st = tof_parse(&fake_line(&[0, 1, 2], 250));
        match st {
            TofState::Ok(f) => {
                assert_eq!(f.valid, 3);
                assert_eq!(f.dist.len(), 64);
                assert_eq!(f.status.len(), 64);
                assert_eq!(f.dist[0], 250);
                assert_eq!(f.dist[10], 0);
                assert_eq!(f.status[0], 5);
                assert_eq!(f.status[10], 255);
                assert_eq!(f.min_mm, 250);
            }
            _ => panic!("应该解析成功"),
        }
    }

    #[test]
    fn 解析_错误行() {
        match tof_parse("ts=1733 error=no-sensor") {
            TofState::Err(e) => assert_eq!(e, "no-sensor"),
            _ => panic!("应该报错"),
        }
    }

    #[test]
    fn 解析_空的和残缺的() {
        assert!(matches!(tof_parse(""), TofState::Missing));
        assert!(matches!(tof_parse("   "), TofState::Missing));
        // 只有半行（写到一半就断了）——不能被当成好数据
        assert!(matches!(tof_parse("ts=1 valid=2 d=1,2,3"), TofState::Err(_)));
    }

    #[test]
    fn 有效格的判据() {
        assert!(tof_cell_valid(5));    // 有效
        assert!(tof_cell_valid(6));
        assert!(!tof_cell_valid(255)); // 无数据
        assert!(!tof_cell_valid(0));   // 无目标
    }

    #[test]
    fn 配色是顺序型且不越界() {
        // 近处亮、远处暗 —— 顺序型（单色深浅），不是彩虹
        assert_eq!(tof_color(0), "#84b9f3");
        assert_eq!(tof_color(TOF_SCALE_MM as i32 + 9999), "#1757ac");
        // ⚠️ 最暗的一步不能比 #1757ac 更深，否则和 #191919 的底色分不开
        for mm in [0, 100, 500, 1000, 2000, 5000] {
            let c = tof_color(mm);
            assert!(c.starts_with('#'), "应该是颜色");
            assert_ne!(c, "#191919", "不能和底色一样");
        }
    }

    // ── 麦克风电平 ───────────────────────────────────────────────
    #[test]
    fn 解析_audio_那一行() {
        let a = audio_parse("ts=1733000000000 peak=1234 rms=456.7 dbfs=-37.1 n=32000")
            .expect("应该解析成功");
        assert_eq!(a.peak, 1234);
        assert_eq!(a.rms, 456.7);
        assert_eq!(a.dbfs, -37.1);
        assert_eq!(a.n, 32000);
    }

    #[test]
    fn 解析_audio_坏数据不误判() {
        assert!(audio_parse("").is_none());
        assert!(audio_parse("   ").is_none());
        // ⚠️ n=0 表示"这一块没采到样本"——不能被当成一个有效的安静读数
        assert!(audio_parse("ts=1 peak=0 rms=0 dbfs=-99 n=0").is_none());
    }

    // ── IMU ─────────────────────────────────────────────────────
    /// ⭐ 回归测试：给一个真 bug 立的碑。
    ///
    /// 第一版 `imu_find` 在循环里用了 `.ok()?` —— 意思是"**这个条目读不到就整个放弃**"。
    /// 而 /sys/bus/iio/devices/ 里有个 `iio_sysfs_trigger`，没有 name 文件；
    /// 读到它就把搜索中断了，后面那个真设备永远找不到。
    ///
    /// ⚠️ 这个测试不是 100% 确定的：readdir 顺序由文件系统决定。
    ///    所以这里**先造坏条目**（多数文件系统按创建顺序返回小目录），
    ///    并造好几个 —— 有 bug 的版本大概率会红。
    #[test]
    fn 找设备时坏条目不该让整个搜索放弃() {
        let base = std::env::temp_dir().join(format!("webd-imu-regress-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        // 先造几个"没有 name 文件"的条目 —— 就是 iio_sysfs_trigger 那种
        for i in 0..8 {
            fs::create_dir_all(base.join(format!("bad{i}"))).unwrap();
        }
        // 再造真设备
        let dev = base.join("good_device");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("name"), "bmi088-accel\n").unwrap();
        fs::write(dev.join("in_accel_scale"), "0.001794\n").unwrap();

        let got = imu_find_in(base.to_str().unwrap());
        let _ = fs::remove_dir_all(&base);

        let (path, scale) = got.expect("应该找到 —— 坏条目不该让整个搜索放弃");
        assert!(path.ends_with("good_device"), "找错了：{path}");
        assert!((scale - 0.001794).abs() < 1e-9);
    }

    #[test]
    fn 一个设备都没有就返回_none() {
        let base = std::env::temp_dir().join(format!("webd-imu-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let got = imu_find_in(base.to_str().unwrap());
        let _ = fs::remove_dir_all(&base);
        assert!(got.is_none());
    }

    #[test]
    fn 模长就用勾股定理() {
        let a = ImuReading { x: 3.0, y: 4.0, z: 0.0 };
        assert!((a.magnitude() - 5.0).abs() < 1e-9);
        // 静止时应当等于重力 —— 这条是页面上的自检判据
        let g = ImuReading { x: 0.0, y: 0.0, z: -G_STANDARD };
        assert!((g.magnitude() - G_STANDARD).abs() < 1e-9);
    }

    #[test]
    fn 倾角_重力朝下就是零度() {
        let a = ImuReading { x: 0.0, y: 0.0, z: -G_STANDARD };
        let (p, r) = a.tilt_deg();
        assert!(p.abs() < 1e-6, "俯仰应为 0，实际 {p}");
        assert!(r.abs() < 1e-6, "横滚应为 0，实际 {r}");
    }

    #[test]
    fn 倾角_重力朝侧面就是九十度() {
        let a = ImuReading { x: -G_STANDARD, y: 0.0, z: 0.0 };
        let (_p, r) = a.tilt_deg();
        assert!((r - 90.0).abs() < 1e-6, "横滚应为 +90，实际 {r}");
    }

    #[test]
    fn 倾角_零向量不panic() {
        // ⚠️ 除以零会出 NaN，页面上就变成 "NaN°" —— 挡掉
        let a = ImuReading { x: 0.0, y: 0.0, z: 0.0 };
        let (p, r) = a.tilt_deg();
        assert_eq!((p, r), (0.0, 0.0));
    }

    // ── IMU · 陀螺仪 ─────────────────────────────────────────────
    /// ⭐ 回归测试：陀螺仪的量程文件是 `in_anglvel_scale`，**不是** `in_accel_scale`。
    /// 两者的兜底都是 1.0 —— 传错文件名**不会报错**，只会让读数差几千倍。
    /// 这里两个文件都造上、值不一样，看它取的是哪个。
    #[test]
    fn 陀螺仪取的是_anglvel_scale_不是_accel_scale() {
        let base = std::env::temp_dir().join(format!("webd-gyro-scale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let dev = base.join("gyro_dev");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("name"), "bmg160\n").unwrap();
        fs::write(dev.join("in_anglvel_scale"), "0.000266\n").unwrap();
        fs::write(dev.join("in_accel_scale"), "0.001794\n").unwrap();

        let got = gyro_find_in(base.to_str().unwrap());
        let _ = fs::remove_dir_all(&base);

        let (path, scale) = got.expect("应该找到陀螺仪");
        assert!(path.ends_with("gyro_dev"), "找错了：{path}");
        assert!((scale - 0.000266).abs() < 1e-12, "取错了量程：{scale}");
    }

    #[test]
    fn 名字不对就不该认() {
        // 加速度计那个设备**不能**被当成陀螺仪 —— 两者在同一个目录族里
        let base = std::env::temp_dir().join(format!("webd-gyro-name-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let dev = base.join("accel_dev");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("name"), "bmi088-accel\n").unwrap();
        fs::write(dev.join("in_accel_scale"), "0.001794\n").unwrap();

        let got = gyro_find_in(base.to_str().unwrap());
        let _ = fs::remove_dir_all(&base);
        assert!(got.is_none(), "加速度计不该被当成陀螺仪");
    }

    #[test]
    fn 角速度换成度每秒() {
        // 1 rad/s = 57.2958 °/s —— 换算错了页面上的数就整体偏，但"看着还是有数"
        let w = GyroReading { x: 1.0, y: 0.0, z: 0.0 };
        let (dx, dy, dz) = w.dps();
        assert!((dx - 57.29578).abs() < 1e-4, "实际 {dx}");
        assert_eq!((dy, dz), (0.0, 0.0));
        // 模长也是同一个物理量：3-4-5 那组
        let w = GyroReading { x: 0.0, y: 0.0, z: 0.0 };
        assert_eq!(w.magnitude(), 0.0);
        let w = GyroReading { x: 3.0, y: 4.0, z: 0.0 };
        assert!((w.magnitude() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn 陀螺仪静止判据() {
        // ⭐ 判据本身就是"自然界有已知答案"：静止 = 0
        assert_eq!(gyro_verdict(0.0).0, State::Good);
        // 实测静止噪声约 0.3 °/s —— 必须落在 good 里，否则页面会一直报黄
        assert_eq!(gyro_verdict(0.3).0, State::Good);
        assert_eq!(gyro_verdict(GYRO_REST_DPS - 0.01).0, State::Good);
        // 过门槛就不是"静止"了
        assert_eq!(gyro_verdict(GYRO_REST_DPS + 0.01).0, State::Warning);
        assert_eq!(gyro_verdict(300.0).0, State::Warning);
        // ⚠️ 一个容易写错的地方：静止判据是 **<**，负角速度取绝对值后同样成立
        //    （模长天然非负，所以这里只需要确认 0 那一侧）
        assert_eq!(gyro_verdict(-0.0).0, State::Good);
    }

    // ── 面板模型 ─────────────────────────────────────────────────
    #[test]
    fn 状态合并是取更严重的那个() {
        // ⭐ 工作模式每模块只有一个健康位 —— 合并规则写错，页面就会"报喜不报忧"
        assert_eq!(State::Good.worst(State::Warning), State::Warning);
        assert_eq!(State::Warning.worst(State::Good), State::Warning);
        assert_eq!(State::Good.worst(State::Critical), State::Critical);
        assert_eq!(State::Critical.worst(State::Good), State::Critical);
        assert_eq!(State::Warning.worst(State::Serious), State::Serious);
        // ⚠️ "未接入"排在正常【之下】—— 它不该把整块面板判成故障
        assert_eq!(State::Good.worst(State::Muted), State::Good);
        assert_eq!(State::Muted.worst(State::Good), State::Good);
    }

    #[test]
    fn 状态是三重编码_不是只有颜色() {
        // ⚠️ 规范：状态不能只靠颜色表意（色盲/打印要读得出来）
        for s in [
            State::Good,
            State::Warning,
            State::Serious,
            State::Critical,
            State::Muted,
            State::Busy,
        ] {
            assert!(!s.icon().is_empty(), "每种状态都要有图标");
            assert!(!s.text().is_empty(), "每种状态都要有文字");
            assert!(!s.cls().is_empty());
        }
        // 图标要和颜色对得上（别把"故障"画成绿点）
        assert_eq!(State::Critical.icon(), "■");
        assert_eq!(State::Good.icon(), "●");
    }

    #[test]
    fn 工作模式一模块一行_且带那个关键数() {
        let panels = build_panels();
        // 每个模块都要有：标题、总线标签、状态、**一个关键数**（工作模式那一行）
        for p in &panels {
            assert!(!p.title.is_empty());
            assert!(!p.bus.is_empty(), "{} 没有总线标签", p.title);
            assert!(!p.summary.is_empty(), "{} 没有工作模式的关键数", p.title);
        }
        // ⭐ 这几块必须都在（"全面"）—— 少一块就是覆盖有洞
        let titles: Vec<&str> = panels.iter().map(|p| p.title.as_str()).collect();
        for want in ["SoC", "加速器", "音频", "头部 IMU", "ToF", "机身 IMU", "舵机"] {
            assert!(
                titles.iter().any(|t| t.contains(want)),
                "面板里少了「{want}」：{titles:?}"
            );
        }
    }

    #[test]
    fn 灰度_bmp_的头和大小都对() {
        // 造一个 4×2 的小图：第一行暗 [10,20,30,40]，第二行亮 [50,60,70,80]
        let y: Vec<u8> = vec![10, 20, 30, 40, 50, 60, 70, 80];
        let b = nv12_y_to_bmp(&y, 4, 2);
        assert_eq!(&b[0..2], b"BM", "要 BM 开头");
        // 大小 = 14 文件头 + 40 DIB + 1024 调色板 + 4×2 像素（4 已对齐）
        assert_eq!(b.len(), 54 + 1024 + 8);
        assert_eq!(u32::from_le_bytes([b[2], b[3], b[4], b[5]]) as usize, b.len());
        assert_eq!(u16::from_le_bytes([b[28], b[29]]), 8, "每像素 8 位");
        assert_eq!(i32::from_le_bytes([b[18], b[19], b[20], b[21]]), 4, "宽");
        assert_eq!(i32::from_le_bytes([b[22], b[23], b[24], b[25]]), 2, "高");
        // ⚠️ 自下而上：**源图最后一行先存**。
        //    注意像素会被"自动提亮"查表改过，所以这里只比**大小关系**、不比死值。
        let px = &b[54 + 1024..];
        assert!(
            px[0] > px[4],
            "文件里先存的应该是源图最后那行（更亮的那行）：{px:?}"
        );
    }

    #[test]
    fn 自动提亮_把暗帧拉开_但不被单个亮点击穿() {
        // 一帧几乎全暗（10..20），只有一个热像素 255
        let mut y: Vec<u8> = (0..1000).map(|i| 10 + (i % 11) as u8).collect();
        y.push(255);
        let lut = auto_levels_lut(&y);
        // ⚠️ 分位数：那个 255 只占 0.1%，不该把整幅图压扁 →
        //    暗处（~10）应当被压到接近 0，亮处（~20）拉到接近 255
        assert!(lut[10] < 20, "最暗那档该被压到很低，实际 {}", lut[10]);
        assert!(lut[20] > 235, "较亮那档该被拉到接近白，实际 {}", lut[20]);
        // ⭐ gamma：中点必须**高于线性拉伸的 127** —— 这就是"把暗部抬起来"
        //    （实测那帧光做线性拉伸，均值反而从 19.9 掉到 12.2，画面还是黑的）
        assert!(
            lut[15] > 150,
            "gamma 要把中点抬到线性之上（>150），实际 {}",
            lut[15]
        );
        // 单调不减（别把图拉出负片效果）
        for i in 1..256 {
            assert!(lut[i] >= lut[i - 1], "查找表必须单调不减：{i}");
        }
    }

    #[test]
    fn 自动提亮_纯色帧不能除零() {
        // 一整帧同一个值（死黑）：hi 会等于 lo → 不能崩、不能出 NaN
        let y = vec![16u8; 640];
        let lut = auto_levels_lut(&y);
        assert_eq!(lut.len(), 256);
        assert_eq!(lut[16], 0, "该值以下全黑");
        assert_eq!(lut[255], 255);
    }

    #[test]
    fn 灰度_bmp_行要四字节对齐() {
        // 宽 3 → 每行要补 1 个字节到 4
        let y: Vec<u8> = vec![1, 2, 3, 4, 5, 6];
        let b = nv12_y_to_bmp(&y, 3, 2);
        assert_eq!(b.len(), 54 + 1024 + 4 * 2, "行要补齐到 4 的倍数");
        // ⚠️ 补齐的那个字节必须是 0（**不能是像素**）——
        //    不然右边会多出一条假的竖线。每行第 4 个位置分别是第 3、第 7 个字节。
        let px = &b[54 + 1024..];
        assert_eq!(px[3], 0, "第一行尾部的补齐字节");
        assert_eq!(px[7], 0, "第二行尾部的补齐字节");
    }

    #[test]
    fn 图片要内联_所以得有_base64_编码器() {
        // ⚠️ 这条是给"破图"那个坑立的碑：`<img src="/cam.bmp">` 是**子资源请求**，
        //    浏览器不会把页面 URL 里的凭据转发给它 → 401 → 破图。
        //    → 改成 data URI，就需要一个编码器（原来只有解码器）。
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"a"), "YQ==");
        assert_eq!(b64_encode(b"ab"), "YWI=");
        assert_eq!(b64_encode(b"abc"), "YWJj");
        // ⭐ 往返一致：拿解码器验编码器（同一套字母表，最硬的验法）
        for s in ["", "a", "ab", "abc", "k:pass", "user:password", "\u{4f60}\u{597d}"] {
            assert_eq!(
                b64_decode(&b64_encode(s.as_bytes())).unwrap(),
                s.as_bytes().to_vec(),
                "往返不一致：{s}"
            );
        }
    }

    #[test]
    fn 抽样缩图_尺寸和内容都对() {
        // 4×4 的 Y 平面，每个像素值 = 行号
        let y: Vec<u8> = (0..4).flat_map(|r| std::iter::repeat(r as u8).take(4)).collect();
        let (out, w, h) = half_scale(&y, 4, 4);
        assert_eq!((w, h), (2, 2));
        // 隔点抽：取第 0、2 行 × 第 0、2 列 → 行号 0,0,2,2
        assert_eq!(out, vec![0, 0, 2, 2]);
    }

    #[test]
    fn 解析摄像头状态那行() {
        let s = cam_status_parse("ts=1796 state=idle ok=1 w=640 h=480 bytes=460800 mean=87 var=1204")
            .expect("应该解析成功");
        assert_eq!(s.state, "idle");
        assert_eq!((s.w, s.h), (640, 480));
        assert_eq!(s.bytes, 460800);
        assert_eq!(s.var, 1204.0);
        assert_eq!(s.ok, Some(true));
        assert!(cam_status_parse("").is_none());
        assert!(cam_status_parse("   ").is_none());
        // 没有 state 就是残缺的一行，不能当成"空闲"
        assert!(cam_status_parse("ts=1 ok=1").is_none());
    }

    #[test]
    fn 摄像头方差判据_死色和真画面要分开() {
        // ⭐ 判据：Y 平面空间方差 —— "节点在"不算数，"有结构"才算
        let flat = cam_status_parse("ts=1 state=idle ok=1 w=640 h=480 var=0.4").unwrap();
        assert!(flat.var < CAM_FLAT_VAR, "一片纯色要落进「没成像」那一档");
        let real = cam_status_parse("ts=1 state=idle ok=1 w=640 h=480 var=1204").unwrap();
        assert!(real.var >= CAM_FLAT_VAR, "真实场景要落进「有结构」那一档");
    }

    /// ⭐⭐ 这条是给一个**真踩过的坑**立的碑：
    /// 改名时把原来的 `page_shell(...)` 留在了片段函数里，于是：
    ///   `/api/debug` → 返回**整页** → JS 把整页塞进 `#live`
    ///   → 页面上出现**两个页头**，而且每次刷新又套一层。
    /// ⚠️ 这类"片段/整页混了"的 bug **不会报错**，只会越长越歪 ——
    ///    所以用测试钉住：片段里不许有 `<html>`/`<header>`。
    #[test]
    fn 片段接口只能给片段_不许带整页的壳() {
        for g in Group::ALL {
            let cards = render_debug_cards(g);
            assert!(cards.contains("<section class=\"card\""), "该有卡片");
            for bad in ["<!doctype", "<html", "<header", "id=\"live\"", "<style"] {
                assert!(
                    !cards.to_lowercase().contains(&bad.to_lowercase()),
                    "调试片段（{}）里不该出现 {bad}",
                    g.key()
                );
            }
        }
        let rows = render_work_rows();
        assert!(rows.contains("class=\"wrow\""), "该有行");
        for bad in ["<!doctype", "<html", "<header", "id=\"live\"", "<style"] {
            assert!(
                !rows.to_lowercase().contains(&bad.to_lowercase()),
                "工作片段里不该出现 {bad}"
            );
        }
    }

    fn 假面板(g: Group, s: State) -> Panel {
        Panel {
            group: g,
            title: "假面板".into(),
            bus: "x".into(),
            state: s,
            summary: "x".into(),
            rows: vec![],
            actions: vec![],
            body: None,
            note: None,
        }
    }

    /// ⭐⭐ 两个一起测，因为它们是**同一件事的两半**：
    ///  ① 只看得到选中的那一组（"更清晰"）；
    ///  ② 但**别组的问题必须还能在子菜单标签上看见** ——
    ///     否则"更清晰"就变成了"看不见"，那是拿可见性换整洁。
    #[test]
    fn 调试模式按组渲染_但别组的状态要在标签上看得见() {
        let panels = build_panels();
        for g in Group::ALL {
            let html = render_debug_cards(g);
            // ① 卡片数量 == 这一组的面板数（一个不多、一个不少）
            let want = panels.iter().filter(|p| p.group == g).count();
            let got = html.matches("<section class=\"card\"").count();
            assert_eq!(got, want, "{} 组的卡片数不对", g.key());
            assert!(want > 0, "{} 组一个面板都没有（那是分组写错了）", g.key());
            // ② 三个标签都在（含没选中的那两个，带它们自己的状态点）
            for t in Group::ALL {
                assert!(html.contains(t.key()), "标签栏缺 {}", t.key());
            }
        }
    }

    #[test]
    fn 标签上的点是那一组最坏的状态() {
        let panels = vec![
            假面板(Group::Soc, State::Good),
            假面板(Group::Hat, State::Critical),
            假面板(Group::Hat, State::Good),
            假面板(Group::Bus, State::Muted),
        ];
        assert_eq!(group_state(&panels, Group::Soc), State::Good);
        assert_eq!(group_state(&panels, Group::Hat), State::Critical); // 取最坏
        assert_eq!(group_state(&panels, Group::Bus), State::Muted);
        // ⚠️ 空组不能崩，也**不能报"正常"** —— 一个面板都没有，凭什么说正常？
        assert_eq!(group_state(&[], Group::Soc), State::Muted);
        // 全是"未接入"的组也只能报"未接入"，不能报"正常"
        let only_muted = vec![假面板(Group::Bus, State::Muted)];
        assert_eq!(group_state(&only_muted, Group::Bus), State::Muted);
    }

    #[test]
    fn 页面文案不许写成说明书() {
        // ⛔ 硬规矩：note 最多一行、而且都不长 —— 上一版就是被写成了说明书。
        //    解释、原理、坑 —— 一律进 docs/。
        for p in &build_panels() {
            if let Some(n) = &p.note {
                assert!(n.chars().count() <= 48, "{} 的说明太长了（{} 字）：{n}", p.title, n.chars().count());
                assert!(!n.contains('\n'), "{} 的说明不能换行", p.title);
            }
            for r in &p.rows {
                if let Some(h) = r.hint {
                    assert!(h.chars().count() <= 30, "{} 的行内说明太长：{h}", r.label);
                }
            }
        }
    }

    // ── IMU · 机身（busd 写的那一行）──────────────────────────────
    #[test]
    fn 解析机身_imu_那一行() {
        let line = "ts=1796042707562 ok=1 id=200 gx=-0.008858 gy=0.005803 gz=-0.000611 \
                    quat_zero=0 qx=0.00378 qy=0.00365 qz=0.43506 qw=0.90039 \
                    gxb=0.0033 gyb=-0.0100 gzb=-0.9999";
        let s = body_imu_parse(line).expect("应该解析成功");
        assert_eq!(s.ts_ms, 1796042707562);
        assert!(s.ok);
        assert!((s.gyro[0] + 0.008858).abs() < 1e-9);
        assert!((s.gyro[1] - 0.005803).abs() < 1e-9);
        let q = s.quat.expect("四元数应该解析出来");
        assert!((q[3] - 0.90039).abs() < 1e-6, "w 在最后");
        assert!((s.grav[2] + 0.9999).abs() < 1e-9);
    }

    #[test]
    fn 解析机身_imu_没数据的那种行() {
        let s = body_imu_parse("ts=1 ok=0 id=200 error=no-answer").expect("也要能解析");
        assert!(!s.ok);
        assert_eq!(s.error, "no-answer");
        assert!(body_imu_parse("").is_none());
        assert!(body_imu_parse("   ").is_none());
    }

    /// ⭐ 这条是给参考实现那条硬规矩立的碑：
    /// 三个 half 全 0 = SFLP 还没写表，**不是**"姿态为原点"。
    /// 解析成 Some([0,0,0,0]) 就等于编了一个"直立"出来 —— 那是最坏的谎。
    #[test]
    fn 四元数全零必须解析成_没有_而不是零姿态() {
        let s = body_imu_parse("ts=1 ok=1 quat_zero=1 gx=0 gy=0 gz=0").unwrap();
        assert!(s.quat.is_none(), "全零要变成 None，不能是 [0,0,0,0]");
    }

    #[test]
    fn 体感姿态用的是和头部同一套公式() {
        // 重力笔直朝下 → 俯仰横滚都是 0（和头部那颗的判据一致）
        let g = ImuReading { x: 0.0, y: 0.0, z: -1.0 };
        let (p, r) = g.tilt_deg();
        assert!(p.abs() < 1e-9 && r.abs() < 1e-9, "应当水平：{p} {r}");
        // 重力压向 -x → 横滚 90°，和头部那颗算出来的是同一个约定
        let g = ImuReading { x: -1.0, y: 0.0, z: 0.0 };
        let (_p, r) = g.tilt_deg();
        assert!((r - 90.0).abs() < 1e-9, "实际 {r}");
    }

    #[test]
    fn 新鲜度要能看出来() {
        // ⭐ busd 在 SFLP 没写表时会保留上次好值 —— 所以"值有多旧"必须显示，
        //   否则一个**冻住的**姿态和真的静止长得一模一样。
        assert_eq!(ago_text(1000, 1000), "刚刚");
        assert_eq!(ago_text(1000, 2000), "刚刚");
        assert_eq!(ago_text(0, 999999), "时间戳无效"); // ts 没解析出来时不瞎猜
        assert_eq!(ago_text(-5, 1000), "时间戳无效");
        // 时钟回拨也不能算出负的年龄
        assert_eq!(ago_text(5000, 1000), "刚刚");
        assert_eq!(ago_text(1000, 5000), "4.0 秒前");
        assert_eq!(ago_text(1000, 121000), "2 分前");
    }

    // ── 录音 / 回放 ─────────────────────────────────────────────
    #[test]
    fn 请求行的格式就是给_audiod_的协议() {
        assert_eq!(request_line("rec", 1796), format!("ts=1796 cmd=rec secs={REC_SECS}"));
        assert_eq!(request_line("play", 1796), "ts=1796 cmd=play");
        // ⚠️ 协议里 secs 必须跟着 REC_SECS 走 —— 不然页面上写"录 5 秒"、
        //    实际录 3 秒（或者反过来），而且**两边都不会报错**
        assert!(request_line("rec", 1).contains(&format!("secs={REC_SECS}")));
    }

    #[test]
    fn 解析录音状态那行() {
        let s = audio_status_parse("ts=1796044000000 state=idle cmd=rec ok=1 secs=5 bytes=320044")
            .expect("应该解析成功");
        assert_eq!(s.state, "idle");
        assert_eq!(s.cmd, "rec");
        assert_eq!(s.secs, 5);
        assert_eq!(s.bytes, 320044);
        assert_eq!(s.ok, Some(true));
        assert!(!s.state.is_empty());
    }

    #[test]
    fn 录音状态_失败要说得出原因() {
        let s = audio_status_parse("ts=1 state=idle cmd=play ok=0 error=no-recording").unwrap();
        assert_eq!(s.ok, Some(false));
        assert_eq!(s.error, "no-recording");
        // ⚠️ "还没有录音"和"播放失败"是两回事，别混成一句
        let s2 = audio_status_parse("ts=1 state=idle cmd=play ok=0 error=aplay-failed").unwrap();
        assert_ne!(s.error, s2.error);
    }

    #[test]
    fn 录音状态_空的和残缺的() {
        assert!(audio_status_parse("").is_none());
        assert!(audio_status_parse("   ").is_none());
        // 没有 state 就说明这行不完整 —— 不能当成"idle"
        assert!(audio_status_parse("ts=1 cmd=rec").is_none());
    }

    #[test]
    fn 动作页要能自己跳回首页() {
        // ⭐ 这是"点一次只做一次"的关键：首页每 5 秒自刷，动作不能挂在首页上，
        //    所以动作页必须自己跳回去。
        let h = render_action("🎙 正在录音…", "录 5 秒", 9);
        assert!(h.contains("url=/"), "要有跳回首页的 refresh：{h}");
        assert!(h.contains("content=\"9;"));
        assert!(h.contains("回状态页"));
    }

    #[test]
    fn 电平条的刻度是_db_不是线性() {
        // 满量程 → 100%
        assert!((audio_bar_pct(0.0) - 100.0).abs() < 0.01);
        // 刻度下限 → 0%
        assert!((audio_bar_pct(-60.0) - 0.0).abs() < 0.01);
        // 更安静的也不能是负的
        assert_eq!(audio_bar_pct(-200.0), 0.0);
        // ⭐ 关键：如果是线性刻度，-40dBFS 只有 0.03% 宽 —— 等于看不见。
        //    dB 刻度下它应该是三分之一左右（能看见）。
        let p = audio_bar_pct(-40.0);
        assert!(p > 30.0 && p < 35.0, "dB 刻度下 -40dBFS 应该 ≈33%，实际 {p}");
    }
}
