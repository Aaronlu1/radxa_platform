//! 把 core 的 `Body` 画成 HTML（热图 / 电平条）
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

/// 把当前那一帧做成 `<img src="data:image/bmp;base64,…">`。
///
/// ⭐ **按帧时间戳缓存**：同一帧只读盘+编码一次 —— 页面每几秒就重画一遍，
///    不缓存的话每次都白读 460 KB 再 base64 一遍。
/// ⚠️ 用 `Mutex<Option<…>>` 而不是每帧重算：这是唯一一块**要跨请求记住**的状态，
///    而且它只是缓存，**锁的粒度小、丢了也不影响正确性**（大不了重算）。
// ── 呈现：把 core 的 `Body` 画成 HTML ────────────────────────────
// ⭐ 这三个函数是**这一层独有的** —— 换一种前端（手机 App / 终端）时，
//    上面（core）一个字都不用改，换的就是这里。

/// 把 8×8 距离矩阵画成热图。
///
/// ⚠️ 顺序型编码 = **单色由亮到暗**（近处亮、远处暗），**不用彩虹**。
/// ⚠️ 无效格**不靠颜色**区分：没有色块 + 一个破折号。
pub(crate) fn render_tof_grid(cells: &[(i32, u8)]) -> String {
    let mut g = String::from("<div class=\"tof-grid\">");
    for (mm, status) in cells {
        if tof_cell_valid(*status) && *mm > 0 {
            g.push_str(&format!(
                "<div class=\"cell\" style=\"background:{};color:{}\">{}</div>",
                tof_color(*mm),
                tof_text_color(*mm),
                mm
            ));
        } else {
            g.push_str("<div class=\"cell none\">–</div>");
        }
    }
    g.push_str("</div>");
    g
}

/// 电平条。⚠️ 刻度用 **dBFS 不是线性** —— 线性的表在安静环境下几乎是死的。
pub(crate) fn render_meter(dbfs: f64) -> String {
    format!(
        "<div class=\"meter\"><i style=\"width:{:.1}%\"></i></div>",
        audio_bar_pct(dbfs)
    )
}

