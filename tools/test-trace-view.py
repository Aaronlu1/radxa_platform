#!/usr/bin/env python3
"""test-trace-view —— **面板那行状态**的脱机判据（⛔ 不需要板子、不需要板子在线）。

    python3 tools/test-trace-view.py        # 退出码 0 全过 · 1 有断言不过

── ⭐ 为什么要有它 ────────────────────────────────────────────────
  面板那段状态是**服务端渲染**：板子的回话 → 一句话 + 一个颜色 + 要不要自动刷新。
  ⚠️ 而它**穷举板子会说的话**（idle / recording / done / 认不出来的话 / 没回话 / 连不上），
  ⇒ 只要有一个分支**漏了赋值**，那一支就 **500** —— 而且**偏偏是最常看到的那几支**
  （🧪 2026-12-05 真发生过：`idle` 和"认不出的话"两支都 `UnboundLocalError`，
     而 `py_compile` 查不出来 —— 那是**运行时**错，不是语法错）。

  ⇒ 所以：**把板子换成假的**，六种回话各走一遍，只断言"没炸 + 该显示的字在里面" ✓
     ⛔ **不测"波形好不好看"** —— 那是人的活（同 [12-安全检查表] 那条判据准则）。

── ⭐ 顺手钉住的两件（都是"这条判据当初被做出来要防的那个误解"）──────
  · `full` / `saturated` **必须露出来**：不说的话，你看着 212 条会**以为那是全部**
  · 只有 `recording` 那支**才自动刷新** —— 录完了还在每秒刷 = 白连板子
"""

import importlib.util
import os
import sys
import threading
import urllib.error
import urllib.request
from http.server import HTTPServer

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("tv", os.path.join(HERE, "trace-view.py"))
tv = importlib.util.module_from_spec(spec)
sys.modules["tv"] = tv
spec.loader.exec_module(tv)

tv.CFG.__dict__.update(host="1.2.3.4", port=8080, user="k", pw="", dir="/tmp/t",
                       timeout=10, spec="", repo="/tmp", no_open=True, viewer="", log=[])

# 板子会说的六种话（值是**真形状**：见 core/src/trace.rs 的 status_line）
IDLE = "trace state=idle records=0 bytes=0 timeout=no full=no saturated=no elapsed_ms=0 trace_us_max=0"
CASES = [
    # 名字,                板子的回话（或异常）,        该显示的字,                     要自动刷新吗
    ("正在录",     ["trace state=recording records=42 bytes=336 timeout=no full=no "
                    "saturated=no elapsed_ms=3100 trace_us_max=20"], "正在录", True),
    ("人按停的",   ["trace state=done records=212 bytes=1696 timeout=no full=no "
                    "saturated=no elapsed_ms=3000 trace_us_max=18"], "人按的停止", False),
    ("超时自停",   ["trace state=done records=212 bytes=1696 timeout=yes full=no "
                    "saturated=no elapsed_ms=10000 trace_us_max=20"], "超时自停", False),
    # ⚠️ 这两种是**真的会撞上**的形状（见 robotd：timeout 优先于 full）——
    #    ⛔ 别把 timeout/full 同时写 yes：那一拍两个条件同时成立才可能，不是常态
    ("到缓冲上限", ["trace state=done records=900 bytes=7200 timeout=no full=yes "
                    "saturated=no elapsed_ms=4000 trace_us_max=31"], "没记完", False),
    ("顶到上限",   ["trace state=done records=212 bytes=3392 timeout=yes full=no "
                    "saturated=yes elapsed_ms=10000 trace_us_max=20"], "该加宽", False),
    ("还没开始",   [IDLE], "还没开始", False),
    ("板子乱说",   ["trace 谁能看懂这个"], "谁能看懂这个", False),
    ("没回话",     [], "没回话", False),
    ("板子不在",   RuntimeError("ConnectionRefused"), "板子在吗", False),
]

cur = [""]


def fake_ws(msgs, want_binary=False):
    """⭐ 顶掉真的 `ws()`：连板子那一步在这儿被**换成背台词**"""
    r = CASES_BY_NAME[cur[0]]
    if isinstance(r, Exception):
        raise r
    return r, b""


CASES_BY_NAME = {c[0]: c[1] for c in CASES}
tv.ws = fake_ws

srv = HTTPServer(("127.0.0.1", 0), tv.H)
port = srv.server_address[1]
threading.Thread(target=srv.serve_forever, daemon=True).start()

