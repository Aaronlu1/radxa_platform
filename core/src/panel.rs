//! **面板契约** —— 模块自描述自己那一块。
//!
//! ⭐ 为什么要有它：以前每加一个模块，webd 里要加三处（解析器 + 面板函数 + 注册），
//!    构建侧还有四五处 —— **一共八处**。契约把这件电压成
//!    「**模块自己把面板描述出来**」，上层只负责取文件 → 解析 → 渲染：
//!
//! ```text
//! group=bus                       ← 归哪个子菜单
//! title=舵机总线
//! bus=ttyS2
//! state=good                      ← 判据的结果（**谁懂谁判**）
//! summary=10/10 在 · 7.3–7.5 V    ← 工作模式那一行
//! row=在 / 问|10/10|good|          ← 标签|值[|状态][|行内说明]
//! note=读得到反馈 = 它在           ← 最多一行
//! action=📷 抓一帧|cmd:snap|on|nav ← 标签|href[|on/off][|nav]
//! body=image:/run/camd/frame.nv12|640|480
//! body=grid8x8|12,5 13,5 …        ← (mm,status) 对，空格分隔
//! ```
//!
//! ⚠️⚠️ **三条规矩，都是踩出来的**：
//!  ① **契约只解决"怎么描述"，不解决"怎么判"。**
//!     判据留在**懂它、而且能单测**的地方（`judge.rs` / `robot-device`）。
//!     ⛔ **不要**把判据搬进配置文件 —— 那会把可测的东西变成不可测的。
//!  ② 分隔符是 `|`，**值里不许出现 `|` 或换行**（不做转义：这是内部契约，不是给人手写的）。
//!     四个字段的位置是**固定**的 —— 只要状态不要说明时写 `row=X|Y|good|`。
//!  ③ 缺 `title` 或没有 `state` → **整块丢掉**。宁可这块不显示，
//!     也不要渲染一个半截的面板 —— 「看着有数、其实缺一半」是最坏的那种假象。
//!
//! ⭐⭐ **这个模块同时管"产出"和"解析"** —— 于是格式**只有一处实现**，
//!    不可能再出现"产出侧和解析侧悄悄漂开"。`round_trip` 那条测试就是钉这个的。

use crate::State;

/// 调试模式的**子菜单**：按【物理单元】分，不按"我加的顺序"。
///
/// ⭐ 理由：调试的时候你手上摸的是**一块板/一条线**，不是"一个功能"。
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Group {
    Soc,
    Hat,
    Bus,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Soc, Group::Hat, Group::Bus];

    pub fn key(self) -> &'static str {
        match self {
            Group::Soc => "soc",
            Group::Hat => "hat",
            Group::Bus => "bus",
        }
    }
    /// 这一组的**抽象名**。
    ///
    /// ⚠️⚠️ **不许在这里写总线号。** 原来这里写的是 `HAT（i2c-2 / i2c-3）` 和
    ///    `舵机总线（ttyS2）` —— 那是**板级事实**，而 `core` 要**跨板子**。
    ///    🧪 2026-12-01 被 `tools/check-layers.sh` 抓出来（它现在是机械检查，不再靠自觉）。
    ///
    /// ⭐ 具体总线号由**每块面板自己的 `bus` 字段**带（那是**数据**，不是常量）；
    ///    子菜单要显示的话**在渲染那一侧拼** —— 那边手上就有那些面板。
    pub fn title(self) -> &'static str {
        match self {
            Group::Soc => "SoC 本体",
            Group::Hat => "HAT",
            Group::Bus => "总线",
        }
    }
    pub fn from_key(k: &str) -> Group {
        match k.trim() {
            "hat" => Group::Hat,
            "bus" => Group::Bus,
            _ => Group::Soc,
        }
    }
}

/// 面板里的一行：标签 + 值（+ 可选的行内说明）。
pub struct Row {
    /// ⚠️ `String` 不是 `&'static str`：标签可能是**算出来的**（比如 "ID 10"）。
    pub label: String,
    pub value: String,
    pub state: Option<State>,
    /// ⛔ 最多半行，只写"怎么判断对不对"
    pub hint: Option<String>,
}

