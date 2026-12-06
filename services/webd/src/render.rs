//! 渲染器：页面壳 + 工作 / 调试两种视图
//!
//! > 从 `main.rs` 拆出来的（2026-12-02）· ⭐ **行为一字未改**，只是搬家。
//! > ⚠️ 边界是文件里原有的 `// ── XXX ──` 分节（对照过行号，不是机械按行数）。

use crate::*;

// ── 渲染器 ──────────────────────────────────────────────────────
/// ⚠️ CSS 用 const + push_str 拼，**不用 format!** —— CSS 里 `{}` 太多，
///    走 format! 就得把每个大括号写成 `{{ }}`，改一次错一次。
/// ⭐ **平台上的硬件主控**（板子）—— 现在只有一块；以后加更多就往上加。
///    指示灯标出**当前正在跑的这一块** ✓（"当前用的是它"，而不是再写一句"正常"）
pub(crate) struct Board {
    pub name: &'static str,
    pub active: bool,
}
pub(crate) const BOARDS: &[Board] = &[Board { name: "Radxa Zero 3w", active: true }];

/// ⭐ **Logo**：内联 SVG —— ⛔ **不引外部资源**（这个页面永远是"一个 HTML ✓"，
///    而且板子上不一定有网）。画的是一块**带引脚的板子**：一眼看出"这是硬件平台"。
pub(crate) const LOGO: &str = r##"<svg class="logo" viewBox="0 0 24 24" fill="none" aria-hidden="true"><rect x="5" y="5" width="14" height="14" rx="2.5" stroke="#3ddc84" stroke-width="1.6"/><rect x="9.5" y="9.5" width="5" height="5" rx="1" fill="#3ddc84" opacity=".85"/><g stroke="#98a2b3" stroke-width="1.3" stroke-linecap="round"><path d="M9 2.6v2M12 2.6v2M15 2.6v2M9 19.4v2M12 19.4v2M15 19.4v2M2.6 9h2M2.6 12h2M2.6 15h2M19.4 9h2M19.4 12h2M19.4 15h2"/></g></svg>"##;

