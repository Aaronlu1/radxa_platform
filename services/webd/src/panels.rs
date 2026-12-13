//! ⭐ 面板：PROVIDERS 注册表 + 各模块的面板构造
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

// ── IMU · 机身（舵机总线 ID 200）───────────────────────────────
/// 机身 IMU 的一次采样（`robotd` 写的一行）。
pub(crate) struct BodyImuSample {
    pub(crate) ts_ms: i64,
    pub(crate) ok: bool,
    pub(crate) error: String,
    /// 角速度 rad/s（传感器系）
    pub(crate) gyro: [f64; 3],
    /// 四元数 x,y,z,w。`None` = SFLP 还没写表（⚠️ 那**不是**"姿态是原点"）
    pub(crate) quat: Option<[f64; 4]>,
    /// 重力方向（传感器系，单位向量）
    pub(crate) grav: [f64; 3],
}

/// 解析 `robotd` 写的那一行。格式：
///   ts=… ok=1 id=200 gx= gy= gz= quat_zero=0 qx= qy= qz= qw= gxb= gyb= gzb=
///   ts=… ok=0 id=200 error=…
/// ⭐ 纯函数，**在宿主机上就能测** —— 这一路的规矩：能离线验的别上板。
pub(crate) fn body_imu_parse(line: &str) -> Option<BodyImuSample> {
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

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 数据有多旧。⭐ **这件事必须显示出来** —— 因为 robotd 的规矩是
/// "SFLP 没写表时保留上次好值"，也就是说**文件里的值可能是旧的**。
/// 不显示新鲜度的话，一个冻住的姿态看起来和真的静止一模一样。
pub(crate) fn ago_text(ts_ms: i64, now: i64) -> String {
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
pub(crate) fn tof_text_color(mm: i32) -> &'static str {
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

pub(crate) fn missing_panel(title: &str, group: Group, path: &str) -> Panel {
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
pub(crate) const PROVIDERS: &[Source] = &[
    Source::Builtin(panel_soc),
    Source::Builtin(panel_accel),
    Source::Builtin(panel_audio),
    Source::Builtin(panel_camera),
    Source::Builtin(panel_head_imu),
    Source::Builtin(panel_tof),
    Source::Builtin(panel_body_imu),
    // ⭐ 舵机总线已经是"自描述"的了：判据在 `servoprobe panel`（Rust，有测试），
    //    robotd 把它的输出写进这个文件 —— **webd 这边一行硬件知识都没有**。
    Source::Contract {
        path: SERVO_PANEL_FILE,
        title: "舵机总线",
        group: Group::Bus,
    },
];

pub(crate) enum Source {
    Builtin(fn() -> Panel),
    /// ⭐ **契约来源要自带"身份"（叫什么、属于哪一组）** —— 不能等文件来了才知道。
    ///    ⚠️ 这是测试抓出来的：早先读不到时拿**路径**当标题，
    ///    于是页面上的模块名会**随"守护起没起"变来变去**。
    ///    用户该看到"舵机总线（没数据）"，而不是"（/run/robotd/servo-panel）"。
    Contract {
        path: &'static str,
        title: &'static str,
        group: Group,
    },
}



pub(crate) fn panel_soc() -> Panel {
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

pub(crate) fn panel_accel() -> Panel {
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
            Row::new(name, if ok { "有节点".to_string() } else { "没有".to_string() })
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

pub(crate) fn panel_audio() -> Panel {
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
    // ⭐ 电平条：交给 core 的 `Body::Meter` —— **给的是 dBFS 这个物理量**，
    //    画多宽是渲染层的事（和"图片"给路径一样，不越界）。
    let meter = lvl.as_ref().map(|a| Body::Meter { dbfs: a.dbfs });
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

pub(crate) fn panel_head_imu() -> Panel {
    let acc = imu_read();
    let gyr = gyro_read();
    let mut rows = Vec::new();
    let mut state = State::Good;

    // ⭐ **设备是哪一颗：由它自己说**（读 IIO 的 `name`），不是我们写死的型号。
    //    ⚠️ 这比"标题里写 BMI088"强：换颗芯片，这句话**自己就对了**，
    //       而且它还能暴露"驱动认成了别的东西"这种我们想不到的情况。
    //    （原来这里走的是 `name == "bmi088-accel"` 的**匹配**，那个型号常量已删。）
    let who = match (imu_find(), gyro_find()) {
        (Some((_, _, a)), Some((_, _, g))) => Some(format!("{a} + {g}")),
        (Some((_, _, a)), None) => Some(a),
        (None, Some((_, _, g))) => Some(g),
        (None, None) => None,
    };
    match who {
        Some(w) => rows.push(Row::new("设备（自报）", w)),
        None => rows.push(Row::new("设备（自报）", "没找到".to_string()).st(State::Critical)),
    }

    match &acc {
        Some(a) => {
            let g = a.accel_magnitude();
            let (s, hint) = accel_verdict(g);
            state = state.worst(s);
            rows.push(Row::new("合加速度 |g|", format!("{g:.2} m/s²")).st(s).hint(hint));
            let (pitch, roll) = a.tilt_deg();
            rows.push(Row::new("倾角", format!("俯仰 {pitch:+.1}° · 横滚 {roll:+.1}°")));
            rows.push(Row::new(
                "三轴",
                format!("x {:+.2} · y {:+.2} · z {:+.2}", a.accel[0], a.accel[1], a.accel[2]),
            ));
        }
        None => {
            state = State::Critical;
            rows.push(Row::new("合加速度 |g|", "没找到设备".to_string()).st(State::Critical));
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
            rows.push(Row::new("合角速度 |ω|", "没找到设备".to_string()).st(State::Critical));
        }
    }

    let summary = match (&acc, &gyr) {
        (Some(a), Some(w)) => format!(
            "|g| {:.1} · |ω| {:.1}",
            a.accel_magnitude(),
            w.magnitude() * 180.0 / std::f64::consts::PI
        ),
        _ => "缺设备".into(),
    };
    Panel {
        group: Group::Hat,
        title: "头部 IMU".into(),
        bus: "i2c-3".into(),
        state,
        summary,
        rows,
        actions: vec![],
        body: None,
        note: Some("判据：|g| 怎么翻都该 ≈9.8；|ω| 静止该 ≈0（动了才不为 0）".into()),
    }
}

pub(crate) fn panel_tof() -> Panel {
    match tof_read() {
        TofState::Missing => Panel {
            group: Group::Hat,
            title: "ToF".into(),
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
            title: "ToF".into(),
            bus: "i2c-3".into(),
            state: State::Critical,
            summary: e.clone(),
            rows: vec![Row::new("错误", e).st(State::Critical)],
            actions: vec![],
            body: None,
            note: Some("i2c3 的引脚复用换过来了吗？（架构 F.9）".into()),
        },
        TofState::Ok(f) => {
            // ⭐ 只把 **64 格的数据**交出去 —— 拼 HTML、配颜色都是渲染层的事
            let cells: Vec<(i32, u8)> =
                (0..64).map(|i| (f.dist[i], f.status[i])).collect();
            let state = if f.valid == 0 { State::Warning } else { State::Good };
            Panel {
                group: Group::Hat,
                title: "ToF".into(),
                bus: "i2c-3".into(),
                state,
                summary: format!("最近 {} mm", f.min_mm),
                rows: vec![
                    Row::new("有效格", format!("{}/64", f.valid)),
                    Row::new("最近 / 最远", format!("{} / {} mm", f.min_mm, f.max_mm)),
                    Row::new("平均", format!("{} mm", f.avg_mm)),
                ],
                actions: vec![],
                body: Some(Body::Grid8x8 { cells }),
                note: Some("手移近 → 格子变亮、数字变小（有方向性才算证明）".into()),
            }
        }
    }
}

pub(crate) fn panel_body_imu() -> Panel {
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
                note: Some("robotd 起了吗？（systemctl status robotd）".into()),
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
    // ⭐ 拿重力方向当水平仪 —— 复用 core 里同一套倾角公式（和头部那块一个算法）
    let grav = ImuReading { accel: s.grav, ..Default::default() };
    let (pitch, roll) = grav.tilt_deg();
    let gm = grav.accel_magnitude();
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
pub(crate) fn b64_encode(data: &[u8]) -> String {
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
pub(crate) fn half_scale(y: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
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
pub(crate) fn auto_levels_lut(y: &[u8]) -> [u8; 256] {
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
pub(crate) fn nv12_y_to_bmp(y: &[u8], w: usize, h: usize) -> Vec<u8> {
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

/// ⭐ 「盯着看（租约）」的状态（camd 写的 `/run/camd/watch.txt` 一行）。
///
/// ⚠️ `ends_in_s` 是 **Option**：不在租约里时那一段**缺席** ——
///    ⛔ 别拿 0 当"没有"（0 是"正好到点"，两件事）· ⭐ 而且**负数要认得**
///    （"已过期 3 秒"是事实，判据正是靠它抓"该停没停"）
#[derive(Default)]
pub(crate) struct WatchStatus {
    pub(crate) ts_ms: i64,
    pub(crate) state: String,   // watching / idle
    pub(crate) reason: String,  // never / timeout / manual
    pub(crate) fps: f64,
    pub(crate) secs: u64,
    pub(crate) frames: u64,
    pub(crate) failed: u64,
    pub(crate) ends_in_s: Option<i64>,
    pub(crate) mode: String,    // 空 = snap（默认）· stream
}

pub(crate) fn watch_parse(line: &str) -> Option<WatchStatus> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let mut w = WatchStatus::default();
    for tok in line.split_whitespace() {
        let (k, v) = match tok.split_once('=') {
            Some(kv) => kv,
            None => continue,
        };
        match k {
            "ts" => w.ts_ms = v.parse().unwrap_or(0),
            "state" => w.state = v.to_string(),
            "reason" => w.reason = v.to_string(),
            "fps" => w.fps = v.parse().unwrap_or(0.0),
            "secs" => w.secs = v.parse().unwrap_or(0),
            "frames" => w.frames = v.parse().unwrap_or(0),
            "failed" => w.failed = v.parse().unwrap_or(0),
            // ⚠️ 用 i64（认得负号）—— u64 会把 -3 读成解析失败 ⇒ 变成 None ⇒ 谎报"没在跑"
            "ends_in_s" => w.ends_in_s = v.parse().ok(),
            "mode" => w.mode = v.to_string(),
            _ => {}
        }
    }
    if w.state.is_empty() {
        return None;
    }
    Some(w)
}

/// 摄像头状态（camd 写的一行）。
#[derive(Default)]
pub(crate) struct CamStatus {
    pub(crate) ts_ms: i64,
    pub(crate) state: String,
    pub(crate) ok: Option<bool>,
    pub(crate) w: usize,
    pub(crate) h: usize,
    pub(crate) bytes: u64,
    pub(crate) mean: f64,
    pub(crate) var: f64,
    pub(crate) error: String,
    pub(crate) note: String,
    pub(crate) gain: u32,
    pub(crate) exp: u32,
    pub(crate) tries: u32,
    /// ⭐ 这一帧的**采集时刻**（µs，**单调时基** —— 和 IMU 的 `mono_us` 同一把尺子 ✓）
    /// ⚠️ 它和 `ts_ms`（墙钟、给人看"多久以前"）是**两件事** —— 见 [D-042]
    pub(crate) frame_ts_us: u64,
    /// ⭐ 这一帧编成 JPEG 花了多久（µs）—— 软件编码，这是笔要算的账 ✓
    pub(crate) jpg_us: u64,
}

pub(crate) fn cam_status_parse(line: &str) -> Option<CamStatus> {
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
            "frame_ts_us" => s.frame_ts_us = v.parse().unwrap_or(0),
            "jpg_us" => s.jpg_us = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    if s.state.is_empty() {
        return None;
    }
    Some(s)
}
