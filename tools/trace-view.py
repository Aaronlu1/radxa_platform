#!/usr/bin/env python3
"""trace-view —— **上位机面板**：本机开一个小页面，按按钮就把板子上的一段 trace 取回来。

    python3 tools/trace-view.py --host 192.168.71.63 [--dir cache/trace_demo] [--port 8099]

页面上就四样东西（方案 §3.4）：**输出目录** · **▶ 开始** · **■ 停止** · **⬇ 取回**（+ 超时秒数）。

── ⭐ 三条设计上的讲究 ─────────────────────────────────────────────
  · ⛔ **"选目录"不能交给浏览器**：我们的页面在 `http://127.0.0.1` 上，
    而浏览器的"选目录"API 要 secure context —— **本机页可以**，但**板子那页不行**。
    ⇒ 所以目录由**这个进程**写盘，页面上只是个**路径框** ✓
  · ⭐ **默认落在【仓库里】的 `cache/trace_demo/`**（⛔ 不是 `~/traces`）——
    🧪 2026-12-05 用户报的：放外面会让 VS Code **另开一个窗口并弹"信任此文件夹"**。
    详见 `main()` 里 `--dir` 那段注释（那是"一个值换一种上下文就要重新想"的又一例）。
  · ⭐ **它只搬字节、不解析** —— 解码 + 断言的活儿交给 `trace-dump`（Rust、同一份 `core`）
    一份定义，⛔ 不在这儿再写一个解码器
  · ⭐ **纯标准库**（`http.server` + 现成的 `wslib`）：宿主机侧不引依赖

⚠️ 它只监听**本机那张网卡**（WSL 的 eth0；`--bind` 可改）—— ⛔ 不往外开。
"""

