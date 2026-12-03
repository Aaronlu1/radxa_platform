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

use crate::*;

/// ⚠️ 用 `replace` 而不是 `format!` —— JS 里全是 `{` `}`，`format!` 会当场炸。
const PAGE: &str = r#"<div class="card">
<h2>WebSocket 链路测试</h2>
<p class="muted">
  同一个 webd、同一份协议 —— <b>换网卡不改代码</b>。
  连上后看第一行 <code>hello</code> 里的 <b>carrier=</b>：
  <code>wifi</code> 或 <code>usb</code>，一眼知道走的是哪条链路。
</p>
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
(function () {
  var el = document.getElementById('log'), ws = null;
  function log(s) { el.textContent += s + "\n"; el.scrollTop = el.scrollHeight; }
  document.getElementById('go').onclick = function () {
    if (ws && ws.readyState <= 1) { log('（已经连着了）'); return; }
    var url = 'ws://' + location.host + '/ws?token=' + encodeURIComponent(window.WS_TOKEN);
    log('连接 ' + location.host + '/ws?token=…');
    ws = new WebSocket(url);
    ws.onopen = function () { log('✅ 连上了（HTTP 101 过了）'); };
    ws.onmessage = function (e) {
      var m = /^pong ts=(\d+)/.exec(e.data);
      if (m) { log('  ' + e.data + '    ← RTT ' + (Date.now() - (+m[1])) + ' ms'); }
      else { log('  ' + e.data); }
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

pub(crate) fn render() -> String {
    // ⭐ 凭据就是 `/etc/webd.auth` 那一行（`user:pass`），编成 base64 当 token。
    let token = fs::read_to_string(AUTH_FILE)
        .map(|s| robot_core::ws::b64_encode(s.trim().as_bytes()))
        .unwrap_or_default();
    // ⚠️⚠️ **必须是 `Static`，不能借 `Debug`** ——
    //    借 Debug 的话 `#live` 会带 `data-api="/api/debug"`，
    //    JS 每 5 秒就把这一页**整个换掉**：按钮、日志全没。
    //    🧪 第一版就是借的 Debug（用户一句"和 debug 是一样的吗"把它问出来了）。
    page_shell(Mode::Static, &PAGE.replace("__TOKEN__", &token))
}
