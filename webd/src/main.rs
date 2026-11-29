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

    let body = match path.as_str() {
        "/" => render_page(),
        "/log" => render_log_fragment(),
        _ => {
            return respond(&mut s, 404, "text/plain; charset=utf-8", "not found\n");
        }
    };
    respond(&mut s, 200, "text/html; charset=utf-8", &body)
}

fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &str) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        404 => "Not Found",
        _ => "OK",
    };
    write!(
        s,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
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
}