pub(crate) const CSS: &str = r#"
:root{color-scheme:dark;
 --plane:#0a0c10;--surface:#161a21;--ink:#eef1f5;--ink2:#98a2b3;
 --border:rgba(255,255,255,.10);
 --good:#3ddc84;--warning:#fbb315;--serious:#f18a59;--critical:#ef4b4b;}
*{box-sizing:border-box}
body{margin:0;color:var(--ink);
 /* ⭐ 背景不再是一块死黑：两团很淡的光晕，看得出"这是块板子的控制台" */
 background:
   radial-gradient(1100px 520px at 12% -12%, #16202e 0%, transparent 62%),
   radial-gradient(900px 460px at 92% -6%, #1d1a2c 0%, transparent 58%),
   var(--plane);
 background-attachment:fixed;
 font:13px/1.45 system-ui,-apple-system,"Segoe UI","Noto Sans CJK SC",sans-serif;}
.wrap{max-width:1180px;margin:0 auto;padding:14px 14px 34px}
/* ⭐ 品牌区：Logo + 主名（**主名是这个平台**，不是某块板子） */
header{display:flex;align-items:center;gap:12px;margin-bottom:14px;flex-wrap:wrap}
.brand{display:flex;align-items:center;gap:9px}
.logo{width:24px;height:24px;flex:none;display:block}
h1{font-size:15px;margin:0;font-weight:650;letter-spacing:.2px}
/* ⭐ 副标题 = **硬件主控**（以后会有更多块）—— ⭐ 指示灯标出**当前正在跑的那块** */
.boards{display:flex;align-items:center;gap:12px;flex-wrap:wrap}
.boards .b{display:flex;align-items:center;gap:6px;color:var(--ink2);font-size:11.5px}
.boards .b.on{color:var(--ink)}
.live{width:7px;height:7px;border-radius:50%;background:#4a5568;flex:none}
.live.on{background:var(--good);box-shadow:0 0 7px var(--good)}
.sub{color:var(--ink2);font-size:11px}
.spacer{flex:1}
/* ⭐ 传输层那一排（`/ws-test`）—— 形状同调试子菜单：**选中的那条亮着** */
.links a.lk{display:inline-block;margin-right:4px;padding:3px 9px;font-size:11.5px;
 border:1px solid var(--border);border-radius:7px;background:var(--surface);
 color:var(--ink2);text-decoration:none}
.links a.lk:hover{border-color:#519ced}
.links a.lk.on{color:var(--ink);border-color:#519ced}
/* ⭐⭐ **左菜单 + 右内容**（2026-12-05 改的布局，见 [界面统一-方案]）
   ⚠️ 菜单在**刷新区 `#live` 外面**：自动刷新永远不碰它 ⇒ 选中态稳、不会闪 ✓
   （这是"导航常驻"那条通用做法，不是照抄哪个产品） */
.cols{display:flex;gap:16px;align-items:flex-start}
.side{flex:0 0 150px;display:flex;flex-direction:column;gap:3px;position:sticky;top:12px}
.side a{padding:7px 11px;font-size:12.5px;color:var(--ink2);text-decoration:none;
 border-radius:8px;border:1px solid transparent}
.side a:hover{background:var(--surface);color:var(--ink)}
/* ⚠️ 选中态是**实色块** —— 🧪 原来（页签那一版）只换一档背景色，用户说"完全看不出来" */
.side a.on{background:#519ced;color:#0a0c10;font-weight:650}
.side a.ext{border-color:var(--border)}          /* 外链：画个框，看得出"这是另一台东西" */
.side .sect{font-size:10.5px;color:var(--ink2);opacity:.7;padding:9px 11px 1px}
.content{flex:1;min-width:0}
/* 窄屏（手机看）就堆成一列 —— ⛔ 不硬撑两栏 */
@media (max-width:720px){
  .cols{flex-direction:column}
  .side{flex-direction:row;flex-wrap:wrap;position:static;flex:1 1 auto}
}
.rate{color:var(--ink2);font-size:11px}
.rate select{background:var(--surface);color:var(--ink);border:1px solid var(--border);
 border-radius:6px;padding:3px 5px;font-size:11px;font-family:inherit}
/* 状态：色 + 图标 + 文字（⚠️ **好状态那个字不印出来** —— 见 `state_word`）。
   `.wstate` 那一列**留着宽度**：坏状态的字一出现，位置才不跳。 */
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
   ⭐ 每组带一个状态点（+ 出问题时那个词）：**只看得到选中那组时，
      别组的问题必须还能看见**，否则"更清晰"就变成了"看不见"。 */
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
/* ⭐ 日志那条 `pre.log`（日志页那块）—— **必须有滚动框**：
   ⚠️ 原来**一条 `pre` 规则都没有** ⇒ 200 行把整页撑得老长，还不能滚
   （而调试页那个折叠块有 `details pre{max-height:50vh;overflow:auto}` —— 两边不一致）
   🧪 2026-12-05 用户："会超出页面布局，没有像 trace-view 那样可以左右上下拖动" */
pre.log{margin:0;max-height:60vh;overflow:auto;white-space:pre;font-size:11px;line-height:1.5}
/* ⭐ 嵌进来的时序面板（`/trace`）—— 给它一块够大的地方，别让它缩成一条缝 */
iframe.embed{width:100%;height:74vh;border:1px solid var(--border);border-radius:10px;background:var(--plane)}
summary{cursor:pointer;padding:8px 12px;font-size:11px;color:var(--ink2)}
details pre{margin:0;padding:0 12px 12px;max-height:50vh;overflow:auto;font-size:11px;
 line-height:1.5;white-space:pre-wrap;word-break:break-all;
 font-family:ui-monospace,SFMono-Regular,Menlo,Consolas,monospace}
footer{color:var(--ink2);font-size:10.5px;margin-top:12px}
footer a{color:var(--ink2)}
"#;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    Work,
    Debug,
    /// ⭐ **日志页**（`/log`）—— 和工具页相反：它**要**自刷新（看日志就是要看它动）。
    ///    `#live` 的 api 指到 `/api/log` ✓
    ///
    /// 🧪 2026-12-04：用户说「网页日志好像没有了」——
    ///    块其实**还在**（`/debug` 上那个折叠块 ✓），但**没有任何入口指向它** ✗
    ///    （`/log` 那条路由**没人链接**）→ 等于看不见 ✓
    Log,
    /// ⭐ **工具页**（`/ws-test` 链路测试）：**不自刷新**（`api` 是空串）+ 菜单高亮「链路」。
    ///
    /// ⚠️⚠️ **工具页必须有这么一个"不自刷新"的模式**，不能借 `Debug`：
    ///    借了的话 `#live` 会带着 `data-api="/api/debug"`，
    ///    于是 **JS 每 N 秒把整块内容换掉** —— 工具页里的**按钮和日志会全没**。
    ///    🧪 2026-12-03 真写错过（`/ws-test` 第一版就是借的 Debug）。
    ///    🔁 同 [08-界面与面板] 那条规矩：**动作/工具不能挂在自刷新的页上**。
    ///    表现：`#live` 不带 `data-api`，而 JS 那边**没有 data-api 就不起定时器**。
    Link,
    /// ⭐ **时序面板**（`/trace`）—— **把宿主机上那个面板嵌进来**（iframe）。
    ///    ⚠️ 面板本身**跑在你电脑上**（要写你电脑的盘、调你的 VS Code），⛔ 不在板子上；
    ///    这里只是**给它一个位子**（用户 2026-12-06："不能直接嵌入在当前网页内吗？像日志一样"）。
    ///    ⛔ 不自刷新：里面是个活页面，刷它等于每 5 秒重载那个面板 ✗
    Trace,
}

/// ⭐⭐ **左边那个菜单**：`(菜单要的 key, 显示名, 链接)` —— 加一项就在这儿加一行。
/// ⚠️ 每一项都是**真链接**（可收藏、可前进后退、没 JS 也能用）——
///    ⛔ 不用前端框架，也不需要 JS 路由（webd 的零依赖原则）。
const MENU: &[(&str, &str, &str)] = &[
    ("work", "总览", "/"),
    ("debug", "调试", "/debug"),
    ("log", "日志", "/log"),
    ("link", "链路", "/ws-test"),
    ("trace", "时序", "/trace"),
];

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
pub(crate) const JS: &str = r#"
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
      .then(function (t) { if (t !== null) swap(t); })
      .catch(function () { /* 板子忙/断线：这一拍不更新，下一拍再来 */ });
  }

  // ⭐⭐ **换内容之前先把"有状态的 DOM"记下来，换完再放回去**（2026-12-05 加）
  //    ⚠️ 不记的话，`innerHTML = t` 会把**滚动位置**和 **`<details>` 的开合**一起冲掉：
  //       🧪 用户报的"调试界面仍然会有一闪而过的日志"、"日志滚着滚着回顶"都是它。
  //    ⭐ 按下标对（前后结构一样）—— 这正是 D-030 那条"`#live` 里装什么、api 就回什么"
  //       保证的；形状一旦对不上，这里就只是"尽力而为"，不会报错。
  function snap() {
    var s = [], n = el.querySelectorAll('*'), i;
    for (i = 0; i < n.length; i++) {
      s.push([n[i].scrollTop || 0, n[i].scrollLeft || 0, n[i].open ? 1 : 0,
              n[i].tagName === 'DETAILS' ? 1 : 0]);
    }
    return s;
  }
  function fix(s) {
    if (!s) return;
    var n = el.querySelectorAll('*'), i;
    for (i = 0; i < n.length && i < s.length; i++) {
      if (s[i][0]) n[i].scrollTop = s[i][0];
      if (s[i][1]) n[i].scrollLeft = s[i][1];
      if (s[i][3]) n[i].open = !!s[i][2];   // ⚠️ 只对 `<details>` 动 `open`
    }
  }
  function swap(t) {
    var s = snap();
    el.innerHTML = t;
    fix(s);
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
          swap(t);
          el.dataset.api = api;      // ⭐ 之后每拍只刷这一组
        }
      });
    return false;
  };

  // ⭐⭐ **没有 `data-api` = 这一页不自刷新**（工具页，比如 `/ws-test`）。
  //    ⚠️ 必须**显式判**：不判的话每 N 秒白打一个 404（`fetch(undefined)`），
  //       而且一旦哪天"空 api"变成了别的行为，就会**把工具页自己的内容冲掉**。
  if (el.dataset.api) {
    var sel = document.getElementById('rate');
    if (sel) sel.value = String(rate());
    schedule();
    // 先等页面画完再开始轮询，避免一上来就抢带宽
    window.addEventListener('load', function () { setTimeout(tick, 200); });
  }
})();
"#;

