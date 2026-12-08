//! 动作：录音 / 回放 / 抓帧（写请求文件 + 送产物）
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

/// 动作页：干完自动跳回首页。
///
/// ⭐ 为什么要单独一页：首页每 5 秒自动刷新 —— 动作要是挂在首页上，
///    就会被**每 5 秒重复触发一次**。这样"点一次 = 做一次"。
pub(crate) fn render_action(title: &str, note: &str, wait: u64) -> String {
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

pub(crate) fn do_action(s: &mut TcpStream, cmd: &str, title: &str, note_ok: &str, wait: u64) -> std::io::Result<()> {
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

pub(crate) fn action_rec(s: &mut TcpStream) -> std::io::Result<()> {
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

pub(crate) fn action_play(s: &mut TcpStream) -> std::io::Result<()> {
    do_action(
        s,
        "play",
        "🔊 正在回放…",
        "把最近录的那一段从扬声器放出来。⚠️ <b>这一段只有机器边上的人听得到</b> —— 你要听请点「下载」。",
        10,
    )
}

/// 抓一帧（把请求写进 camd 的命令寄存器）。
/// ⭐ 「盯着看（租约）」的参数 —— ⚠️⚠️ **先解析成数字、再拼请求串**：
///    这些值来自**浏览器**（会百分号编码）⇒ 同 D-035 那条纪律：**先解码、再校验**，
///    ⛔ 绝不把原始字符串拼进请求文件（那是"注入"那条路）
fn watch_params(q: &str) -> Result<(u32, String, String), String> {
    let get = |k: &str| {
        let pfx = format!("{k}=");
        q.split('&')
            .find_map(|kv| kv.strip_prefix(pfx.as_str()))
            .map(url_decode)
            .unwrap_or_default()
    };
    let secs: u32 = get("secs")
        .parse()
        .map_err(|_| "secs 得是个整数".to_string())?;
    if !(1..=600).contains(&secs) {
        return Err(format!("secs 得在 1..600 之间（收到的是 {secs}）"));
    }
    // fps：**空 = 用 camd 的默认**（0.2）；给了就必须在 (0, 1]
    let raw = get("fps");
    let fps = if raw.is_empty() {
        String::new()
    } else {
        let v: f64 = raw.parse().map_err(|_| "fps 得是个数".to_string())?;
        if !(v > 0.0 && v <= 1.0) {
            return Err(format!(
                "fps 得在 (0, 1] 之间（收到的是 {v}）—— 🧪 单帧机制的天花板就是 1 fps"
            ));
        }
        format!(" fps={v}")
    };
    let mode = match get("mode").as_str() {
        "" | "snap" => String::new(),
        "stream" => " mode=stream".to_string(),
        other => return Err(format!("mode 不认识：{other}（只认 snap / stream）")),
    };
    Ok((secs, fps, mode))
}

pub(crate) fn action_watch(s: &mut TcpStream, q: &str) -> std::io::Result<()> {
    let body = match watch_params(q) {
        Err(msg) => render_action(
            "⚠️ 这条请求没收下",
            &format!("{}（⛔ 什么都不写）", html_escape(&msg)),
            6,
        ),
        Ok((secs, fps, mode)) => {
            let line = format!("ts={} cmd=watch secs={}{}{}", now_ms(), secs, fps, mode);
            match write_request_to(CAM_REQ, &line) {
                Ok(()) => render_action(
                    "👀 开始看…",
                    &format!(
                        "看 <b>{secs} 秒</b>{}。⭐ <b>到点它会自己停</b>（⛔ 不用记得关）—— \
                         这期间摄像头那块会跟着换帧。<br>\
                         ⚠️ 想看得更勤，把页面右上那个**刷新间隔**调小（页面刷新多快，看到的就多快）。",
                        fps
                    ),
                    2,
                ),
                Err(e) => render_action(
                    "⚠️ 请求没发出去",
                    &format!("写不了 <code>{CAM_REQ}</code>：{}", html_escape(&e.to_string())),
                    8,
                ),
            }
        }
    };
    respond(s, 200, "text/html; charset=utf-8", &body)
}

/// 「停止看」—— ⚠️ 它只是**提前**结束；⛔ 不靠它兜底（兜底是租约自己的超时）
pub(crate) fn action_watch_stop(s: &mut TcpStream) -> std::io::Result<()> {
    let body = match write_request_to(CAM_REQ, &format!("ts={} cmd=stop", now_ms())) {
        Ok(()) => render_action("■ 停了", "已经让它别看了。", 2),
        Err(e) => render_action(
            "⚠️ 请求没发出去",
            &format!("写不了 <code>{CAM_REQ}</code>：{}", html_escape(&e.to_string())),
            8,
        ),
    };
    respond(s, 200, "text/html; charset=utf-8", &body)
}

pub(crate) fn action_cam(s: &mut TcpStream) -> std::io::Result<()> {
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
pub(crate) fn serve_cam_bmp(s: &mut TcpStream) -> std::io::Result<()> {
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
pub(crate) fn serve_wav(s: &mut TcpStream) -> std::io::Result<()> {
    match fs::read(AUDIO_WAV) {
        // 44 是 WAV 头 —— 比它还小就说明没录到东西
        Ok(b) if b.len() > 44 => respond_bytes(s, 200, "audio/wav", &b),
        Ok(_) => respond(s, 404, "text/plain; charset=utf-8", "录音文件是空的\n"),
        Err(_) => respond(s, 404, "text/plain; charset=utf-8", "还没有录音\n"),
    }
}
