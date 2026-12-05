//! `/ws-test` —— 一个**在浏览器里就能验 WebSocket** 的小页面。
//!
//! ── 为什么需要它 ──────────────────────────────────────────────────
//! ⚠️ **`ws://` 不能直接在地址栏敲** —— 浏览器拿到 101 之后**不知道怎么渲染帧**，
//!    它不是一个"页面"。所以"连上看一眼"这件事需要一个小客户端。
//!
//! ⚠️ 而且浏览器的 `new WebSocket()` **不许加请求头** → 走不了 `Authorization`，
//!    鉴权只能走 `?token=<base64(user:pass)>`。
//!    ⭐ 所以这个页面**由服务端把 token 注进去** —— 打开就能用，不用自己算 base64。
//!
//! ── 它显示的东西是**有用的**，不是玩具 ────────────────────────────
//!   · `hello` 里的 **`carrier=`** —— ⭐ 一眼看出这条连接走的是 **WiFi 还是 USB**
//!     （这是验"USB 那条链路到底通没通"最直接的一眼）
//!   · 每次心跳的 **RTT** —— 链路稳不稳，点几下就知道
//!   · 断开时的 **close code** —— 是被对端关的、还是超时被踢的
//!
//! ── ⭐ 传输层选择（2026-12-04 加的"框架"）────────────────────────
//!   用户的原话：*"传输层可以选择 ws-usb，可以选 ws-wifi，你可以尝试帮我搭个框架"*。
//!
//!   ⭐ **清单在配置里**（`board/machine.conf` 的 `WEBD_LINKS`）——
//!      加一条链路 = 配置里加一段，**这个文件一行不改** ✓（同 `BOARDS` / 面板那套）。
//!   ⭐ **两种用法都留着，没 JS 也不瘸**：
//!      · **有 JS**：点一下 → 下面那个 WebSocket **连到那条链路**（不跳页）✓
//!      · **没 JS**：那个链接是**真的 `http://…/ws-test`** → **换成用那条链路打开本页** ✓
//!        （那本来就是"用那条链路"最直白的做法 —— 同 `/debug?g=` 那套一个道理）
//!   ⭐ **判据在页面上**：选完之后，`hello` 里的 `carrier=` 必须**等于你选的那条** ——
//!      对不上就当场标出来（⛔ 不是让你自己去比字符串）。
//!
//!   ⚠️ **"当前走的是哪条"服务端不知道**：它只看得到**本端地址**（那是**板子**的地址），
//!      不知道浏览器是从哪个地址进来的（同一条广播地址后面可能是两个网段）。
//!      → 所以"当前"由**浏览器**自己认（`location.host`）✓ 服务端只给清单。

use crate::*;

/// ⚠️ 用 `replace` 而不是 `format!` —— JS 里全是 `{` `}`，`format!` 会当场炸。
const PAGE: &str = r#"<div class="card">
<h2>WebSocket 链路测试</h2>
<p class="muted">
  同一个 webd、同一份协议 —— <b>换网卡不改代码</b>。
  选一条链路连上，看第一行 <code>hello</code> 里的 <b>carrier=</b> ——
  ⭐ <b>它跟你选的那条对上才算数</b>（对不上这里会当场标出来）。
</p>
<p class="links">传输层：__LINKS__</p>
<p class="muted" id="lntip"></p>
<p>
  <button id="go">▶ 连接</button>
  <button id="ping">发一个心跳</button>
  <button id="bye">断开</button>
  <button id="clr">清屏</button>
</p>
<pre id="log" style="max-height:22em;overflow:auto;background:#111;color:#ddd;
     padding:.6em;border-radius:4px;font-size:12px;line-height:1.45"></pre>