/// ⭐ `extra` 是**刷新区之外**（`#live` 后面）那一块 —— 给"不该被自动刷新动到"的东西用。
///
/// ⚠️⚠️ 为什么要有这个槽（🧪 2026-12-05 用户报"调试界面仍然会有一闪而过的日志"）：
///   调试页原来把日志块 + 两个链接**拼在 `inner` 里**（= 塞进 `#live`），
///   而 `/api/debug` 回的是 `render_debug_cards()` —— **不含**日志块
///   ⇒ 页面加载后第一次轮询（5 秒）**就把日志块整个抹掉**（不是"闪"，是**没了**）。
///   ⇒ 要么让 api 也回日志（每 5 秒白传 200 行 ✗ 那是当初特意避开的），
///     要么**把它放到刷新区外面** ← 选了这条（日志本来也不需要自己刷）。
///   🔁 同 [D-030](../../cmemory/10-决策日志.md)：**`#live` 里装什么，那个 api 就回什么**；
///      而"有状态的 DOM"（折叠块、滚动位置）**最好根本不在刷新区里**。
pub(crate) fn page_shell(mode: Mode, inner: &str, extra: &str) -> String {
    let host = html_escape(&read_trim("/etc/hostname"));
    let kern = html_escape(&read_trim("/proc/sys/kernel/osrelease"));
    // ⭐ **副标题 = 硬件主控**：以后会有更多块 —— 加一块就往上加一行 ✓
    //    指示灯标出**当前正在跑的这一块** ✓（"当前用的是它"，而不是再写一句"正常"）
    let boards: String = BOARDS
        .iter()
        .map(|b| {
            format!(
                "<span class=\"b{on}\"><span class=\"live{on}\"></span>{name}</span>",
                on = if b.active { " on" } else { "" },
                name = html_escape(b.name)
            )
        })
        .collect::<Vec<_>>()
        .join("");
    // ⚠️ `Static`/`Link` 的 api 是**空串** —— 下面会**整个省掉 `data-api` 属性**
    //    （不能写成 `data-api=""`：那是个"有值但为空"的属性，JS 那边判不出来）。
    let (nav, api) = match mode {
        Mode::Work => ("work", "/api/work"),
        Mode::Debug => ("debug", "/api/debug"),
        Mode::Log => ("log", "/api/log"), // ⭐ 日志页：自己刷自己
        Mode::Link => ("link", ""),       // 链路工具页：不自刷新，菜单高亮"链路"
        Mode::Trace => ("trace", ""),     // 时序面板：不自刷新（里面是活的 iframe）
    };
    let api_attr = if api.is_empty() {
        String::new()
    } else {
        format!(" data-api=\"{api}\"")
    };
    let mut h = String::with_capacity(8192 + inner.len());
    h.push_str("<!doctype html>\n<html lang=\"zh-CN\"><head><meta charset=\"utf-8\">\n");
    h.push_str("<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n");
    // ⚠️ 这里【故意没有】meta refresh —— 整页刷新已经换掉了，见 JS 那段注释
    // ⭐ 标签页/收藏夹那一栏也换成**平台名**（那是"这个网页叫什么"最显眼的一处）——
    //    ⚠️ 后面仍跟着 hostname：**多块板子各开一个标签时，得能分得清谁是谁**。
    h.push_str(&format!(
        "<title>Linux Develop Platform · {host}</title>\n\
         <style>{CSS}</style></head><body><div class=\"wrap\">\n"
    ));
    // ⚠️ "刷新"那个下拉在**不自刷新的页上要藏掉** —— 一个点了没用的控件比没有更糟
    //    （和 `08-界面与面板` 那条同源：**忙时按钮变灰，不隐藏；但一个永远无效的控件不该在**）。
    let rate_ctl = if api.is_empty() {
        String::new()
    } else {
        "<label class=\"rate\">刷新 <select id=\"rate\" onchange=\"setRate(this.value)\">\
           <option value=\"1\">1 秒</option><option value=\"2\">2 秒</option>\
           <option value=\"5\">5 秒</option><option value=\"10\">10 秒</option>\
           <option value=\"30\">30 秒</option></select></label>"
            .to_string()
    };
    // ⭐ **左边的菜单**（常驻、在 `#live` 外面 —— 自动刷新永远不碰它）
    let mut side = String::new();
    for (key, label, href) in MENU {
        side.push_str(&format!(
            "<a class=\"{on}\" href=\"{href}\">{label}</a>",
            on = if *key == nav { "on" } else { "" }
        ));
    }
    h.push_str(&format!(
        "<header>\
           <span class=\"brand\">{LOGO}<h1>Linux Develop Platform</h1></span>\
           <span class=\"boards\">{boards}</span>\
           <span class=\"sub\">{kern}</span>\
           <span class=\"spacer\"></span>{rate_ctl}\
         </header>\n\
         <div class=\"cols\">\n<nav class=\"side\">{side}</nav>\n<div class=\"content\">\n"
    ));
    // ⭐ 只有这一块会被换掉 —— 头、尾、模式、滚动位置都不动
    //    （`Static`/`Link` 下连 `data-api` 都没有 → 这一块**谁都不动它**）
    h.push_str(&format!("<div id=\"live\"{api_attr}>\n{inner}\n</div>\n"));
    // ⭐ 刷新区**之外**那一块（见函数头的 `extra` 说明）—— 自动刷新永远不碰它
    h.push_str(extra);
    // 关掉 `content` / `cols` 两个盒子（和上面那两行配对）
    h.push_str("</div>\n</div>\n");
    // ⭐ 页脚带上**这张卡的版本** —— "手里这张是哪次构建"必须能一眼看到。
    //    🧪 已经吃过一次亏：烧出来的卡少两个服务，**老卡上完全看不出来**。
    let ver = card_version()
        .map(|v| format!(" · 版本 {v}"))
        .unwrap_or_default();
    h.push_str(&format!(
        "<footer>局域网明文（Basic 认证）· 别暴露到公网{ver}\
         <noscript> · ⚠️ 没开 JS：页面不会自动更新，手动刷新即可</noscript></footer>\n"
    ));
    h.push_str(&format!(
        "<script>window.WEB_DEFAULT_RATE={REFRESH_SECS};</script>\n<script>{JS}</script>\n"
    ));
    h.push_str("</div></body></html>");
    h
}

