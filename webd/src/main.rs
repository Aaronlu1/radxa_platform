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

/// 机身 IMU —— 由 **busd**（舵机/IMU 总线守护）写。格式见 board/busd/busd.sh。
///
/// ⭐ **为什么是"读文件"而不是 webd 自己去开 /dev/ttyS2**：
///    读它要先 `stty` 设 1 Mbps，那是"配设备"；而且**那条总线上还挂着 15 个舵机**，
///    以后发动作指令必须有人独占它。所以让 busd 当那个人，webd 保持
///    **只读文件、不碰设备、不起子进程** —— 这条线没破。
const BUS_IMU_FILE: &str = "/run/busd/imu.txt";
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
    let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();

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
        "/" => {
            let body = render_page();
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
        _ => respond(&mut s, 404, "text/plain; charset=utf-8", "not found\n"),
    }
}

fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &str) -> std::io::Result<()> {
    respond_bytes(s, code, ctype, body.as_bytes())
}

/// 回一段**二进制**（WAV 用）。和 respond 的区别只有一处：长度算的是**字节**不是字符。
fn respond_bytes(s: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        404 => "Not Found",
        _ => "OK",
    };
    write!(
        s,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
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

fn render_audio() -> String {
    // ── 上半：实时电平（没数据也要照常显示按钮 —— 按钮不依赖电平）──
    let meter = match audio_read() {
        Some(a) => {
            let pct = audio_bar_pct(a.dbfs);
            // ⭐ 数字和颜色一起给 —— 不靠色条单独表意
            format!(
                "<div class=\"meter\"><i style=\"width:{:.1}%\"></i></div>\
                 <div class=\"tof-meta\">\
                   <span><b>{:.0}</b> dBFS</span>\
                   <span>峰值 <b>{}</b> / 32768</span>\
                   <span>RMS <b>{:.0}</b></span>\
                   <span class=\"hint\">👋 <b>拍一下手</b>，这条应该跳 —— 这样不用耳朵也能确认 mic</span>\
                 </div>",
                pct, a.dbfs, a.peak, a.rms
            )
        }
        None => "<p class=\"tof-note\">⚠️ 没有电平数据（<code>/run/audiod/level.txt</code> 不存在）\
                 —— <code>audiod</code> 起了吗？</p>"
            .into(),
    };

    // ── 下半：录音 / 回放 ──
    let st = fs::read_to_string(AUDIO_STATUS_FILE)
        .ok()
        .and_then(|raw| audio_status_parse(raw.lines().next().unwrap_or("")));

    let busy = st
        .as_ref()
        .map(|s| s.state == "recording" || s.state == "playing")
        .unwrap_or(false);

    // ⚠️ 忙的时候把按钮**变成灰的**（而不是藏起来）—— 藏起来会让人以为"按钮没了"。
    let btn = |href: &str, label: &str, on: bool| -> String {
        if on {
            format!("<a class=\"btn\" href=\"{href}\">{label}</a>")
        } else {
            format!("<span class=\"btn off\">{label}（正在忙）</span>")
        }
    };
    let has_wav = fs::metadata(AUDIO_WAV).map(|m| m.len() > 44).unwrap_or(false);

    let last = match &st {
        None => "<span>还没有录音 —— 点「录音」试试</span>".to_string(),
        Some(s) => {
            let age = ago_text(s.ts_ms, now_ms());
            match (s.state.as_str(), s.ok) {
                ("recording", _) => format!("<span class=\"busy\">🎙 正在录 {} 秒…</span>", s.secs),
                ("playing", _) => "<span class=\"busy\">🔊 正在回放…</span>".to_string(),
                (_, Some(true)) if s.cmd == "rec" => format!(
                    "<span>⭐ 最近一次录音：<b>{} 秒</b> · {} KB · {}</span>",
                    s.secs,
                    s.bytes / 1024,
                    age
                ),
                (_, Some(true)) => format!("<span>⭐ 最近一次回放：成功 · {}</span>", age),
                (_, Some(false)) => format!(
                    "<span class=\"st critical\"><span class=\"ic\">■</span>上次没成功：<code>{}</code> · {}</span>",
                    html_escape(&s.error),
                    age
                ),
                _ => format!("<span>最近一次请求：{} · {}</span>", html_escape(&s.cmd), age),
            }
        }
    };

    format!(
        "{meter}\
         <div class=\"btns\">\
           {b_rec}{b_play}{b_dl}\
         </div>\
         <div class=\"tof-meta\">{last}</div>\
         <p class=\"tof-note\">\
           ⭐ 「<b>下载</b>」是给<b>你</b>的 —— 你在电脑上就能听到机器人那边的声音（远程的耳朵）。<br>\
           ⚠️ 「<b>回放</b>」是从机器人扬声器放出来，<b>只有机器边上的人听得到</b>。<br>\
           ⚠️ 录音那几秒<b>电平条会停</b> —— 声卡是独占的，麦克风被让出去了（不是坏了）。\
         </p>",
        b_rec = btn("/rec", &format!("🎙 录音 {REC_SECS} 秒"), !busy),
        b_play = btn("/play", "🔊 回放", !busy && has_wav),
        b_dl = if has_wav {
            "<a class=\"btn\" href=\"/rec.wav\">⬇ 下载录音</a>".to_string()
        } else {
            "<span class=\"btn off\">⬇ 下载录音（还没有）</span>".to_string()
        },
        last = last,
    )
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
    let tmp = format!("{AUDIO_REQ}.tmp");
    fs::write(&tmp, format!("{line}\n"))?;
    fs::rename(&tmp, AUDIO_REQ)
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

fn render_imu() -> String {
    let a = match imu_read() {
        Some(a) => a,
        None => {
            return "<p class=\"tof-note\">⚠️ 没找到加速度计（IIO 里没有 \
                    <code>bmi088-accel</code>）—— 模块加载了吗？<br>\
                    两个可能：① <code>bmi088_accel_i2c</code> 没加载；\
                    ② 设备树 overlay 里没声明 <code>accel@19</code></p>"
                .into()
        }
    };
    let g = a.magnitude();
    let (pitch, roll) = a.tilt_deg();

    // ⭐ 自检：模长对得上重力吗？
    //    这是页面上唯一一个"自然界有已知答案"的判据 —— 不依赖任何参考实现。
    let (state, icon, note) = if (g - G_STANDARD).abs() < 0.3 {
        ("good", "●", "对得上重力")
    } else if (g - G_STANDARD).abs() < 1.5 {
        ("warning", "▲", "接近重力，但偏了 —— 可能在动 / 有振动")
    } else if g < 1.0 {
        ("critical", "■", "几乎为零 —— 传感器没在测（不是「静止」）")
    } else {
        ("warning", "▲", "和重力差得多 —— 在加速？还是标定/量程不对？")
    };

    format!(
        "<div class=\"tiles\">\
           <div class=\"tile\"><div class=\"k\">合加速度 |g|</div>\
             <div class=\"v st {state}\"><span class=\"ic\">{icon}</span>{g:.2} m/s²</div>\
             <div class=\"sub2\">重力 {gstd:.2} · {note}</div></div>\
           <div class=\"tile\"><div class=\"k\">倾角</div>\
             <div class=\"v\">俯仰 {pitch:+.1}° · 横滚 {roll:+.1}°</div>\
             <div class=\"sub2\">把加速度计当水平仪用</div></div>\
           <div class=\"tile\"><div class=\"k\">三轴（m/s²）</div>\
             <div class=\"v\" style=\"font-size:15px\">x {x:+.2} · y {y:+.2} · z {z:+.2}</div>\
             <div class=\"sub2\">静止时这三行应当【稳】</div></div>\
         </div>",
        state = state,
        icon = icon,
        g = g,
        gstd = G_STANDARD,
        pitch = pitch,
        roll = roll,
        note = note,
        x = a.x,
        y = a.y,
        z = a.z,
    )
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

/// 合角速度（度/秒）→ (状态, 图标, 说明)。
/// ⭐ 抽成纯函数是为了**能在宿主机上测** —— 判据逻辑不该靠"上板看一眼"。
fn gyro_verdict(dps: f64) -> (&'static str, &'static str, &'static str) {
    if dps < GYRO_REST_DPS {
        ("good", "●", "静止 —— 就是 0，对上了")
    } else if dps < 30.0 {
        ("warning", "▲", "有轻微晃动 —— 拿稳再看")
    } else {
        ("warning", "▲", "正在转动 —— 松手静止后应回到 0")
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

fn render_gyro() -> String {
    let w = match gyro_read() {
        Some(w) => w,
        None => {
            return "<p class=\"tof-note\">⚠️ 没找到陀螺仪（IIO 里没有 <code>bmg160</code>）—— \
                    模块加载了吗？<br>\
                    两个可能：① <code>bmg160_i2c</code> 没加载；\
                    ② 设备树 overlay 里没声明 <code>gyro@68</code></p>"
                .into()
        }
    };
    let (dx, dy, dz) = w.dps();
    let mag = w.magnitude() * 180.0 / std::f64::consts::PI;
    let (state, icon, note) = gyro_verdict(mag);

    format!(
        "<div class=\"tiles\">\
           <div class=\"tile\"><div class=\"k\">合角速度 |ω|</div>\
             <div class=\"v st {state}\"><span class=\"ic\">{icon}</span>{mag:.1} °/s</div>\
             <div class=\"sub2\">{note}（静止门槛 {thr:.0} °/s）</div></div>\
           <div class=\"tile\"><div class=\"k\">三轴角速度（°/s）</div>\
             <div class=\"v\" style=\"font-size:15px\">x {dx:+.1} · y {dy:+.1} · z {dz:+.1}</div>\
             <div class=\"sub2\">🔄 <b>把板子转一下</b>，这三行应该跟着变 —— 这样不用手也\
               能确认陀螺仪在测</div></div>\
         </div>",
        state = state,
        icon = icon,
        mag = mag,
        thr = GYRO_REST_DPS,
        note = note,
        dx = dx,
        dy = dy,
        dz = dz,
    )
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


/// ⚠️ **这一块还没有数据源** —— 如实写出来，别让页面看着像"两颗都通了"。
///
/// ⭐ **两颗 IMU 不是"同一颗的两个读数"，是两个不同角色的设备**：
///   · **头部**（上面那块）= BMI088，焊在 HAT 的 i2c3 上，**内核驱动直接给 sysfs**
///   · **机身**（这块）= 骑在**舵机总线**上的一台从机（ID 200），**不是 I²C 设备**
///     → 是**飞特协议**的从机，得发 `READ`（0x02）去问它。
///   ⚠️ 参考实现**读的正是这一颗**（当躯干姿态），而头部那颗在它那里标 `dormant`、不读。
///      所以"哪颗是主"这件事上，我们和参考实现是**反的**。
///
/// 🧪 2026-11-30：**已经在板子上读通了**（用 `board/servoprobe`）——
///   型号自报 `0x4D44`，数据 12 字节 = 3 × i16 陀螺仪 + 3 × half 四元数。
///   ⚠️ **但那还只是"命令行里读得到"，不是"页面上看得到"** —— 页面这一块仍是空的，
///   而这个区别必须写在脸上：**"能读"和"接进来了"是两件事。**
///
/// ⚠️ 要接进页面，得让 webd 去碰串口。而 webd 现在的定位是
///   **只读 /proc 和 /sys，不起子进程、不碰设备**（见文件头）——
///   开 `/dev/ttyS2` 还要 `stty` 设 1 Mbps，这就破了那条线。
///   → 是个**架构选择**（webd 自己开串口 / 还是像 tofd 那样另起一个守护进程写文件），
///     **还没定**，所以先如实说"没接进来"，不假装。
fn render_body_imu() -> String {
    let raw = match fs::read_to_string(BUS_IMU_FILE) {
        Ok(v) => v,
        Err(_) => {
            return "<p class=\"tof-note\">⚠️ 没有机身 IMU 数据（<code>/run/busd/imu.txt</code> 不存在）\
                    —— <code>busd</code> 起了吗？（<code>systemctl status busd</code>）</p>"
                .into()
        }
    };
    let s = match body_imu_parse(raw.lines().next().unwrap_or("")) {
        Some(s) => s,
        None => return "<p class=\"tof-note\">⚠️ imu.txt 是空的 —— busd 刚起、还没读到第一帧？</p>".into(),
    };

    if !s.ok {
        let hint = match s.error.as_str() {
            "no-answer" => "总线上没人应答 —— 它上电了吗？（ID 200）",
            e if e.starts_with("status-") => "它应答了，但报了个状态位 —— 见 journalctl -u busd",
            _ => "见 journalctl -u busd",
        };
        return format!(
            "<p class=\"tof-note\">⚠️ 机身 IMU 没数据：<code>{}</code><br>{}</p>",
            html_escape(&s.error),
            hint
        );
    }

    let age = ago_text(s.ts_ms, now_ms());
    let stale = (now_ms() - s.ts_ms) > 3000; // 3 秒没更新 = 值可能是旧的
    let (gx, gy, gz) = (s.gyro[0], s.gyro[1], s.gyro[2]);
    let r2d = 180.0 / std::f64::consts::PI;
    let mag_dps = (gx * gx + gy * gy + gz * gz).sqrt() * r2d;
    let (gstate, gicon, gnote) = gyro_verdict(mag_dps);

    // ⭐ 姿态：这里**复用头部那块同一套公式**（把重力方向当水平仪）。
    //    ⚠️ 但两个传感器的**原始坐标系不同**（安装朝向不同），所以数字不能直接比 ——
    //    能比的是"**动的时候是不是一起动**"。
    let grav = ImuReading { x: s.grav[0], y: s.grav[1], z: s.grav[2] };
    let (pitch, roll) = grav.tilt_deg();
    // ⭐ 又一个"有已知答案"的判据：重力方向**必须是单位向量**
    let gm = grav.magnitude();
    let (astate, aicon, anote) = if (gm - 1.0).abs() < 0.02 {
        ("good", "●", "模长 1 —— 对上了")
    } else {
        ("warning", "▲", "模长不是 1 —— 四元数/反解有问题")
    };

    let quat_txt = match s.quat {
        Some(q) => format!("x {:+.3} · y {:+.3} · z {:+.3} · w {:+.3}", q[0], q[1], q[2], q[3]),
        // ⚠️ SFLP 没写表时，**不编一个"直立"出来**（参考实现说那是最坏的谎）
        None => "⚠️ SFLP 还没写表（这三个 half 全 0）—— 不是「姿态为 0」".into(),
    };

    format!(
        "<div class=\"tiles\">\
           <div class=\"tile\"><div class=\"k\">合角速度 |ω|</div>\
             <div class=\"v st {gstate}\"><span class=\"ic\">{gicon}</span>{md:.1} °/s</div>\
             <div class=\"sub2\">{gnote} · 数据 {age}{stale_warn}</div></div>\
           <div class=\"tile\"><div class=\"k\">三轴角速度（°/s）</div>\
             <div class=\"v\" style=\"font-size:15px\">x {gx:+.1} · y {gy:+.1} · z {gz:+.1}</div>\
             <div class=\"sub2\">🔄 <b>转一下机器人</b>，这三行应该跟着变 —— 这样不用手也能确认它在测</div></div>\
           <div class=\"tile\"><div class=\"k\">姿态（重力方向）</div>\
             <div class=\"v st {astate}\"><span class=\"ic\">{aicon}</span>俯仰 {pitch:+.1}° · 横滚 {roll:+.1}°</div>\
             <div class=\"sub2\">{anote}（|g| = {gm:.3}）</div></div>\
           <div class=\"tile\"><div class=\"k\">四元数（SFLP 融合，传感器系）</div>\
             <div class=\"v\" style=\"font-size:14px\">{quat_txt}</div>\
             <div class=\"sub2\">⚠️ w 是反解出来的（那一半没写在总线上）</div></div>\
         </div>\
         <p class=\"tof-note\">⭐ 这一块是<b>躯干</b>姿态 —— 参考实现读的就是它。\
         上面那块（头部）测的是<b>头</b>，头会跟着脖子转。<br>\
         ⚠️ 两块的<b>原始坐标系不同</b>（安装朝向不一样），所以<b>数值不能直接比</b>；\
         能比的是「<b>动的时候是不是一起动</b>」。</p>",
        gstate = gstate,
        gicon = gicon,
        md = mag_dps,
        gnote = gnote,
        age = age,
        stale_warn = if stale { " ⚠️ 值可能是旧的" } else { "" },
        gx = gx * r2d,
        gy = gy * r2d,
        gz = gz * r2d,
        astate = astate,
        aicon = aicon,
        pitch = pitch,
        roll = roll,
        anote = anote,
        gm = gm,
        quat_txt = quat_txt,
    )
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

fn render_tof() -> String {
    match tof_read() {
        TofState::Missing => {
            "<p class=\"tof-note\">⚠️ 没有 ToF 数据（<code>/run/tof.txt</code> 不存在）—— \
             <code>tofd</code> 起了吗？</p>"
                .into()
        }
        TofState::Err(e) => {
            let hint = match e.as_str() {
                "no-sensor" => "传感器没应答 —— i2c3 的引脚复用换过来了吗？（见附录 F.9）",
                "init-failed" => "固件灌失败 —— 传感器是不是另一代？（L5CX/L8CX 固件不同）",
                "open-bus-failed" => "打不开 /dev/i2c-3 —— tofd 的用户在 i2c 组里吗？",
                "bus-error" => "总线出错 —— 它和音频 codec 共用一条线，可能被挤了",
                _ => "见 journalctl -u tofd",
            };
            format!(
                "<p class=\"tof-note\">⚠️ ToF 状态：<code>{}</code><br>{}</p>",
                html_escape(&e),
                hint
            )
        }
        TofState::Ok(f) => {
            let mut g = String::new();
            g.push_str("<div class=\"tof-grid\">");
            for y in 0..8 {
                for x in 0..8 {
                    let i = y * 8 + x;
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
                        // ⚠️ 无效格【不是靠颜色区分】—— 是"没有色块 + 一个破折号"
                        g.push_str("<div class=\"cell none\">–</div>");
                    }
                }
            }
            g.push_str("</div>");

            format!(
                "{g}\
                 <div class=\"tof-meta\">\
                   <span>有效格 <b>{}/64</b></span>\
                   <span>最近 <b>{}</b> mm</span>\
                   <span>最远 <b>{}</b> mm</span>\
                   <span>平均 <b>{}</b> mm</span>\
                   <span class=\"legend\">近\
                     <i style=\"background:#84b9f3\"></i>\
                     <i style=\"background:#519ced\"></i>\
                     <i style=\"background:#2370cd\"></i>\
                     <i style=\"background:#1757ac\"></i>\
                   远 · 标尺 0–{} mm</span>\
                 </div>",
                f.valid, f.min_mm, f.max_mm, f.avg_mm, TOF_SCALE_MM as i32,
            )
        }
    }
}

// ── 页面 ────────────────────────────────────────────────────────
fn render_page() -> String {
    let host = read_trim("/etc/hostname");
    let kern = read_trim("/proc/sys/kernel/osrelease");

    let temp = temp_c();
    let (temp_txt, temp_state) = match temp {
        Some(t) if t >= 80.0 => (format!("{t:.0} °C"), "critical"),
        Some(t) if t >= 65.0 => (format!("{t:.0} °C"), "warning"),
        Some(t) => (format!("{t:.0} °C"), "good"),
        None => ("—".into(), "muted"),
    };

    let mem = mem_human();
    let mem_pct: u32 = mem
        .rsplit('(')
        .next()
        .and_then(|v| v.trim_end_matches([')', '%']).parse().ok())
        .unwrap_or(0);
    let mem_state = if mem_pct >= 90 {
        "critical"
    } else if mem_pct >= 75 {
        "warning"
    } else {
        "good"
    };

    format!(
        r#"<!doctype html>
<html lang="zh-CN"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="refresh" content="{REFRESH_SECS}">
<title>webd · {host}</title>
<style>
  :root {{
    color-scheme: dark;
    --plane:#0b0b0b; --surface:#191919; --ink:#efefef; --ink2:#9c9c9c;
    --line:#303030; --border:rgba(255,255,255,.10);
    --good:#0aac23; --warning:#fbb315; --serious:#f18a59; --critical:#dc3c3d;
  }}
  * {{ box-sizing:border-box; }}
  body {{ margin:0; background:var(--plane); color:var(--ink);
         font:14px/1.55 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace; }}
  .wrap {{ max-width:980px; margin:0 auto; padding:22px 18px 44px; }}
  header {{ display:flex; align-items:baseline; gap:12px; margin-bottom:18px; }}
  h1 {{ font-size:16px; margin:0; font-weight:600; letter-spacing:.02em; }}
  header .sub {{ color:var(--ink2); font-size:12px; }}
  .tiles {{ display:grid; grid-template-columns:repeat(auto-fit,minmax(168px,1fr));
            gap:10px; margin-bottom:20px; }}
  .tile {{ background:var(--surface); border:1px solid var(--border);
           border-radius:10px; padding:12px 14px; }}
  .tile .k {{ color:var(--ink2); font-size:11px; letter-spacing:.06em;
              text-transform:uppercase; margin-bottom:7px; }}
  .tile .v {{ font-size:19px; font-variant-numeric:tabular-nums; }}
  /* ⚠️ 状态【不靠颜色单独表意】—— 每条都带图标 + 文字 */
  .st {{ display:inline-flex; align-items:center; gap:6px; font-size:15px; }}
  .st .ic {{ font-size:13px; }}
  .st.good .ic {{ color:var(--good); }}
  .st.warning .ic {{ color:var(--warning); }}
  .st.critical .ic {{ color:var(--critical); }}
  .st.muted .ic, .st.muted {{ color:var(--ink2); }}
  h2 {{ font-size:12px; color:var(--ink2); font-weight:500; letter-spacing:.08em;
        text-transform:uppercase; margin:26px 0 8px; }}
  pre.log {{ background:var(--surface); border:1px solid var(--border);
             border-radius:10px; padding:12px 14px; margin:0;
             max-height:58vh; overflow:auto; font-size:12px; line-height:1.6;
             white-space:pre-wrap; word-break:break-all; color:var(--ink); }}
  footer {{ color:var(--ink2); font-size:11px; margin-top:16px; }}
  footer a {{ color:var(--ink2); }}

  /* ── ToF 8×8 热图 ──
     ⚠️ 顺序型编码：单色（蓝）由亮到暗，近处亮、远处暗。
        间隔 2px 是"表面缝"—— 让相邻色块不糊在一起。 */
  .tof-grid {{ display:grid; grid-template-columns:repeat(8,1fr);
               gap:2px; background:var(--surface);
               border:1px solid var(--border); border-radius:10px;
               padding:2px; max-width:460px; }}
  .cell {{ aspect-ratio:1; display:flex; align-items:center; justify-content:center;
           font-size:11px; font-variant-numeric:tabular-nums; border-radius:3px; }}
  /* ⚠️ 无效格【不靠颜色】区分：没有色块 + 一个破折号 */
  .cell.none {{ background:#232323; color:var(--ink2); }}
  .tof-meta {{ display:flex; flex-wrap:wrap; gap:14px; margin-top:10px;
               color:var(--ink2); font-size:12px; align-items:center; }}
  .tof-meta b {{ color:var(--ink); }}
  .legend {{ display:inline-flex; align-items:center; gap:3px; }}
  .legend i {{ width:15px; height:10px; border-radius:2px; display:inline-block; }}
  .tof-note {{ color:var(--ink2); font-size:12px; background:var(--surface);
               border:1px solid var(--border); border-radius:8px; padding:10px 12px; }}
  .tof-note code {{ color:var(--ink); }}

  /* ── 麦克风电平条 ──
     单色（蓝），和 ToF 用同一族 —— 页面里两个"量"读起来是一套东西。
     ⚠️ 刻度是 dB 不是线性：线性表在安静环境下几乎是死的。 */
  .meter {{ height:14px; background:var(--surface); border:1px solid var(--border);
            border-radius:7px; overflow:hidden; max-width:460px; }}
  .meter i {{ display:block; height:100%; background:#519ced; }}

  /* ── 录音/回放的按钮 ──
     ⚠️ 忙的时候不是"藏起来"而是变灰（.off）—— 藏起来会让人以为按钮没了。
     按钮文字本身说明了它要做什么，不靠颜色单独表意。 */
  .btns {{ display:flex; flex-wrap:wrap; gap:8px; margin:10px 0 8px; }}
  .btn {{ display:inline-block; padding:7px 13px; border-radius:8px;
          border:1px solid var(--border); background:var(--surface);
          color:var(--ink); text-decoration:none; font-size:13px; }}
  .btn:hover {{ border-color:#519ced; }}
  .btn.off {{ color:var(--ink2); border-style:dashed; }}
  .busy {{ color:var(--warning); }}
  .tile .sub2 {{ color:var(--ink2); font-size:11px; margin-top:4px; }}
</style></head><body><div class="wrap">

<header>
  <h1>webd</h1>
  <span class="sub">{host} · {kern}</span>
</header>

<div class="tiles">
  <div class="tile"><div class="k">运行时长</div><div class="v">{uptime}</div></div>
  <div class="tile"><div class="k">内存</div>
    <div class="v st {mem_state}"><span class="ic">{mem_icon}</span>{mem}</div></div>
  <div class="tile"><div class="k">CPU 温度</div>
    <div class="v st {temp_state}"><span class="ic">{temp_icon}</span>{temp_txt}</div></div>
</div>

<h2>IMU · 头部（BMI088 · 加速度计 + 陀螺仪）</h2>
{imu}
{gyro}

<h2>IMU · 机身（舵机总线 ID 200 · 飞特协议）</h2>
{body_imu}

<h2>ToF · 8×8 距离矩阵（VL53L5CX）</h2>
{tof}

<h2>麦克风 · 实时电平</h2>
{audio}

<h2>日志 · /var/log/syslog 最后 {LOG_LINES} 行</h2>
<pre class="log">{log}</pre>

<footer>每 {REFRESH_SECS} 秒自动刷新 · <a href="/">手动刷新</a> ·
  ⚠️ 局域网明文（Basic 认证），别暴露到公网</footer>
</div></body></html>"#,
        host = html_escape(&host),
        kern = html_escape(&kern),
        uptime = uptime_human(),
        mem = html_escape(&mem),
        mem_state = mem_state,
        mem_icon = status_icon(mem_state),
        temp_txt = temp_txt,
        temp_state = temp_state,
        temp_icon = status_icon(temp_state),
        imu = render_imu(),
        gyro = render_gyro(),
        body_imu = render_body_imu(),
        tof = render_tof(),
        audio = render_audio(),
        log = html_escape(&tail(SYSLOG, LOG_LINES)),
    )
}

fn status_icon(state: &str) -> &'static str {
    match state {
        "good" => "●",
        "warning" => "▲",
        "critical" => "■",
        _ => "○",
    }
}

/// 日志片段（给以后做局部刷新用 —— 现在页面是整页刷新，所以没接上）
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
        assert_eq!(gyro_verdict(0.0).0, "good");
        // 实测静止噪声约 0.3 °/s —— 必须落在 good 里，否则页面会一直报黄
        assert_eq!(gyro_verdict(0.3).0, "good");
        assert_eq!(gyro_verdict(GYRO_REST_DPS - 0.01).0, "good");
        // 过门槛就不是"静止"了
        assert_eq!(gyro_verdict(GYRO_REST_DPS + 0.01).0, "warning");
        assert_eq!(gyro_verdict(300.0).0, "warning");
        // ⚠️ 一个容易写错的地方：静止判据是 **<**，负角速度取绝对值后同样成立
        //    （模长天然非负，所以这里只需要确认 0 那一侧）
        assert_eq!(gyro_verdict(-0.0).0, "good");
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
