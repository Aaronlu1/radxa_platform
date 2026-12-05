#!/usr/bin/env python3
"""trace-view —— **上位机面板**：本机开一个小页面，按按钮就把板子上的一段 trace 取回来。

    python3 tools/trace-view.py --host 192.168.71.63 [--dir ~/traces] [--port 8099]

页面上就四样东西（方案 §3.4）：**输出目录** · **▶ 开始** · **■ 停止** · **⬇ 取回**（+ 超时秒数）。

── ⭐ 三条设计上的讲究 ─────────────────────────────────────────────
  · ⛔ **"选目录"不能交给浏览器**：我们的页面在 `http://127.0.0.1` 上，
    而浏览器的"选目录"API 要 secure context —— **本机页可以**，但**板子那页不行**。
    ⇒ 所以目录由**这个进程**写盘，页面上只是个**路径框** ✓
  · ⭐ **它只搬字节、不解析** —— 解码 + 断言的活儿交给 `trace-dump`（Rust、同一份 `core`）
    一份定义，⛔ 不在这儿再写一个解码器
  · ⭐ **纯标准库**（`http.server` + 现成的 `wslib`）：宿主机侧不引依赖

⚠️ 它只监听 `127.0.0.1`（**本机**）—— ⛔ 不往外开。
"""

import argparse
import base64
import html
import io
import os
import re
import subprocess
import sys
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from wslib import WsClient, OP_TEXT, OP_BIN  # noqa: E402

CFG = argparse.Namespace()          # ⚠️ 单进程小工具，全局配置就够了

PAGE = """<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<title>trace-view</title><style>
body{font:13px/1.5 system-ui,"Noto Sans CJK SC",sans-serif;background:#0f1115;color:#e6e9ef;margin:0;padding:22px}
a.btn{display:inline-block;padding:6px 14px;margin-right:8px;border:1px solid #2c3440;border-radius:8px;
 background:#171b22;color:#e6e9ef;text-decoration:none}
a.btn:hover{border-color:#519ced}
.live{display:inline-block;width:8px;height:8px;border-radius:50%;background:#4a5568;margin-right:6px}
.live.on{background:#3ddc84;box-shadow:0 0 7px #3ddc84}
.st{color:#98a2b3}
input[type=text]{background:#171b22;color:#e6e9ef;border:1px solid #2c3440;border-radius:7px;padding:5px 8px;width:420px;font:inherit}
input[type=number]{background:#171b22;color:#e6e9ef;border:1px solid #2c3440;border-radius:7px;padding:5px 8px;width:64px;font:inherit}
pre{background:#111418;border:1px solid #2c3440;border-radius:8px;padding:10px;max-height:20em;overflow:auto;font-size:12px}
h1{font-size:15px;margin:0 0 4px}
</style></head><body>
<h1>trace-view <span class="st">· 板上时序 trace 的上位机</span></h1>
<p class="st">板子 <b>%HOST%</b> · 状态 <span class="live %ON%"></span>%STATE%</p>
<form method="get" action="/go">
  <input type="hidden" name="op" value="start">
  <p>输出目录 <input type="text" name="dir" value="%DIR%"> （这个进程写盘 —— 浏览器不给选，见脚本注释）</p>
  <p>超时 <input type="number" name="timeout" value="%TIMEOUT%" min="1"> 秒
     <span class="st">（⭐ 防忘记关：到点自己停）</span></p>
  <p><button class="btn" type="submit">▶ 开始</button>
     <a class="btn" href="/go?op=fetch&dir=%DIRQ%">⬇ 取回</a>
     <a class="btn" href="/go?op=stop">■ 停止</a>
     <a class="btn" href="/go?op=open&dir=%DIRQ%">打开目录</a>
     <a class="btn" href="/">刷新</a></p>
</form>
<pre>%LOG%</pre>
</body></html>"""


def log(msg):
    """把动作记进 CFG.log（页面底部那块就是它）"""
    CFG.log.append(f"{time.strftime('%H:%M:%S')}  {msg}")
    del CFG.log[:-40]


def ws(msgs, want_binary=False):
    """连上板子，发一串消息，把回复收干净。返回 (文本回复们, 二进制字节)。"""
    c = WsClient(CFG.host, CFG.port, auth=f"{CFG.user}:{CFG.pw}", timeout=20).connect()
    texts, blob = [], bytearray()
    try:
        for m in msgs:
            c.send_text(m)
            # ⭐ 收尾那条消息长什么样：`ok …` / `err …` / `trace end …` / `trace state=…`
            while True:
                op, data = c.recv()
                if op == OP_BIN:
                    if want_binary and len(data) >= 4:
                        blob += data[4:]      # ⚠️ 每段头 4 字节是偏移
                    continue
                text = data.decode(errors="replace") if isinstance(data, bytes) else data
                texts.append(text)
                if text.startswith(("ok ", "err ", "trace end", "trace state=")):
                    break
    finally:
        c.close()
    return texts, bytes(blob)


def cargo_bin():
    """⭐ 找 `cargo` —— ⚠️ **别只靠 PATH**：非登录 shell 看不到 `~/.cargo/bin`
    （🔁 同 [cmemory/01] 那条环境硬约束）。找不到就**如实报**，⛔ 不假装成功。"""
    import shutil
    p = shutil.which("cargo")
    if p:
        return p
    cand = os.path.expanduser("~/.cargo/bin/cargo")
    return cand if os.path.exists(cand) else None