/// ⭐ **状态词的呈现** —— **好状态不写字**。
///
/// 用户 2026-12-04：*"有了指示灯，就不要有正常这样的字样，避免重复，要保持页面精简"*。
///    → 好状态是"**没什么可报的**"：指示灯（图标 + 颜色）本身就是那个字 ✓
/// ⚠️ **但坏状态照写** —— 那会儿字是**信息**（"注意/异常/故障"是三件不同的事），
///    不是重复；而且**字一出现本身就是警报**（一整列干净的行里冒出一个红字，
///    眼睛自己会停在那儿 —— 这比每行都印个字更好用）。
/// ⛔ **词一个字都没丢：始终进 `title=`** —— 悬停看得到、屏幕阅读器读得到 ✓
///    （三重编码里"文字"那一重从"印在脸上"改成"随叫随到"）
/// ⭐ **形状那一重只剩两种**（同一天用户定的，见 `core::State::icon`）：
///    **实心圆 `●` = 有状态（好坏看颜色）· 空心圆 `○` = 未接入**。
///    ⚠️ ⇒ **"注意 / 异常 / 故障"在色盲和打印下分不开**（只有颜色不同）——
///       这不是新引进的（原来 `注意`/`异常` 都是 `▲`，本来就分不开），
///       而是**明确接受**它，换来"一眼看得出是好是坏"。**别当成 bug 去"修"。**
fn state_word(st: State) -> (String, &'static str) {
    let w = st.text();
    let shown = if st == State::Good { "" } else { w };
    (format!(" title=\"{w}\""), shown)
}

/// **工作模式**：每模块一行，一屏看完 —— 只回答"这台机器现在正不正常"。
pub(crate) fn render_work() -> String {
    page_shell(Mode::Work, &render_work_rows(), "")
}