</div>
<script>
window.WS_TOKEN = "__TOKEN__";
window.WS_LINKS = __LINKS_JS__;          // {"主机:端口":"名字"} —— 认当前、判 carrier 都用它
window.WS_HOST = location.host;          // ⭐ 默认 = **你现在走的这条**（一定能用）
(function () {
  var el = document.getElementById('log'), ws = null;
  function log(s) { el.textContent += s + "\n"; el.scrollTop = el.scrollHeight; }
  function nameOf(host) { return window.WS_LINKS[host] || '?'; }
  function tip() {
    document.getElementById('lntip').textContent =
      '当前选的是 ' + window.WS_HOST + '（' + nameOf(window.WS_HOST) + '）' +
      ' —— 要连别的链路，你的电脑也得接在那条上。';
  }
  window.pickLink = function (a) {
    window.WS_HOST = a.getAttribute('data-host');
    var all = document.querySelectorAll('.links a');
    for (var i = 0; i < all.length; i++) { all[i].className = 'lk'; }
    a.className = 'lk on';
    tip();
    log('传输层 → ' + window.WS_HOST + '（再点「连接」；连着的要重连才换）');
    return false;                        // ⭐ 有 JS 就不跳页（没 JS 时这个链接是真的）
  };
  // ⭐ 把"当前这条"标出来：浏览器认得出自己在哪个地址上（服务端认不出，见文件头注释）
  (function markCurrent() {
    var all = document.querySelectorAll('.links a');
    for (var i = 0; i < all.length; i++) {
      if (all[i].getAttribute('data-host') === location.host) { all[i].className = 'lk on'; }
    }
  })();
  tip();
  document.getElementById('go').onclick = function () {
    if (ws && ws.readyState <= 1) { log('（已经连着了）'); return; }
    var host = window.WS_HOST;
    var url = 'ws://' + host + '/ws?token=' + encodeURIComponent(window.WS_TOKEN);
    log('连接 ' + host + '/ws?token=…   选的是 ' + nameOf(host));
    ws = new WebSocket(url);
    ws.onopen = function () { log('✅ 连上了（HTTP 101 过了）'); };
    ws.onmessage = function (e) {
      // ⭐ **判据**：服务端报的 carrier 必须等于你选的那条 —— 不等就是没走对
      var c = /(?:^| )carrier=([^ ]+)/.exec(e.data);
      var m = /^pong ts=(\d+)/.exec(e.data);
      if (c) {
        log('  ' + e.data + (c[1] === nameOf(host)
          ? '    ✅ 走的就是你选的那条'
          : '    ⛔ 报的是 ' + c[1] + '，你选的是 ' + nameOf(host)));
      } else if (m) {
        log('  ' + e.data + '    ← RTT ' + (Date.now() - (+m[1])) + ' ms');
      } else {
        log('  ' + e.data);
      }
    };
    ws.onclose = function (e) {
      log('⛔ 断开 code=' + e.code + (e.reason ? ' (' + e.reason + ')' : '') + '（要重连就再点一次）');
      ws = null;
    };
    ws.onerror = function () { log('⛔ 出错（看下面的 code）'); };
  };
  document.getElementById('ping').onclick = function () {
    if (!ws || ws.readyState !== 1) { log('（还没连上）'); return; }
    ws.send('ping ts=' + Date.now());
  };
  document.getElementById('bye').onclick = function () { if (ws) ws.close(1000); };
  document.getElementById('clr').onclick = function () { el.textContent = ''; };
  log('准备好了。点「连接」。');
})();
</script>"#;

/// 传输层那一排（**服务端渲染**，形状同日志页的过滤行）。
///
/// ⭐ 每条都是**真的链接** `http://<那条链路>/ws-test` —— 没 JS 时点它
///    就是"换成用那条链路打开这一页"（那正是"用那条链路"最直白的做法）✓
/// ⭐ 清单里**每条都列**（含你现在走的这条）—— 它是**唯一一定能用的**一条，
///    拿它当基准，别的连不上时你才知道"是这条链路不通"而不是"这个页面没了"。
fn links_html(links: &[robot_core::links::Link]) -> (String, String) {
    if links.is_empty() {
        return (
            "<span class=\"muted\">（这台机器没配链路清单 —— 只能连本页这条）</span>".into(),
            "{}".into(),
        );
    }
    let mut chips = String::new();
    let mut js = String::from("{");
    for (i, l) in links.iter().enumerate() {
        let addr = l.addr();
        chips.push_str(&format!(
            "<a class=\"lk\" href=\"http://{addr}/ws-test\" data-host=\"{addr}\" \
             onclick=\"return pickLink(this)\">{name}</a> ",
            name = html_escape(&l.name),
        ));
        if i > 0 {
            js.push(',');
        }
        // ⚠️ 名字进的是 **JS 字面量** —— 转义 `\` 和 `"`（同 html_escape 的道理：
        //    **一个值换一种上下文就要重新转义**）。地址是数字和点，不用管。
        js.push_str(&format!(
            "\"{addr}\":\"{}\"",
            l.name.replace('\\', "\\\\").replace('"', "\\\"")
        ));
    }
    js.push('}');
    (chips, js)
}

pub(crate) fn render() -> String {
    // ⭐ 凭据就是 `/etc/webd.auth` 那一行（`user:pass`），编成 base64 当 token。
    let token = fs::read_to_string(AUTH_FILE)
        .map(|s| robot_core::ws::b64_encode(s.trim().as_bytes()))
        .unwrap_or_default();
    // ⚠️⚠️ **必须是 `Static`，不能借 `Debug`** ——
    //    借 Debug 的话 `#live` 会带 `data-api="/api/debug"`，
    //    JS 每 5 秒就把这一页**整个换掉**：按钮、日志全没。
    //    🧪 第一版就是借的 Debug（用户一句"和 debug 是一样的吗"把它问出来了）。
    let (chips, js) = links_html(&links());
    page_shell(
        Mode::Link,   // ⭐ 菜单高亮"链路"（原来借 Static ⇒ 高亮的是"调试"，指错了）
        &PAGE
            .replace("__LINKS__", &chips)
            .replace("__LINKS_JS__", &js)
            .replace("__TOKEN__", &token),
        "",   // ⭐ 工具页是 `Static`（不自刷新）⇒ 没有"刷新区之外"要照顾的东西
    )
}