import argparse
import base64
import html
import io
import os
import re
import socket
import subprocess
import sys
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, HTTPServer

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from wslib import WsClient, parse_kv, OP_TEXT, OP_BIN  # noqa: E402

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
.phase{font-size:13px;padding:8px 12px;border:1px solid #2c3440;border-radius:8px;background:#171b22;margin:8px 0}
.phase.on{border-color:#3ddc84}
.phase.ok{border-color:#519ced}
</style>%REFRESH%</head><body>
<h1>trace-view <span class="st">· 板上时序 trace 的上位机</span></h1>
<p class="st">板子 <b>%HOST%</b></p>
<p class="phase %PHCLS%"><span class="live %ON%"></span><b>现在：</b>%STATE%</p>
<form method="get" action="/go">
  <input type="hidden" name="op" value="start">
  <p>输出目录 <input type="text" name="dir" value="%DIR%"> （这个进程写盘 —— 浏览器不给选，见脚本注释）</p>
  <p>超时 <input type="number" name="timeout" value="%TIMEOUT%" min="1"> 秒
     <span class="st">（⭐ 防忘记关：到点自己停）</span></p>
  <p><button class="btn" type="submit">▶ 开始</button>
     <a class="btn" href="/go?op=fetch&dir=%DIRQ%">⬇ 取回</a>
     <a class="btn" href="/go?op=stop">■ 停止</a>
     <a class="btn" href="/go?op=open&dir=%DIRQ%">打开目录</a>
     <a class="btn" href="/go?op=view&dir=%DIRQ%">打开波形</a>
     <a class="btn" href="/">刷新</a></p>
</form>
<p class="st">日志（**发生过的事** —— 每一步都来自板子的真实状态；上面那行只回答"现在"）</p>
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


def bind_addr(what):
    """⭐ 该绑到哪张网卡上。

    ⚠️ **默认不能只绑 `127.0.0.1`**：面板跑在 **WSL 里**，而 WSL2 的
    "localhost 转发"对**只监听环回**的服务**不一定管用** ⇒ 你在 Windows 浏览器里
    会打不开 ✗（🧪 2026-12-05 就是这个症状）。

    ⇒ 默认绑**本机那张非环回的网卡**（WSL 的 eth0）：
      · ✅ Windows 侧能用 `http://<这个 IP>:8099/` 打开
      · ✅ 局域网里的别人**打不到**（WSL2 在 NAT 后面）—— 这正是我们要的暴露面
    """
    if what != "auto":
        return what
    try:
        # ⚠️ 不发包：只是让内核**选一条路由**，然后问"我这条用的哪个源地址"
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("8.8.8.8", 80))
        ip = s.getsockname()[0]
        s.close()
        return ip
    except OSError:
        return "0.0.0.0"


def wsl_distro():
    """这个 WSL 发行版叫什么（拼 UNC 前缀要用）"""
    d = os.environ.get("WSL_DISTRO_NAME", "")
    if d:
        return d
    # 兜底：从 wslpath 给的那种形式里剥（`\\wsl.localhost\Ubuntu-24.04\` → `Ubuntu-24.04`）
    try:
        out = subprocess.run(["wslpath", "-w", "/"], capture_output=True, text=True, timeout=10)
        m = re.match(r"\\\\[^\\]+\\([^\\]+)", out.stdout.strip())
        if m:
            return m.group(1)
    except Exception:  # noqa: BLE001
        pass
    return ""


def to_win_path(p):
    """⭐ 把 WSL 路径转成 **Windows 认得的** UNC（`\\\\wsl$\\<发行版>\\…`）。

    ⚠️ 必须转：**VCD Waveform Viewer 装在 Windows 那侧的 VS Code 里**
    （🧪 查过：WSL 侧 `~/.vscode-server/extensions/` 只有 1 个插件、没有它；
      Windows 侧 `/mnt/c/Users/k/.vscode/extensions/` 里有 `*.vcd` 的 customEditor）
    ⇒ 得调 **Windows 的 `code`**，而它不认 `/home/k/…` ✗ —— 要给 UNC ✓

    ⚠️⚠️ **前缀必须是 `\\\\wsl$\\<发行版>`，⛔ 不用 `wslpath -w` 默认给的 `\\\\wsl.localhost\\…`**：
       🧪 2026-12-05 查了你这台 VS Code 的窗口记录（`workspaceStorage/*/workspace.json`）——
       本仓库那个窗口的 URI 是 `file://wsl%24/Ubuntu-24.04/home/k/radxa_platform`，
       **用的就是 `wsl$` 这种写法**。给它一个 `wsl.localhost` 形式的路径，
       它有可能是**另一个位置** ⇒ 又变成"新开一个窗口 + trust 提示" ✗（同用户 12-05 报的那条）。
       ⭐ 所以前缀**自己拼**（`wslpath` 只会给 `wsl.localhost` 那种）。
    """
    d = wsl_distro()
    if d:
        return "\\\\wsl$\\" + d + p.replace("/", "\\")
    try:
        out = subprocess.run(["wslpath", "-w", p], capture_output=True, text=True, timeout=10)
        if out.returncode == 0 and out.stdout.strip():
            return out.stdout.strip()
    except FileNotFoundError:
        pass
    return "\\\\wsl$\\Ubuntu-24.04" + p.replace("/", "\\")


def open_wave(path):
    """⭐ **打开波形** —— 默认交给你的 VS Code 插件（它认 `*.vcd`）。

    ⭐ 插件注册的是 **customEditor**（`filenamePattern: *.vcd`）⇒ **命令行就是 `code <文件>.vcd`**，
      不需要任何扩展命令 ✓（🧪 2026-12-05 从它的 `package.json` 里确认的）
    """
    import shlex
    import shutil
    if CFG.viewer:
        # 给了模板就按模板来；写了 {} 就替换成路径（⛔ 不给 {} 就当作"后面直接跟路径"）
        if "{}" in CFG.viewer:
            cmd = [w.replace("{}", path) for w in shlex.split(CFG.viewer)]
        else:
            cmd = shlex.split(CFG.viewer) + [path]
    else:
        code = shutil.which("code") or "/mnt/c/Users/k/AppData/Local/Programs/Microsoft VS Code/bin/code"
        if not os.path.exists(code):
            log("  ⚠️ 找不到 `code`（VS Code 的 CLI）—— 用 --viewer 指定你自己的查看器")
            return
        # ⚠️⚠️ **必须带 `--reuse-window`** —— 🧪 2026-12-05 拿你这台机器实测了三种喂法：
        #    · `code <UNC 路径>`             ⇒ **只开一个空窗口**，文件根本没打开 ✗
        #        （判据：新窗口的存储里**只有 `state.vscdb`、没有 `workspace.json`**；
        #          🧪 你 20:47 那次点击就留下了这么一个空窗口）
        #    · `code --file-uri <URI>`       ⇒ 一样另开窗口 ✗
        #    · `code --reuse-window <UNC>`   ⇒ ✅ **开进你已经开着的那个窗口**（无 trust 提示）
        #    ⭐ 所以"打开方式不对"的锅**不在路径形式**上，在这个 `--reuse-window`。
        cmd = [code, "--reuse-window", to_win_path(path)]
    try:
        subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        log(f"  → 打开波形：{' '.join(cmd)}")
    except Exception as e:  # noqa: BLE001
        log(f"  ⚠️ 打不开波形：{e}（命令是 {' '.join(cmd)}）")


def register_with_board(my_url):
    """⭐ 把自己这个面板的地址**报给板子**（板子写 `/run/webd/trace-url`）。

    ⚠️ 为什么要有这一步：面板在**宿主机**上，地址是 **WSL 的 IP** ——
       **重启电脑就可能变**（🧪 用户 2026-12-06："电脑重启后，时序面板确实连接不上了"）。
       光靠 `machine.conf` 里写死那个地址，一变就得改配置 + `make apply` ✗
       ⇒ 改成**面板启动时报一次**，板子那页永远指得对 ✓

    ⛔ 报不上**不算致命**：板上那份还是老地址（页面上会如实标"来自配置"），
       所以这里只**记一行日志**，不抛、不退出。
    """
    import urllib.request
    q = urllib.parse.quote(my_url, safe="")
    url = f"http://{CFG.host}:{CFG.port}/trace-url?u={q}"
    req = urllib.request.Request(url)
    tok = base64.b64encode(f"{CFG.user}:{CFG.pw}".encode()).decode()
    req.add_header("Authorization", "Basic " + tok)
    try:
        with urllib.request.urlopen(req, timeout=8) as r:
            return r.read().decode(errors="replace").strip() or "（板子没说话）"
    except Exception as e:  # noqa: BLE001
        return f"⚠️ 报不上：{type(e).__name__}: {e}（板子不在？那一页还是老地址）"


def reregister_loop(my_url, every):
    """⭐ **隔一会儿把地址再报一次** —— ⚠️ 板子那份存在 `/run/webd/trace-url`，
    而 `/run/webd` 是 systemd 的 **RuntimeDirectory**：**webd 一重启就整个清掉** ✗
    （🧪 2026-12-06 抓到：`make deploy-webd` / OTA 都会重启 webd ⇒ 地址就丢了，
      页面退回"配置里写死那份"——而那份**可能过期**，正是当初要解决的问题）

    ⇒ 一次上报不够，得**周期性**报。⛔ 不写 SD、⛔ 不动沙箱（只多发一个很小的请求）。
    ⚠️ 只在**结果变了**的时候记一行（不然日志会被它刷满）。
    """
    import threading
    import time

    def loop():
        last = None
        while True:
            time.sleep(every)
            r = register_with_board(my_url)
            if r != last:
                # ⚠️ **两处都写**：`log()` 进的是**页面里那块日志**（内存）；
                #    而排障时要看的是 `cache/panel.log`（stdout 那份）⇒ 两个都要 ✓
                #    🧪 我第一版只写了 `log()`，于是"在日志文件里 grep 不到" —— 差点当成没生效
                log(f"面板地址再报一次（{every} 秒一次）→ {r}")
                print(f"  [再报一次] 面板地址 → 板子：{r}", flush=True)
                last = r

    threading.Thread(target=loop, daemon=True).start()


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
        # ⭐ 给这一段起个"号"：结束那一行靠它认"这段记过没有"（见状态那段的注释）
        CFG.rec_seq = getattr(CFG, "rec_seq", 0) + 1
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
            log(f"  ✅ 波形 → {stem}.vcd")
            if not CFG.no_open:
                open_wave(stem + ".vcd")   # ⭐ 直接交给你的 viewer（插件认 *.vcd）
        except Exception as e:  # noqa: BLE001
            log(f"  ⚠️ 调 trace-dump 失败：{e}")
    elif op == "view":
        # 找目录里最新的那个 .vcd
        try:
            v = max(
                (os.path.join(d, f) for f in os.listdir(d) if f.endswith(".vcd")),
                key=os.path.getmtime,
            )
            log(f"打开波形 {v}")
            open_wave(v)
        except (ValueError, FileNotFoundError):
            log(f"⚠️ {d} 里还没有 .vcd —— 先按「⬇ 取回」")
    elif op == "open":
        os.makedirs(d, exist_ok=True)
        # ⚠️ **`explorer.exe` 是 Windows 程序，得喂它 Windows 认得的路径** ✓
        #    （🧪 给它 `/tmp/traces` 它会**默默开"文档"那个默认目录** ✗ ——
        #      同 viewer 那条一个根因：**一个值换一种上下文就要重新转**）
        for cmd in (["explorer.exe", to_win_path(d)], ["xdg-open", d]):
            try:
                subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                log(f"打开目录 {d}（给 Windows 是 {to_win_path(d)}）")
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
        # ⭐⭐ **要能看出"录到哪了 / 完了没"** —— 用户 2026-12-05：
        #    "点击开始后，只知道开始抓了，但不知道啥时候结束的" ✗
        #    ⇒ ① 把那行状态**翻成人话**（阶段 + 进度）② 录着的时候**页面自己刷新**
        #      （`<meta refresh>` —— ⭐ **不用 JS**，而且这页本来就是服务端渲染的）
        # ⚠️ **三个变量都得先有默认值**：下面那些分支是"穷举板子会说的话"，
        #    而**板子说什么不归这页管** ⇒ 认不出来时不能因为"没赋值"就 500 ✗
        #    （🧪 2026-12-05 真栽过：`on` 漏赋值 ⇒ `idle` 和"认不出的话"那两支全炸）
        phcls, on, refresh = "", "", ""
        state = "（还没问到）"
        try:
            t, _ = ws(["trace op=state"])
            last = t[-1] if t else ""
            # ⚠️ **别把 `trace ` 前缀剥掉**：`wslib.parse_kv` 的形状是
            #    `(类型, {k: v})`，那个前缀就是**类型** ✓（剥了它 `state=` 会被当成类型 ✗）
            typ, kv = parse_kv(last)
            st = kv.get("state", "?") if typ == "trace" else "?"
            n, b = kv.get("records", "0"), kv.get("bytes", "0")
            el = int(kv.get("elapsed_ms", "0") or 0) / 1000.0
            if st == "recording":
                phcls, on = "on", "on"
                state = f"正在录 … {el:.1f} / {CFG.timeout:.0f} 秒 · 已记 {n} 条"
                refresh = '<meta http-equiv="refresh" content="1">'   # ⭐ 看着它走完
            elif st == "done":
                phcls = "ok"
                # ⚠️ **三种停法，顺序和 robotd 一致**（want_stop > timeout > full）——
                #    ⛔ 漏了 `full` 那种的话，会一边说"人按的停止"一边说"到上限自停"（自相矛盾 ✗）
                if kv.get("timeout") == "yes":
                    why = "超时自停"
                elif kv.get("full") == "yes":
                    why = "到缓冲上限，没记完"
                else:
                    why = "人按的停止"
                # ⭐ `saturated` 必须露出来：有信号顶到上限 ⇒ 该把那根加宽
                #    （⛔ 不说的话，你看着 212 条会**以为那是全部** —— 同"陈旧的 0"那类误解）
                warn = " ⚠️ 有信号顶到上限（该加宽）" if kv.get("saturated") == "yes" else ""
                state = f"✅ 录完了（{why}）· {n} 条 / {b} 字节 —— 点「⬇ 取回」{warn}"
                # ⭐⭐ **补一行"结束"进日志块** —— 用户 2026-12-05：
                #    "日志窗口不会显示停止信息，每次采集都只有开始，而板子的 /log 里是有的"
                #    ⚠️ 根因：这个日志块**只记你按过的键**（`do()` 里 `▶ 开始` / `■ 停止`），
                #       而**超时自停是板子上发生的** —— 面板从没去过问 ⇒ 只有开始 ✗
                #    ⭐ 判"这一段的结束还没记过"用**序号**（`rec_seq` 每按一次 ▶ 开始 +1），
                #       ⛔ **不用"上一拍是不是 recording"**：那样一旦没人轮询（比如你切到别的标签页、
                #          或者面板刚起来）就**永远补不上** —— 🧪 第一版就是这么漏的。
                #    ⚠️ "人按的停止"那种**不补**：`do()` 里按 ■ 时已经记过一行了（别记两遍）
                if why != "人按的停止" and getattr(CFG, "done_logged", 0) != getattr(CFG, "rec_seq", 0):
                    log(f"■ 录完了（{why}）· {n} 条 / {b} 字节 —— **板子那边自己停的**")
                    CFG.done_logged = getattr(CFG, "rec_seq", 0)
            elif st == "idle":
                state = "还没开始"
            else:
                state = f"（板子说：{last or '没回话'}）"
            CFG.last_state = st          # ⚠️ 记下来——下一拍要靠它认"recording → done"那个转折
        except Exception as e:  # noqa: BLE001
            state = f"（问不到 —— 板子在吗？ {type(e).__name__}）"
            CFG.last_state = ""          # 问不到就当"不知道上一拍是什么"（⛔ 不假装还在录）
        body = (
            PAGE.replace("%HOST%", html.escape(CFG.host))
            .replace("%STATE%", html.escape(state))
            .replace("%PHCLS%", phcls)
            .replace("%REFRESH%", refresh)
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
    ap.add_argument("--bind", default="auto",
                    help="绑到哪张网卡（默认 auto = 本机非环回那张 ⇒ Windows 侧能开、局域网打不到）")
    # ⭐ 默认输出目录 = **仓库里的** `cache/trace_demo/`（⛔ 不是 `~/traces`）：
    #    🧪 2026-12-05 用户报："为什么不是当前根目录（cache/trace_demo）里 ——
    #       现在从外面的目录打开会有 trust 问题，默认打开的方式也不对，都是目录引起的"
    #    ⭐ 根因：`~/traces` **在 VS Code 那个窗口的文件夹之外**（你的窗口开的是
    #      `\\\\wsl$\\Ubuntu-24.04\\home\\k\\radxa_platform`）⇒ 打开里面的文件 =
    #      **另开一个窗口 + "是否信任此文件夹"** ✗
    #    ⇒ 放进仓库里：① 落在**同一个窗口**（无 trust 提示、不开新窗）
    #                ② `cache/` **本来就不进版本库**（.gitignore）✓ 不会污染 git
    ap.add_argument("--dir", default=os.path.join(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "cache", "trace_demo"))
    ap.add_argument("--timeout", type=int, default=10)
    ap.add_argument("--spec", default="", help="判据文件（给了就顺手断言）")
    ap.add_argument("--user", default=os.environ.get("WS_USER", "k"))
    ap.add_argument("--passwd", dest="pw", default=os.environ.get("WS_PASS", ""))
    ap.add_argument("--repo", default=os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    ap.add_argument("--viewer", default="",
                    help="打开波形的命令（写了 {} 就替换成路径）。默认：`code --reuse-window <路径>`"
                         "（Windows 侧 VS Code + UNC 路径；⭐ 那个 VCD Waveform Viewer 是它的 "
                         "customEditor，认 *.vcd）")
    ap.add_argument("--no-open", action="store_true", help="取回后别自动打开波形")
    ap.add_argument("--reregister-secs", type=int, default=300,
                    help="隔多久把面板地址再报给板子一次（秒）。⭐ 因为板子那份存在 RuntimeDirectory，"
                         "webd 一重启就没了 —— 所以不能只报一次")
    a = ap.parse_args()
    globals()["CFG"].__dict__.update(vars(a), log=[])
    ip = bind_addr(a.bind)
    print(f"  trace-view 起来了：http://{ip}:{a.listen}/   （板子 {a.host}）", flush=True)
    print(f"  输出目录 {a.dir} · 绑在 {ip}（Windows 侧能开 · 局域网打不到）", flush=True)
    # ⭐ **把自己的地址报给板子**（板子那页 `/trace` 嵌的就是它）—— 见函数头的注释：
    #    WSL 的 IP 重启电脑可能变，光靠配置文件写死就会"重启后连不上"✗
    # ⚠️ **`0.0.0.0` 不报**：那是"网络还没起来"时的兜底（`bind_addr` 拿不到本机 IP）——
    #    报上去板子就会嵌一个**永远连不上**的地址 ✗ ⇒ 宁可留着旧的那份（页面上会标"来自配置"）
    if ip == "0.0.0.0":
        log("⚠️ 这会儿拿不到本机 IP（网络没起来？）—— **没上报地址**，板子那页还是原来那份")
        print("  ⚠️ 拿不到本机 IP ⇒ 没上报地址（等网络好了 `make panel` 重启一次即可）", flush=True)
    else:
        log(f"面板地址 {ip}:{a.listen} → 报给板子：{register_with_board(f'http://{ip}:{a.listen}/')}")
        print(f"  （已把这台的面板地址报给板子 —— 板子页面上「时序」那一项就是它）", flush=True)
        # ⭐ **还要周期性再报** —— 板子那份存在 `/run/webd/`（RuntimeDirectory），webd 一重启就没了
        reregister_loop(f"http://{ip}:{a.listen}/", a.reregister_secs)
    HTTPServer((ip, a.listen), H).serve_forever()


if __name__ == "__main__":
    main()