/// 工作模式那几行的**片段**（局部刷新换的就是这一块）。
pub(crate) fn render_work_rows() -> String {
    let panels = build_panels();
    let mut rows = String::new();
    for p in &panels {
        let (s_title, s_word) = state_word(p.state);
        rows.push_str(&format!(
            "<div class=\"wrow\">\
               <span class=\"dot {cls}\">{ic}</span>\
               <span class=\"wname\">{title}</span>\
               <span class=\"wbus\">{bus}</span>\
               <span class=\"wstate {cls}\"{s_title}>{s_word}</span>\
               <span class=\"wval\">{val}</span>\
             </div>",
            cls = p.state.cls(),
            ic = p.state.icon(),
            title = html_escape(&p.title),
            bus = p.bus,
            val = html_escape(&p.summary),
        ));
    }
    format!("<div class=\"work\">\n{rows}</div>")
}



/// 子菜单标签栏（每组带一个状态点 + 文字）。
///
/// ⭐ **总线号是在这儿【拼】出来的，不是写在 `core` 里的常量。**
///    🧪 原来 `core::panel::Group::title()` 返回 `HAT（i2c-2 / i2c-3）` ——
///    那是**板级事实住在 core 里**，被 `tools/check-layers.sh` 抓了。
///    ⭐ 现在 core 只给抽象名（`HAT` / `总线`），具体是哪条总线**从面板数据里取**
///    （每块面板本来就带 `bus=`）—— 「事实由数据带，不由常量带」。
pub(crate) fn render_subtabs(panels: &[Panel], cur: Group) -> String {
    let mut s = String::from("<nav class=\"subtabs\">");
    for g in Group::ALL {
        let st = group_state(panels, g);
        let on = if g == cur { " class=\"on\"" } else { "" };
        let (s_title, s_word) = state_word(st);
        // 这一组下面出现过哪些总线（去重、保持出现顺序）
        let mut buses: Vec<&str> = Vec::new();
        for p in panels.iter().filter(|p| p.group == g) {
            if !p.bus.is_empty() && !buses.contains(&p.bus.as_str()) {
                buses.push(p.bus.as_str());
            }
        }
        let title = if buses.is_empty() {
            g.title().to_string()
        } else {
            format!("{}（{}）", g.title(), buses.join(" / "))
        };
        s.push_str(&format!(
            "<a{on} href=\"/debug?g={key}\" data-api=\"/api/debug?g={key}\" onclick=\"return tab(this)\">\
             <span class=\"dot {cls}\">{ic}</span>{title}\
             <span class=\"sstate {cls}\"{s_title}>{s_word}</span></a>",
            key = g.key(),
            cls = st.cls(),
            ic = st.icon(),
            title = title,
        ));
    }
    s.push_str("</nav>");
    s
}

/// **调试模式**：卡片 + 原始值 + 判据 + 动作 —— 独立测任何一个模块。
/// `g` 是当前选中的子菜单：**只渲染那一组**（也意味着别组的数据不刷新）。
pub(crate) fn render_debug(g: Group) -> String {
    // ⚠️ 这里原来印的是 `/var/log/syslog` —— **路径改名（内存那份）之后漏改的**：
    //    2026-12-04 起活的那份在 `/run/log/syslog`（默认不写 SD，见 `machine.conf`）。
    //    ⭐ 用常量 `SYSLOG` 拼，**别手抄路径** —— 抄一次就有一处会过期。
    let (log_ls, log_src) = log_lines("", "");
    let log = format!(
        "<details><summary>日志 · {} 最后 {LOG_LINES} 行（点开；⛔ 这一块**不跟着自动刷新**）\
         </summary>{}</details>",
        log_src.label(),
        log_pre(&log_ls)
    );
    // ⚠️ 日志**不参与自动刷新**（200 行每一次都传一遍太浪费，而且会打断阅读）——
    //    它只在打开页面时抓一次，要看新的就手动刷。
    // ⭐ 一个入口：WebSocket 链路测试页（`ws://` 不能在地址栏敲，得有这一页）
    let ws_link = "<p class=\"muted\">链路测试：<a href=\"/ws-test\">WebSocket 探针</a> \
                   —— 连上看 <code>carrier=</code>（wifi/usb）和每次心跳的 RTT。</p>";
    // ⭐ 那个折叠块**默认展开**：日志本来就该一眼看见（原来折叠着 → 用户以为"没有了"）
    let log = log.replace("<details>", "<details open>");
    let log_link = "<p class=\"muted\">日志：<a href=\"/log\">单独一页看</a>（会自己刷新）—— 下面也有一份。</p>";
    // ⭐ 日志块 + 那两个链接**放到 `#live` 外面**（第三个参数）——
    //    ⛔ 放进 `inner` 的话，5 秒后 `/api/debug` 一回来它们就**整个没了**（见 `page_shell` 头）
    page_shell(Mode::Debug, &render_debug_cards(g),
               &format!("{ws_link}\n{log_link}\n{log}"))
}

