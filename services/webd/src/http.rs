//! HTTP 层：handle · respond
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

pub(crate) fn handle(mut s: TcpStream) -> std::io::Result<()> {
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
    // ⭐ WebSocket 握手要的那个键（RFC 6455：`Sec-WebSocket-Key`）
    let mut ws_key = String::new();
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
            } else if name.eq_ignore_ascii_case("sec-websocket-key") {
                ws_key = value.trim().to_string();
            }
        }
    }

    // ⭐ **WebSocket 的鉴权可以走查询串** —— 因为浏览器的 `new WebSocket()`
    //    **不许加请求头**（加不了 `Authorization`）。所以支持 `?token=<base64(user:pass)>`。
    //    ⚠️ token 会出现在 URL 里（日志/历史能看到）—— 这是**和 Basic 同级的**明文暴露，
    //       局域网内的取舍见 cmemory/12-安全检查表.md。两种方式选一种即可。
    if auth_header.is_empty() {
        if let Some(tok) = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("token="))
            .filter(|t| !t.is_empty())
        {
            // ⚠️⚠️ **必须 `url_decode`** —— 🧪 2026-12-06 抓到的 bug（藏了好几周）：
            //    浏览器的 `new WebSocket()` 那条路是 `encodeURIComponent(token)`，
            //    而 **base64 的 token 几乎总是以 `=` 结尾**（`user:pass` 这种 9 字节的输入
            //    编出来是 12 个字符、末尾补一个 `=`）⇒ `=` 被编成 **`%3D`**
            //    ⇒ 这儿不解码的话，拿去当 Basic 的就是**字面量 `%3D`**
            //    ⇒ 解出来是错的 ⇒ **401**。
            //    ⚠️ 症状很有误导性：`/ws-test` 那个「连接」按钮**一直失败**（`code=1006`），
            //       而**命令行工具（ws-probe / trace-pull / 面板）全是好的** ——
            //       因为它们用 Basic 头（不经查询串）⇒ 🔁 **"我这边测过"和"浏览器那条路"是两条路**。
            //    ⭐ 所以：**凡是来自浏览器的值，进代码前先按 URL 编码解一遍**。
            auth_header = format!("Basic {}", url_decode(tok));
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
        // ⭐ **日志页**：`/log` 给**整页**、`/api/log` 给**那一块卡片**（`Mode::Log` 拿它刷 `#live`）。
        //    ⚠️ 两者**必须是两条路由** —— 一条路由既当页又当片段会打架 ✗
        //    ⚠️⚠️ 而 `/api/log` **不能只回 `<pre>`**：`#live` 里装的是**整张卡片**（标题 +
        //       说明 + 过滤按钮 + 日志），只回 `<pre>` 的话，页面一加载（200 ms 后第一次轮询）
        //       标题和过滤按钮就**被抹掉**了 —— 🧪 2026-12-05 用户报的"一闪而过"就是它。
        //       ⭐ 规矩：**`#live` 里装什么，那个 api 就回什么**（和 `/api/work` `/api/debug` 一致）。
        "/log" => {
            let (lu, lm) = query_pairs(&query, "u", "m");
            let body = render_log_page(&lu, &lm);
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        // ⭐ **时序面板那一页**（把宿主机上的面板 iframe 嵌进来）——
        //    ⚠️ 它**没有 `/api/trace`**：里面是活的，⛔ 不需要（也不许）自刷新
        "/trace" => {
            let body = render_trace_page();
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        // ⭐⭐ **面板自己上报地址**（`/trace-url?u=http://1.2.3.4:8099`）——
        //    面板（`tools/trace-view.py`）启动时调一次，写进 `/run/webd/trace-url`。
        //    ⚠️ 为什么要这么绕：面板在**宿主机**上，它的 IP **重启电脑就可能变** ——
        //       让它在启动时报一次，板子这页就永远指得对（⛔ 不用改配置、不用重出镜像）。
        //    ⚠️ 是 **GET**（这本仓库的动作路由一贯用 GET：`/rec` `/play` 都是）——
        //       代价是"能被一个链接改掉"，但那一层有 Basic 认证挡着，而且下面还核形状。
        "/trace-url" => {
            let u = query_pairs(&query, "u", "u").0;
            match validate_trace_url(&u) {
                Ok(()) => {
                    let body = match std::fs::write("/run/webd/trace-url", format!("{u}\n")) {
                        Ok(()) => format!("ok trace-url={u}\n"),
                        Err(e) => format!("err 写不了 /run/webd/trace-url：{e}\n"),
                    };
                    respond(&mut s, 200, "text/plain; charset=utf-8", &body)
                }
                // ⛔ 形状不对就**不写**（别把一个乱七八糟的东西塞进 iframe）
                Err(why) => respond(
                    &mut s,
                    400,
                    "text/plain; charset=utf-8",
                    &format!("err 这个地址不收：{why}\n"),
                ),
            }
        }
        "/api/log" => {
            let (lu, lm) = query_pairs(&query, "u", "m");
            let body = render::log_card(&lu, &lm);
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        // ⭐ **在浏览器里验 WebSocket** 的那一页。
        //    ⚠️ `ws://` **不能在地址栏敲**（浏览器拿到 101 之后不知道怎么渲染帧），
        //       而且浏览器的 `new WebSocket()` 不许加请求头 → 鉴权只能走 `?token=`。
        //       所以这一页由**服务端把 token 注进去**，打开点一下就通。
        //    ⭐ 它显示的东西有用：`hello` 里的 **carrier=** 一眼看出走 WiFi 还是 USB；
        //       每次心跳的 **RTT**；断开时的 **close code**。
        "/ws-test" => {
            let body = wstest::render();
            respond(&mut s, 200, "text/html; charset=utf-8", &body)
        }
        // ── ⭐ WebSocket：**长连接**，和上面那些"一问一答就关"的不一样 ──
        //    🔁 两个载体（WiFi / USB gadget）走的是**同一段代码**——
        //       换个网卡进来，协议一字不改。
        //    ⚠️ 没有 `Sec-WebSocket-Key` 就不是合法的握手 → 明确 400，
        //       别拿一个半吊子响应把对端晾在那儿。
        "/ws" => {
            if ws_key.is_empty() {
                return respond(&mut s, 400, "text/plain; charset=utf-8",
                               "not a websocket handshake (no Sec-WebSocket-Key)\n");
            }
            wsconn::serve(s, &ws_key)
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
        // ⭐ 「盯着看（租约）」（D-039）—— 入口只有在这儿；⛔ 以前只能**手工写请求文件**
        "/watch" => action_watch(&mut s, &query),
        "/watch-stop" => action_watch_stop(&mut s),
        "/cam.bmp" => serve_cam_bmp(&mut s),
        // ⭐ 「人看」那条流（1.1b）：MJPEG 多部分流 + 一个专门的看流页
        //    ⚠️ 鉴权自动走 `?token=`（`<img>` 加不了请求头）· ⛔ 别把流嵌进面板那个区（会被反复重开）
        "/cam.mjpg" => serve_cam_mjpg(&mut s),
        "/live" => serve_live_page(&mut s),
        _ => respond(&mut s, 404, "text/plain; charset=utf-8", "not found\n"),
    }
}

/// 从查询串里取两个键（⭐ 值要 **URL 解码**：模块名里有 `-` 之类没事，
/// 但级别/模块是**日志里的原词**，涨上来的可能是 `%2D` 之类 → 解一下更稳妥）
fn query_pairs(q: &str, k1: &str, k2: &str) -> (String, String) {
    let get = |k: &str| {
        q.split('&')
            .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
            .map(url_decode)
            .unwrap_or_default()
    };
    (get(k1), get(k2))
}

/// 面板上报的那个地址**只收这一种形状**（`http://主机:端口[/路径]`）。
///
/// ⚠️ 目的**不是**"防黑客"（那一层有 Basic 认证挡着），而是**别把乱七八糟的东西塞进 iframe**：
///    这个值会直接进 `src="…"` —— 一个带引号/尖括号的值就能把页面拆了。
///    🔁 同"一个值换一种上下文就要重新转义"那条：这儿是**先按形状拒掉**，比转义更省心。
fn validate_trace_url(u: &str) -> Result<(), String> {
    if !u.starts_with("http://") {
        return Err("只收 http:// 开头的".to_string());
    }
    if u.len() > 120 {
        return Err("太长了".to_string());
    }
    if !u
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "./:?=&_-".contains(c))
    {
        return Err("有不允许的字符（地址、端口、路径以外的东西都不收）".to_string());
    }
    Ok(())
}

/// 极简 URL 解码（`%XX` 和 `+`）—— std 里没有，够用就行。
pub(crate) fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let h = |c: u8| (c as char).to_digit(16);
                match (h(b[i + 1]), h(b[i + 2])) {
                    (Some(x), Some(y)) => {
                        out.push((x * 16 + y) as u8);
                        i += 3;
                    }
                    _ => {
                        out.push(b[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

pub(crate) fn respond(s: &mut TcpStream, code: u16, ctype: &str, body: &str) -> std::io::Result<()> {
    respond_bytes(s, code, ctype, body.as_bytes())
}

/// 回一段**二进制**（WAV 用）。和 respond 的区别只有一处：长度算的是**字节**不是字符。
pub(crate) fn respond_bytes(s: &mut TcpStream, code: u16, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    respond_bytes_ttl(s, code, ctype, body, 0)
}

/// 同上，但可以给一个缓存时间。
/// ⭐ **摄像头那帧需要它**：URL 里带着 `?t=<毫秒>`，同一帧的内容**永远不会变** ——
///    所以让它缓存住，否则每次刷新都要重传 300 KB。
///    ⚠️ 别的接口一律 `no-store`（那些是"当前状态"，缓存了就成假的了）。
pub(crate) fn respond_bytes_ttl(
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