def do(op, q):
    d = q.get("dir", [CFG.dir])[0]
    if op == "start":
        secs = max(1, int(q.get("timeout", [str(CFG.timeout)])[0]))
        CFG.timeout = secs
        t, _ = ws([f"trace op=start timeout_ms={secs * 1000}"])
        log(f"▶ 开始（上限 {secs} 秒）→ {t[-1] if t else '（没回话）'}")
    elif op == "stop":
        t, _ = ws(["trace op=stop"])
        log(f"■ 停止 → {t[-1] if t else '（没回话）'}")
    elif op == "fetch":
        t, blob = ws(["trace op=fetch"], want_binary=True)
        if not blob:
            log(f"⬇ 取回失败：{t[-1] if t else '（没回话）'}")
            return
        os.makedirs(d, exist_ok=True)
        stem = os.path.join(d, "trace-" + time.strftime("%m%d-%H%M%S"))
        with open(stem + ".words", "wb") as f:
            f.write(blob)
        log(f"⬇ 取回 {len(blob)} 字节 → {stem}.words")
        # ⭐ **解码 + 断言交给 trace-dump**（Rust、同一份 core）—— 面板不解析
        cg = cargo_bin()
        if not cg:
            log("  ⚠️ 找不到 cargo（非登录 shell 看不到 ~/.cargo/bin？先 `source env.sh`）")
            log(f"  ⚠️ 字流已存下来，可以自己解：cargo run -p robot-core --example trace-dump -- {stem}.words {stem}.vcd")
            return
        cmd = [cg, "run", "-q", "-p", "robot-core", "--example", "trace-dump", "--",
               stem + ".words", stem + ".vcd"] + ([CFG.spec] if CFG.spec else [])
        try:
            r = subprocess.run(cmd, cwd=CFG.repo, capture_output=True, text=True, timeout=180)
            for line in (r.stdout or "").splitlines():
                if line.strip():
                    log("  " + line.strip())
            if r.returncode not in (0, 1):
                log(f"  ⚠️ trace-dump 退出码 {r.returncode}：{(r.stderr or '').strip()[:200]}")
            log(f"  ✅ 波形 → {stem}.vcd（用你自己的 viewer 打开）")
        except Exception as e:  # noqa: BLE001
            log(f"  ⚠️ 调 trace-dump 失败：{e}")
    elif op == "open":
        os.makedirs(d, exist_ok=True)
        for cmd in (["xdg-open", d], ["explorer.exe", d]):
            try:
                subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                log(f"打开目录 {d}")
                return
            except FileNotFoundError:
                continue
        log(f"⚠️ 打不开文件管理器 —— 目录是 {d}")
    else:
        log(f"⚠️ 不认识的 op：{op}")


class H(BaseHTTPRequestHandler):
    def do_GET(self):  # noqa: N802
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        if u.path == "/go":
            try:
                do(q.get("op", [""])[0], q)
            except Exception as e:  # noqa: BLE001
                log(f"❌ {type(e).__name__}: {e}")
            self.send_response(302)
            self.send_header("Location", "/")
            self.end_headers()
            return
        # 状态：问一次板子（拿不到就说明"板子不在"）
        state, on = "（问不到 —— 板子在吗？）", ""
        try:
            t, _ = ws(["trace op=state"])
            state = (t[-1][len("trace "):] if t and t[-1].startswith("trace ") else str(t))
            on = "on" if "state=recording" in state else ""
        except Exception as e:  # noqa: BLE001
            state = f"（{type(e).__name__}）"
        body = (
            PAGE.replace("%HOST%", html.escape(CFG.host))
            .replace("%STATE%", html.escape(state))
            .replace("%ON%", on)
            .replace("%DIRQ%", urllib.parse.quote(CFG.dir))
            .replace("%DIR%", html.escape(CFG.dir))
            .replace("%TIMEOUT%", str(CFG.timeout))
            .replace("%LOG%", html.escape("\n".join(CFG.log)))
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *a):      # ⚠️ 别把访问日志刷到终端（要看的只有我们自己记的那块）
        pass


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--host", required=True)
    ap.add_argument("--port", type=int, default=8080, help="板子上 webd 的端口")
    ap.add_argument("--listen", type=int, default=8099, help="本机面板的端口")
    ap.add_argument("--dir", default=os.path.expanduser("~/traces"))
    ap.add_argument("--timeout", type=int, default=10)
    ap.add_argument("--spec", default="", help="判据文件（给了就顺手断言）")
    ap.add_argument("--user", default=os.environ.get("WS_USER", "k"))
    ap.add_argument("--passwd", dest="pw", default=os.environ.get("WS_PASS", ""))
    ap.add_argument("--repo", default=os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    a = ap.parse_args()
    globals()["CFG"].__dict__.update(vars(a), log=[])
    print(f"  trace-view 起来了：http://127.0.0.1:{a.listen}/   （板子 {a.host}）", flush=True)
    print(f"  输出目录 {a.dir} · 只监听本机 · Ctrl-C 退出", flush=True)
    HTTPServer(("127.0.0.1", a.listen), H).serve_forever()


if __name__ == "__main__":
    main()