/// 调试模式那一组卡片的**片段**（不含日志）。
pub(crate) fn render_debug_cards(g: Group) -> String {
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
            let hint = match &r.hint {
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
        // ⭐ `core` 只描述"**有什么**"（一张图 / 一个矩阵 / 一个电平条），
        //    **怎么画是这一层的事** —— 所以下面三个渲染函数都在这儿。
        let body = match &p.body {
            Some(Body::Image { path, w, h }) => nv12_to_data_uri(path, *w, *h).unwrap_or_default(),
            Some(Body::Grid8x8 { cells }) => render_tof_grid(cells),
            Some(Body::Meter { dbfs }) => render_meter(*dbfs),
            None => String::new(),
        };
        let note = match &p.note {
            Some(n) => format!("<p class=\"cnote\">{}</p>", html_escape(n)),
            None => String::new(),
        };
        let (s_title, s_word) = state_word(p.state);
        cards.push_str(&format!(
            "<section class=\"card\">\
               <div class=\"chead\">\
                 <span class=\"dot {cls}\">{ic}</span><b>{title}</b>\
                 <span class=\"chip\">{bus}</span>\
                 <span class=\"cstate {cls}\"{s_title}>{s_word}</span>\
               </div>\
               <div class=\"rows\">{rows}</div>{body}{acts}{note}\
             </section>\n",
            cls = p.state.cls(),
            ic = p.state.icon(),
            title = html_escape(&p.title),
            bus = p.bus,
        ));
    }
    // ⚠️ 这里**只返回卡片**，不套 page_shell —— 它是给局部刷新用的片段。
    //    （踩过：改名时把原来的 page_shell 调用留在里面了，于是
    //      `/api/debug` 每次返回**整页**，而 JS 把整页塞进 #live ——
    //      页面上就出现了两个页头。**"片段"和"整页"必须泾渭分明。**）
    format!("{tabs}\n<div class=\"grid\">\n{cards}</div>")
}

/// ⭐ **单独的日志页**（`/log`）—— `Mode::Log` 把 `#live` 的 api 指到 `/api/log`，
/// 所以它**自己刷自己** ✓（看日志就是要看它动）。
/// ⭐ **过滤行**：一排链接，**复用调试子菜单那套**（`tab()` ✓ 零新 JS）。
/// ⚠️ 链接里**两个条件都带着**（换模块时级别不丢 ✓）；
///    而且 `href` 是**真的 URL** ✓ —— 没 JS 时它就是普通跳转，照样能用 ✓
fn log_filter_row(label: &str, opts: &[(String, String, String)], href: impl Fn(&str) -> String) -> String {
    let mut h = format!("<span class=\"muted\">{label}：</span>");
    for (text, val, api) in opts {
        h.push_str(&format!(
            "<a class=\"chip\" href=\"{}\" data-api=\"{}\" onclick=\"return tab(this)\">{}</a> ",
            href(val),
            api,
            html_escape(text)
        ));
    }
    h
}

pub(crate) fn render_log_page(u: &str, m: &str) -> String {
    page_shell(Mode::Log, &log_card(u, m), "")
}

/// ⭐ **时序面板那一页**（`/trace`）—— 把**宿主机上那个面板**嵌进来（iframe）。
///
/// ⚠️⚠️ **面板不在板子上**：`tools/trace-view.py` 跑在**你电脑**上（它要写你电脑的盘、
///    要调你的 VS Code 打开波形）。板子这里**只是给它一个位子** ——
///    🧪 用户 2026-12-06："*工具中时序面板，不能直接嵌入在当前网页内吗？像日志一样*"
///    （⭐ 之前我理解成"只放一条外链"，用户当场纠正过；这次是他要嵌进来）
///
/// ⚠️ **地址只能配**（`WEBD_TRACE_URL`）：板子**不知道**你电脑的 IP，也**探测不到**
///    （它俩不在一个网段）⇒ 没配就**明确说"没配"**，⛔ 不摆一个永远连不上的框。
/// ⚠️ 配了但面板没起来，iframe 里会是浏览器的"连不上"—— 那是**如实**的（面板确实没起）。
pub(crate) fn render_trace_page() -> String {
    let body = match config::trace_url() {
        Some(u) => {
            let ue = html_escape(&u);
            // ⭐ 地址是**谁给的**要标出来：面板自己上报的（跟着变）／配置里写死的（可能过期）
            let from = if config::trace_url_is_runtime() {
                "（⭐ 地址是**面板自己上报**的 —— 它重启/换 IP 都会自动跟）"
            } else {
                "（⚠️ 地址来自 `board/machine.conf` 的 <code>WEBD_TRACE_URL</code> —— \
                 那是**写死**的，面板换了地址就得改；面板一起来就会自动改成上报模式）"
            };
            format!(
                "<div class=\"card\"><h2>时序面板</h2>\
                 <p class=\"muted\">面板跑在 <b>你这台电脑</b>上：<code>{ue}</code>{from}<br>\
                 它要写你电脑的盘、要调你的 VS Code 打开波形，所以**不在板子上**。\
                 这一页只是把它嵌进来。<br>\
                 ⚠️ 面板**没起来**的话，这个框里会显示连不上 —— 那就是它真的没起：\
                 在你电脑上跑 <code>make panel</code>（⭐ 也可以装成自起：<code>make panel-install</code>）。</p>\
                 <p><a class=\"chip\" href=\"{ue}\" target=\"_blank\" rel=\"noopener\">单独窗口打开 ↗</a></p>\
                 <iframe class=\"embed\" src=\"{ue}\" title=\"trace-view 面板\"></iframe></div>"
            )
        }
        None => "<div class=\"card\"><h2>时序面板</h2>\
                 <p class=\"muted\">⚠️ <b>还不知道面板在哪</b> —— 没有可嵌的东西。<br>\
                 ⭐ 正常情况**不用你配**：在你电脑上跑 <code>make panel</code>，\
                 面板启动时会**自己把地址报给板子**（写 <code>/run/webd/trace-url</code>），\
                 这一页就自动接上了。</p>\
                 <p class=\"muted\">想让它写死在配置里也行：`board/machine.conf` 的 webd 那行加 \
                 <code>WEBD_TRACE_URL=http://&lt;你电脑的IP&gt;:8099</code> 再 <code>make apply</code> —— \
                 ⚠️ 但那个地址**重启电脑可能就变了**（推荐还是让面板自己报）。</p></div>"
            .to_string(),
    };
    page_shell(Mode::Trace, &body, "")
}