impl Row {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Row {
        Row { label: label.into(), value: value.into(), state: None, hint: None }
    }
    pub fn st(mut self, s: State) -> Row {
        self.state = Some(s);
        self
    }
    pub fn hint(mut self, h: impl Into<String>) -> Row {
        self.hint = Some(h.into());
        self
    }
}

/// 面板里的一个按钮。
///
/// ⚠️⚠️ `nav` 是**必须分开的**（踩过）：
///   · `nav=false` → 动作类（录音/回放/抓帧）：走 fetch、**不跳页**
///   · `nav=true`  → **导航/下载类**（下载录音）：必须是**普通链接**
///   ⭐ 一开始给所有按钮都套了同一个 handler，于是「下载录音」被劫持 —— 点了没反应。
///     **"动作"和"下载"不是一回事。**
pub struct Action {
    pub label: String,
    pub href: String,
    pub on: bool,
    pub nav: bool,
}

impl Action {
    pub fn new(label: impl Into<String>, href: impl Into<String>) -> Action {
        Action { label: label.into(), href: href.into(), on: true, nav: false }
    }
    pub fn off(mut self, off: bool) -> Action {
        self.on = !off;
        self
    }
    pub fn navigate(mut self) -> Action {
        self.nav = true;
        self
    }
}

/// 面板里的**特殊可视化** —— ⭐ **描述"是什么"，不是"长什么样"**。
/// 怎么画（HTML？颜色？）是呈现层的事，不属于这里。
#[derive(Clone)]
pub enum Body {
    /// 一张图：NV12 帧的路径 + 尺寸。⚠️ 尺寸写在数据里，**不让上层去猜**
    Image { path: String, w: usize, h: usize },
    /// 8×8 距离矩阵：每格 `(mm, status)`
    Grid8x8 { cells: Vec<(i32, u8)> },
    /// 一个电平条：**给的是 dBFS 这个物理量**，画多宽是渲染层的事
    Meter { dbfs: f64 },
}

pub struct Panel {
    pub group: Group,
    pub title: String,
    /// 它挂在哪条总线上 —— 显示用（人读的标签，不是设备名）
    pub bus: String,
    pub state: State,
    /// ⭐ 工作模式那一行显示的东西：**一个关键数**（不是全部）
    pub summary: String,
    pub rows: Vec<Row>,
    pub actions: Vec<Action>,
    pub body: Option<Body>,
    /// ⛔ 最多一行，只写"怎么判断对不对"
    pub note: Option<String>,
}

/// ⭐⭐ **把面板渲染成契约文本** —— 产出侧唯一实现。
/// ⚠️ 改动这个格式 = 同时改了产出侧和解析侧（它们在同一条 round-trip 测试里）。
pub fn to_text(p: &Panel) -> String {
    let mut s = String::new();
    s.push_str(&format!("group={}\n", p.group.key()));
    s.push_str(&format!("title={}\n", p.title));
    if !p.bus.is_empty() {
        s.push_str(&format!("bus={}\n", p.bus));
    }
    s.push_str(&format!("state={}\n", p.state.cls()));
    s.push_str(&format!("summary={}\n", p.summary));
    for r in &p.rows {
        // ⭐ 四个字段都写出来（状态/提示可空）—— **产出和解析必须一一对应**。
        //    少了哪个字段，round-trip 那条测试就会红（它已经抓到我一次：hint 被丢了）
        s.push_str(&format!(
            "row={}|{}|{}|{}\n",
            r.label,
            r.value,
            r.state.map(|x| x.cls()).unwrap_or(""),
            r.hint.as_deref().unwrap_or("")
        ));
    }
    for a in &p.actions {
        s.push_str(&format!(
            "action={}|{}|{}|{}\n",
            a.label,
            a.href,
            if a.on { "on" } else { "off" },
            if a.nav { "nav" } else { "act" }
        ));
    }
    match &p.body {
        Some(Body::Image { path, w, h }) => {
            s.push_str(&format!("body=image:{path}|{w}|{h}\n"));
        }
        Some(Body::Grid8x8 { cells }) => {
            let c: Vec<String> = cells.iter().map(|(mm, st)| format!("{mm},{st}")).collect();
            s.push_str(&format!("body=grid8x8|{}\n", c.join(" ")));
        }
        Some(Body::Meter { dbfs }) => {
            s.push_str(&format!("body=meter|{dbfs:.1}\n"));
        }
        None => {}
    }
    if let Some(n) = &p.note {
        s.push_str(&format!("note={n}\n"));
    }
    s
}