bad = 0
for name, _reply, want, want_refresh in CASES:
    cur[0] = name
    try:
        r = urllib.request.urlopen(f"http://127.0.0.1:{port}/", timeout=5)
        code, body = r.status, r.read().decode()
    except urllib.error.HTTPError as e:     # 500 就是从这儿出来的
        code, body = e.code, e.read().decode()
    except Exception as e:  # noqa: BLE001
        code, body = 0, f"{type(e).__name__}: {e}"

    # 面板那行状态（`<p class="phase …">…</p>`）
    line = next((l for l in body.splitlines() if 'class="phase' in l), "")
    auto = "http-equiv" in body

    why = []
    if code != 200:
        # ⚠️ 多半是那一支**抛异常**了 ⇒ 连接被关，客户端连响应头都没拿到（所以是 0，不是 500）
        why.append(f"没拿到页面（HTTP {code}）—— 这一支多半抛异常了（堆栈在服务端那侧）")
    if "UnboundLocalError" in body or "NameError" in body or "Traceback" in body:
        why.append("炸了（页面里是堆栈）")
    if want not in line:
        why.append(f"那行里没有「{want}」")
    if auto != want_refresh:
        why.append(f"自动刷新应={want_refresh}，实际={auto}")

    ok = not why
    bad += not ok
    mark = "✅" if ok else "❌"
    f5 = "自动刷新" if auto else "不刷新"
    print(f"  {mark} {name:6s} {f5}  {line.strip()[:88]}")
    for w in why:
        print(f"       ⚠️ {w}")

print()
if bad:
    print(f"❌ {bad} 支不对 —— 面板那行状态见 tools/trace-view.py 的 <p class=\"phase\">")
else:
    print(f"✅ {len(CASES)} 支全对（六种回话 + 认不出 + 没回话 + 连不上）")

# ── ⭐ 第 10 支：**结束那一行**（用户 2026-12-05："日志窗口不会显示停止信息，每次采集都只有开始"）
#    ⚠️ 根因：日志块**只记你按过的键**，而**超时自停是板子上发生的** —— 面板从没去过问。
#    ⚠️ 这一支**要有三步**：先按 ▶ 开始（面板才知道"这一段是我起的"），
#       再让它看到 `done`（补"结束"那行），最后**再看一眼**（⛔ 不能记两遍）。
#    ⭐ 判据按**序号**（`rec_seq`），⛔ 不是"上一拍是不是 recording" ——
#       后者一旦没人轮询就永远补不上（🧪 第一版就是这么漏的）。
t_bad = 0


def get(path="/"):
    return urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=5).read().decode()


try:
    cur[0] = "正在录"
    get("/go?op=start&timeout=3")            # ① 面板"自己起了一段"
    get("/")                                 # （状态那拍：正在录）
    cur[0] = "超时自停"
    body = get("/")                          # ② 板子自己停了
    n1 = body.count("■ 录完了")
    body2 = get("/")                         # ③ 再看一眼
    n2 = body2.count("■ 录完了")
    if n1 == 1 and n2 == 1:
        print("  ✅ 结束行   补上了，而且**只记一次**（不是每拍都记）")
    else:
        t_bad = 1
        print(f"  ❌ 结束行   第一次 {n1} 次、第二次 {n2} 次（该各 1 次）")

    # ⚠️ **人按的停止**不补（`do()` 里按 ■ 时已经记过一行了 —— 别记两遍）
    #    ⚠️ 判据看的是**增量**，⛔ 不是"整页里有没有" —— 日志块是**累积**的，
    #       前面那一步记过的还留在上面（🧪 我第一版就这么误判了一次）
    before = get("/").count("■ 录完了")
    cur[0] = "人按停的"
    get("/go?op=start&timeout=3")            # 再起一段（rec_seq +1）
    after = get("/").count("■ 录完了")
    if after == before:
        print("  ✅ 人按停   没**多**记一行（按 ■ 时已经记过了，不重复）")
    else:
        t_bad = 1
        print(f"  ❌ 人按停   多记了一行（{before} → {after}）—— 该由 ■ 那一步记，别记两遍")
except Exception as e:  # noqa: BLE001
    t_bad = 1
    print(f"  ❌ 结束行   跑不起来：{type(e).__name__}: {e}")

sys.exit(1 if (bad or t_bad) else 0)