/// ⭐ **日志那张卡片**（标题 + 说明 + 过滤按钮 + 日志本身）。
///
/// ⚠️⚠️ **`/log`（整页）和 `/api/log`（局部刷新）必须回【同一个形状】**——
///    `#live` 里装的就是**这张卡片**，而 JS 每几秒拿 `innerHTML = 响应` 换掉它。
///    🧪 2026-12-05 用户报「日志我一打开会**一闪而过**」：那会儿 `/api/log` 只回
///      `<pre>` 那一块 ⇒ 页面加载 **200 ms 后**第一次轮询就把**标题、说明、过滤按钮**
///      全抹掉了（只剩日志正文）—— 你刚打开页面，家具就没了。
///    ⭐ 规矩（和 `/api/work` `/api/debug` 一致）：**`#live` 里装什么，那个 api 就回什么**。
pub(crate) fn log_card(u: &str, m: &str) -> String {
    // ⭐ 单元清单：**这个场景装了哪些服务**（从 `/etc/radxa-platform/scenario` 读）+ 内核 + 全部
    //    ⛔ 不"从日志里见过谁列谁"了 —— 那在 syslog 上列的是**程序名**（`audiod.sh`），
    //       和单元名对不上（🧪 用户点 `audiod` 筛出 0 行，见 [D-031]）
    let mut u_opts: Vec<(String, String, String)> = vec![
        ("全部".to_string(), String::new(), format!("/api/log?m={m}")),
        (
            "⭐ 我们的服务".to_string(),
            U_OURS.to_string(),
            format!("/api/log?u={U_OURS}&m={m}"),
        ),
    ];
    for s in scenario_services() {
        u_opts.push((s.clone(), s.clone(), format!("/api/log?u={s}&m={m}")));
    }
    u_opts.push((
        "内核".to_string(),
        U_KERNEL.to_string(),
        format!("/api/log?u={U_KERNEL}&m={m}"),
    ));

    let levels = ["", "warning", "err", "crit"];
    let m_opts: Vec<(String, String, String)> = levels
        .iter()
        .map(|lv| {
            (
                if *lv == "warning" { "▲warning+".to_string() } else if lv.is_empty() { "全部".to_string() } else { format!("{}", lv) },
                lv.to_string(),
                if lv.is_empty() { format!("/api/log?u={u}") } else { format!("/api/log?u={u}&m={lv}") },
            )
        })
        .collect();

    let (lines, src) = log_lines(u, m);
    // ⚠️ **退路了就明说**（⛔ 不静默降级）—— 两个来源的能力**不一样**
    let note = match src {
        LogSrc::Journal => format!(
            "源：{} · 最后 {LOG_LINES} 行 · 每几秒刷一次。\
             ⭐ 过滤是在**源头**做的（`journalctl -u`）—— 所以「某个服务」给的是**它自己的**最后 {LOG_LINES} 行。",
            src.label()
        ),
        LogSrc::Syslog => {
            // ⚠️ 那份文件**可能压根不在** —— 这版起这台机器上 rsyslog 已经关了
            //    （`log.rsyslog = off`，见 board/machine.conf）⇒ 如实说，⛔ 别让人对着空页面猜
            let gone = if std::path::Path::new(SYSLOG).exists() {
                ""
            } else {
                " ⚠️ 而且这个文件**也不在**（`log.rsyslog = off` 把它关掉了吧？）"
            };
            format!(
                "⚠️ 源：{}（**读不到 journald** —— 少 `journalctl` 还是没权限？）{gone}· 最后 {LOG_LINES} 行。\
                 ⚠️ 这份只能 <b>先取最后 {LOG_LINES} 行再筛</b> ⇒ 上面按单元筛**常常一条都筛不到**（那不是「没有问题」）。",
                src.label()
            )
        }
    };

    format!(
        "<div class=\"card\"><h2>日志</h2>\
         <p class=\"muted\">{note}</p>\
         <p>{}</p><p>{}</p>\
         {}</div>",
        log_filter_row("单元", &u_opts, |v| {
            if v.is_empty() { format!("/log?m={m}") } else { format!("/log?u={v}&m={m}") }
        }),
        log_filter_row("级别", &m_opts, |v| {
            if v.is_empty() { format!("/log?u={u}") } else { format!("/log?u={u}&m={v}") }
        }),
        log_pre(&lines)
    )
}