pub(crate) fn nv12_to_data_uri(path: &str, w: usize, h: usize) -> Option<String> {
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

/// 摄像头面板的**判据**（纯函数 —— 好测；`panel_camera` 只管读文件和排版）。
///
/// ⚠️⚠️ **分支顺序在这里是判据的一部分**：
///    🧪 "还没抓过帧"原来排在 `ok == false` **后面** → 永远命中不到 →
///       页面上显示成「抓帧失败：」，而 `error` 是空的（看着像个说不清的故障）。
///    ⭐ **「没有数据源」≠「坏了」** —— 这正是 `State::Muted` 存在的理由。
///    ⚠️ 摄像头**按需**抓帧、`/run` 又是 tmpfs → **开机后"没抓过"是常态**。
pub(crate) fn cam_verdict(st: Option<&CamStatus>) -> (State, String) {
    match st {
        None => (State::Muted, "无数据".into()),
        Some(s) if s.state == "capturing" => (State::Busy, "正在抓帧…".into()),
        // 两个判据都收：显式的 `state=never`（新版 camd），
        // 以及"说了失败却没说为什么"（老版 camd 写的是 `state=idle ok=0`）
        Some(s) if s.state == "never" || (s.ok == Some(false) && s.error.is_empty()) => {
            (State::Muted, "还没抓过帧".into())
        }
        Some(s) if s.ok == Some(false) => (State::Critical, format!("抓帧失败：{}", s.error)),
        Some(s) if s.ok == Some(true) && s.var < CAM_FLAT_VAR => (
            State::Warning,
            format!("{}×{} · 画面一片纯色（方差 {:.0}）", s.w, s.h, s.var),
        ),
        Some(s) if s.ok == Some(true) => (
            State::Good,
            format!("{}×{} · 有画面结构（方差 {:.0}）", s.w, s.h, s.var),
        ),
        // 状态行在、但没给出 ok —— 那是"还不知道结果"，同样**不是故障**
        Some(_) => (State::Muted, "还没有结果".into()),
    }
}

/// 摄像头面板。
pub(crate) fn panel_camera() -> Panel {
    // 传感器认没认：看 sysfs 里有没有那个 v4l 节点（这是"最外面一层"，够了吗？不够，
    // 所以下面还有【抓帧 + 方差】那条真判据）。
    //
    // ⚠️⚠️ **要认哪颗传感器是【这台机器】的事** —— 从配置读（`WEBD_CAM_SENSOR`），不写死。
    //    原来这里是 `n.contains("imx219")`：换个摄像头就得改网页，
    //    🧪 `tools/check-layers.sh` 抓的就是这个（芯片型号住在应用层）。
    //    ⭐ 而且这里**把匹配到的那个节点自报的全名显示出来** ——
    //      人一眼能看出"认成了什么"，比我们写死一个型号可信。
    //    ⚠️ 注意 `/sys/class/video4linux/` 里**不只有 `video*`** ——
    //      传感器是 `v4l-subdevN`（🧪 板上是 `v4l-subdev3` = `m00_b_imx219 2-0010`）。
    //      只扫 `video*` 会**永远找不到传感器**（我第一次就写窄了）。
    let want = cfg("WEBD_CAM_SENSOR");
    let names: Vec<String> = fs::read_dir("/sys/class/video4linux")
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter_map(|e| fs::read_to_string(e.path().join("name")).ok())
                .map(|n| n.trim().to_string())
                .collect()
        })
        .unwrap_or_default();
    let matched: Option<&String> = want
        .as_ref()
        .and_then(|w| names.iter().find(|n| n.contains(w.as_str())));

    let st = fs::read_to_string(CAM_STATUS_FILE)
        .ok()
        .and_then(|raw| cam_status_parse(raw.lines().next().unwrap_or("")));

    let (state, summary) = cam_verdict(st.as_ref());

    // ⭐ 「盯着看（租约）」的状态（另一件事，见 WatchStatus 的注释）
    let w = fs::read_to_string(CAM_WATCH_FILE)
        .ok()
        .and_then(|raw| watch_parse(raw.lines().next().unwrap_or("")));
    let watching = w.as_ref().map(|x| x.state == "watching").unwrap_or(false);

    let age = st.as_ref().map(|s| ago_text(s.ts_ms, now_ms())).unwrap_or_default();
    let rows = vec![
        Row::new(
            "传感器",
            match (&want, matched) {
                (None, _) => "没配（WEBD_CAM_SENSOR）".to_string(),
                (Some(w), Some(_)) => format!("{w} 认了"),
                (Some(w), None) => format!("{w} 没认出来"),
            },
        )
        .st(match (&want, matched) {
            (None, _) => State::Muted, // ⚠️ 没配 ≠ 坏了
            (Some(_), Some(_)) => State::Good,
            (Some(_), None) => State::Critical,
        })
        // ⭐ hint 显示**它自报的全名**（数据，不是我们写死的型号）
        .hint(match matched {
            Some(n) => n.clone(),
            None if names.is_empty() => "一个 v4l 节点都没有".into(),
            None => format!("有 {} 个 v4l 节点，但没有匹配的", names.len()),
        }),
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
        // ── ⭐ 「盯着看（租约）」：路径 + 判据先做的（D-037/D-039），这一行是它的**入口** ──
        //    ⚠️ "还剩 N 秒"由**服务端算**（页面每 rate 秒刷一次 ⇒ 那是"读到那一刻"的真值）
        Row::new(
            "盯着看",
            match &w {
                Some(x) if x.state == "watching" => {
                    let left = match x.ends_in_s {
                        Some(s) => format!(" · 还剩 {s} 秒"),
                        None => String::new(),
                    };
                    format!("在看 · {} fps{left} · 已抓 {} 帧", x.fps, x.frames)
                }
                Some(x) if x.reason == "timeout" => {
                    format!("没在看（上次**到点自己停**了 · 抓了 {} 帧）", x.frames)
                }
                Some(x) if x.reason == "manual" => {
                    format!("没在看（上次是人**按停**的 · 抓了 {} 帧）", x.frames)
                }
                Some(_) => "没在看（还没跑过）".into(),
                None => "读不到 /run/camd/watch.txt".into(),
            },
        )
        .st(if watching { State::Good } else { State::Muted })
        .hint("有租期：到点自己停（⛔ 不用记得关）"),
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
    // ⭐ 这里只描述"**有一张图**（在哪、多大）" —— **怎么显示是渲染层的事**
    let body = match &st {
        Some(s) if s.ok == Some(true) && s.w > 0 && s.h > 0 => Some(Body::Image {
            path: CAM_FRAME.to_string(),
            w: s.w,
            h: s.h,
        }),
        _ => None,
    };

    Panel {
        group: Group::Hat,
        title: "摄像头".into(),
        bus: "i2c-2".into(),
        state,
        summary,
        rows,
        actions: vec![
            Action {
                label: "📷 抓一帧".into(),
                href: "/cam".into(),
                on: st.as_ref().map(|s| s.state != "capturing").unwrap_or(true),
                nav: false,
            },
            // ⭐ 「盯着看」—— ⚠️ 频率是**选出来的**（不是输入框），两个预设都对着"消费方"：
            //    · 0.2 fps = 和**页面刷新（5 秒）**对齐（⛔ 拍得再快也没人看）
            //    · 1 fps  = **单帧机制的天花板**（🧪 ~1.3 fps）
            //    要更快 ⇒ 换**流**那条路径（还没做），⛔ 别在这里偷偷把它放开
            Action { label: "👀 看 30 秒".into(), href: "/watch?secs=30&fps=0.2".into(), on: !watching, nav: false },
            Action { label: "👀 看 10 秒（快）".into(), href: "/watch?secs=10&fps=1".into(), on: !watching, nav: false },
            // ⭐ 流那条路径（同一条租约，换成 `mode=stream`）：**能到多少看实测**
            Action { label: "🎞 看 10 秒（流式）".into(), href: "/watch?secs=10&mode=stream".into(), on: !watching, nav: false },
            // ⭐ 「看流」：**换一页**去看 MJPEG（⛔ 不能嵌在这个区里 —— 它每 5 秒被换掉 ✗）
            Action { label: "🎬 看流（JPEG）".into(), href: "/live".into(), on: true, nav: true },
            Action { label: "■ 停止看".into(), href: "/watch-stop".into(), on: watching, nav: false },
        ],
        body,
        // ⚠️ 面板 note 有**硬规矩**（`页面文案不许写成说明书` 那条测试盯着）：
        //    **≤48 字、不许换行** —— 解释一律进 docs/ ✓
        // ⭐ 所以"这张图 5 秒一换、要看流去点那个按钮"只能**挤成一行** ✓
        note: Some("软件 AE 目标亮度 90；这张图 5 秒一换，要看流点「🎬」".into()),
    }
}

/// ⭐ **加一个模块 = 在 PROVIDERS 里加一行**（见那里的注释）。
/// 这里只是"把那张表跑一遍"，不再有模块名字。
pub(crate) fn build_panels() -> Vec<Panel> {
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