/// **解析契约文本 → 面板**（解析侧唯一实现）。
pub fn parse(text: &str) -> Option<Panel> {
    let mut p = Panel {
        group: Group::Soc,
        title: String::new(),
        bus: String::new(),
        state: State::Muted,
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
                p.state = State::from_cls(v);
                has_state = true;
            }
            "summary" => p.summary = v.to_string(),
            "note" => p.note = Some(v.to_string()),
            "row" => {
                let f: Vec<&str> = v.split('|').collect();
                if f.len() >= 2 {
                    let mut r = Row::new(f[0], f[1]);
                    // ⚠️ 空串表示"这一格没有" —— **不能**把空串当成一个状态去查表
                    if let Some(sv) = f.get(2).filter(|x| !x.is_empty()) {
                        r = r.st(State::from_cls(sv));
                    }
                    if let Some(h) = f.get(3).filter(|x| !x.is_empty()) {
                        r = r.hint(*h);
                    }
                    p.rows.push(r);
                }
            }
            "action" => {
                let f: Vec<&str> = v.split('|').collect();
                if f.len() >= 2 {
                    let mut a = Action::new(f[0], f[1]);
                    if let Some(x) = f.get(2) {
                        a = a.off(*x == "off");
                    }
                    if f.get(3).map(|x| *x == "nav").unwrap_or(false) {
                        a = a.navigate();
                    }
                    p.actions.push(a);
                }
            }
            "body" => {
                if let Some(rest) = v.strip_prefix("image:") {
                    let f: Vec<&str> = rest.split('|').collect();
                    if f.len() >= 3 {
                        if let (Ok(w), Ok(h)) = (f[1].parse(), f[2].parse()) {
                            p.body = Some(Body::Image { path: f[0].to_string(), w, h });
                        }
                    }
                } else if let Some(rest) = v.strip_prefix("meter|") {
                    if let Ok(dbfs) = rest.trim().parse() {
                        p.body = Some(Body::Meter { dbfs });
                    }
                } else if let Some(rest) = v.strip_prefix("grid8x8|") {
                    let cells: Vec<(i32, u8)> = rest
                        .split_whitespace()
                        .filter_map(|c| {
                            let mut it = c.split(',');
                            Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
                        })
                        .collect();
                    if cells.len() == 64 {
                        p.body = Some(Body::Grid8x8 { cells });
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

/// 一个组里**最坏的状态** —— 子菜单标签上那个点用它。
///
/// ⭐ 这是"分组视图"的**必要配套**：当屏幕上只看得到选中的那一组时，
///    **别组出了问题必须还能在某处看见** —— 否则"更清晰"就变成了"看不见"。
///
/// ⚠️ 起点是 **`Muted` 不是 `Good`**（测试抓出来的）：
///    从 Good 起折叠的话，"这一组全是【未接入】"会报成 **正常** —— 那是骗人的。
pub fn group_state(panels: &[Panel], g: Group) -> State {
    panels
        .iter()
        .filter(|p| p.group == g)
        .fold(State::Muted, |acc, p| acc.worst(p.state))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn 假面板() -> Panel {
        Panel {
            group: Group::Bus,
            title: "舵机总线".into(),
            bus: "ttyS2".into(),
            state: State::Good,
            summary: "10/10 在 · 7.3–7.5 V".into(),
            rows: vec![
                Row::new("在 / 问", "10/10").st(State::Good),
                Row::new("电压", "7.3–7.5 V"),
                Row::new("ID 20", "pos 2129").st(State::Good).hint("就位"),
            ],
            actions: vec![
                Action::new("🎙 录音", "/rec"),
                Action::new("⬇ 下载", "/rec.wav").navigate(),
                Action::new("🔊 回放", "/play").off(true),
            ],
            body: None,
            note: Some("读得到反馈 = 它在".into()),
        }
    }

    /// ⭐⭐ **这条测试是"格式只有一处实现"的保证。**
    /// 产出和解析在同一个模块里，于是可以**往返验**：
    /// 如果哪天有人只改了一边，这条立刻红。
    #[test]
    fn round_trip_产出和解析必须对得上() {
        let p = 假面板();
        let text = to_text(&p);
        let q = parse(&text).expect("自己产出的东西自己得认");
        assert_eq!(q.title, p.title);
        assert_eq!(q.group, p.group);
        assert_eq!(q.state, p.state);
        assert_eq!(q.summary, p.summary);
        assert_eq!(q.note, p.note);
        assert_eq!(q.rows.len(), p.rows.len());
        assert_eq!(q.rows[0].label, "在 / 问");
        assert_eq!(q.rows[0].state, Some(State::Good));
        assert_eq!(q.rows[1].state, None);
        assert_eq!(q.rows[2].hint.as_deref(), Some("就位"));
        assert_eq!(q.actions.len(), 3);
        assert!(q.actions[1].nav, "下载类要认得出是导航");
        assert!(!q.actions[0].nav, "动作类不该被当成导航");
        assert!(!q.actions[2].on, "off 的按钮要认得出");
    }

    #[test]
    fn body_也要往返() {
        let mut p = 假面板();
        p.body = Some(Body::Image { path: "/run/camd/frame.nv12".into(), w: 640, h: 480 });
        let q = parse(&to_text(&p)).unwrap();
        match q.body {
            Some(Body::Image { path, w, h }) => {
                assert_eq!(path, "/run/camd/frame.nv12");
                assert_eq!((w, h), (640, 480));
            }
            _ => panic!("image 那个 body 没往返成功"),
        }

        let mut m = 假面板();
        m.body = Some(Body::Meter { dbfs: -35.4 });
        match parse(&to_text(&m)).unwrap().body {
            Some(Body::Meter { dbfs }) => assert!((dbfs + 35.4).abs() < 0.05),
            _ => panic!("meter 没往返成功"),
        }

        let mut g = 假面板();
        let cells: Vec<(i32, u8)> = (0..64).map(|i| (100 + i, 5u8)).collect();
        g.body = Some(Body::Grid8x8 { cells: cells.clone() });
        let q = parse(&to_text(&g)).unwrap();
        match q.body {
            Some(Body::Grid8x8 { cells: c }) => assert_eq!(c, cells),
            _ => panic!("8×8 那个 body 没往返成功"),
        }
    }

    /// ⚠️ 缺 `title` 或 `state` → **整块丢掉**，不渲染半截面板
    #[test]
    fn 缺关键字段就整块丢掉() {
        assert!(parse("").is_none());
        assert!(parse("group=bus\nstate=good").is_none(), "没 title");
        assert!(parse("group=bus\ntitle=某某").is_none(), "没 state");
        assert!(parse("group=bus\ntitle=某某\nstate=good").is_some());
    }

    #[test]
    fn 坏行不致命_好行照样认() {
        let t = "group=hat\ntitle=音频\nstate=warning\n乱码一行\nrow=只有标签\nrow=电平|-35 dBFS|good\n";
        let p = parse(t).expect("关键字段都在，就该认");
        assert_eq!(p.rows.len(), 1, "残缺的 row 要丢掉，不能编一个出来");
        assert_eq!(p.state, State::Warning);
    }

    #[test]
    fn 组状态从_未接入_起折叠() {
        let only_muted = vec![Panel { state: State::Muted, ..假面板() }];
        assert_eq!(group_state(&only_muted, Group::Bus), State::Muted, "全未接入不能报正常");
        assert_eq!(group_state(&[], Group::Soc), State::Muted, "空组也不能报正常");
        let mixed = vec![
            Panel { group: Group::Hat, state: State::Good, ..假面板() },
            Panel { group: Group::Hat, state: State::Critical, ..假面板() },
        ];
        assert_eq!(group_state(&mixed, Group::Hat), State::Critical, "取最坏");
    }
}