/// ⭐ **我们自己的服务**在 URL 里怎么表示（`u=` 的那个值）。
/// ⚠️ 用 `__` 打头：**单元名不可能长这样**，所以不会和真单元撞；而且是 URL 安全的
/// （⛔ 不用 `@`：那要被百分号编码，而板子那侧的解码路径不值得为它冒险）。
pub(crate) const U_OURS: &str = "__ours";
/// 内核日志（= `journalctl -k`）
pub(crate) const U_KERNEL: &str = "__kernel";

/// 这个场景装了哪些服务 —— ⭐ 从 `/etc/radxa-platform/scenario` 读（场景包写的，权威）
/// ⚠️ 别从日志里"见过谁列谁"：那在 syslog 上列的是**程序名**（`audiod.sh`），
///    和单元名对不上（🧪 用户点 `audiod` 筛出 0 行就是这个，见 [D-031]）。
fn scenario_services() -> Vec<String> {
    fs::read_to_string("/etc/radxa-platform/scenario")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("services=").map(|v| v.to_string()))
        })
        .map(|v| v.split(',').filter(|x| !x.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

/// ⭐ 日志是从哪儿读来的 —— **要如实标在页面上**（退路了就说退路了）
#[derive(PartialEq, Clone, Copy)]
pub(crate) enum LogSrc {
    /// journald（首选）
    Journal,
    /// `/run/log/syslog`（退路）
    Syslog,
}

impl LogSrc {
    pub(crate) fn label(self) -> &'static str {
        match self {
            LogSrc::Journal => "journald（systemd 的日志）",
            LogSrc::Syslog => "/run/log/syslog（rsyslog 那份）",
        }
    }
}

/// ⭐⭐ **首选 journald** —— ⚠️ 只有它能在**源头**按单元/级别过滤。
///
/// 🧪 为什么非它不可（[D-031]）：syslog 那条路是"**先 tail 最后 200 行、再筛**"，
///    而最后 200 行**永远被 systemd/ssh/sudo 占满** ⇒ `u=robotd` **一条都筛不出来**。
///    journald 是 `-u robotd -n 200` = **robotd 自己的最后 200 行** ✓
///
/// 返回 `None` 表示"这条路走不通"（**没装 journalctl / 读不到**）——
/// ⚠️ 那时调用方**退回 syslog 并在页面上说明**，⛔ 不是静默地少一行。
fn journal_lines(u: &str, m: &str) -> Option<Vec<String>> {
    let mut c = std::process::Command::new("journalctl");
    c.args(["--no-pager", "--output=short-iso", "-n", &LOG_LINES.to_string()]);
    match u {
        "" => {}
        U_OURS => {
            // ⭐ "我们的服务" = 这个场景装的每个单元**并集**（`-u a -u b` = 或）
            for s in scenario_services() {
                c.args(["-u", &s]);
            }
        }
        U_KERNEL => {
            c.arg("-k");
        }
        _ => {
            c.args(["-u", u]);
        }
    }
    if let Some(lv) = robot_core::logline::Level::parse(m) {
        // ⚠️ 用 `core` 那份名字（`err` 而不是 `error`）—— 两边只有一处定义
        c.args(["-p", lv.name()]);
    }
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let mut v: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(String::from)
        .collect();
    // ⚠️ 一条都没匹配上时，journalctl 会印一行 `-- No entries --` —— 那不是日志
    v.retain(|l| !l.starts_with("-- No entries"));
    Some(v)
}

/// 退路：`/run/log/syslog`（rsyslog 那份）—— ⚠️ **只能 tail 全部再筛**（见 `journal_lines`）
/// ⭐ 不过滤时照原样返回全部 ✓；过滤时靠 `core::logline` 拆字段（**不是拿正则猜** ✓）
/// ⚠️ 拆不出来的行（内核的 / 换模板之前的老行）：选了过滤条件时**不显示**
/// （判不出它属于谁）；**不选**时**照原样显示** ✓ —— "没显示"和"没有"是两件事
fn syslog_lines(u: &str, m: &str) -> Vec<String> {
    let min = robot_core::logline::Level::parse(m);
    let all = tail(SYSLOG, LOG_LINES);
    if u.is_empty() && min.is_none() {
        return all.lines().map(|s| s.to_string()).collect();
    }
    all.lines()
        .filter(|l| match robot_core::logline::parse(l) {
            Some(p) => {
                (u.is_empty() || p.unit == u) && min.map(|x| p.level.rank() >= x.rank()).unwrap_or(true)
            }
            None => false,
        })
        .map(|s| s.to_string())
        .collect()
}

/// 读日志并**按单元/级别过滤** —— `u`=单元（空=全部，另有 `U_OURS`/`U_KERNEL`）·
/// `m`=最低级别（空=全部）。返回 `(行, 来源)` —— **来源要显示出来**（退路了得说）
pub(crate) fn log_lines(u: &str, m: &str) -> (Vec<String>, LogSrc) {
    match journal_lines(u, m) {
        Some(v) => (v, LogSrc::Journal),
        None => (syslog_lines(u, m), LogSrc::Syslog),
    }
}

/// 日志正文那一块（`<pre class="log">`）—— ⭐ **包壳只此一处**
/// （日志页和调试页那个折叠块都用它 ⇒ 两边的样式/转义**不会各写各的**）
pub(crate) fn log_pre(lines: &[String]) -> String {
    format!("<pre class=\"log\">{}</pre>", html_escape(&lines.join("\n")))
}
