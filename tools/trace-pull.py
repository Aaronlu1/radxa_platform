#!/usr/bin/env python3
"""trace-pull —— 从板子上**取一段时序 trace**（第 3/4 步之间的那个工具）

    python3 tools/trace-pull.py <主机> [--timeout 3000] [--out /tmp/t.words]
    python3 tools/trace-pull.py 192.168.71.63 --timeout 3000 --out /tmp/t.words

它干四件事：
  1. `trace op=start timeout_ms=N`  → **板上开始录**（webd 只写请求文件，录的是 robotd）
  2. 轮询 `trace op=state` 直到 `state=done`（或自己超时）
  3. `trace op=fetch`              → 把整段**字流**用二进制帧收回来
  4. 存盘 + 报出对账的数（字节/段/有没有缺段）

⭐ **它只搬字节，不解析** —— 解析是 `core::trace` 的事（`trace-dump` 那条路），
   一份定义，⛔ 不在这儿再写一个解码器。
⚠️ 每帧头 4 字节是**本帧在整段里的偏移**（webd 加的）⇒ 这儿能验**缺段/乱序**。
"""

import argparse
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from wslib import WsClient, OP_TEXT, OP_BIN  # noqa: E402


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("host")
    ap.add_argument("--port", type=int, default=8080)
    ap.add_argument("--timeout", type=int, default=3000, help="板上录制时长上限（ms）")
    ap.add_argument("--out", default="/tmp/trace.words")
    ap.add_argument("--user", default=os.environ.get("WS_USER", "k"))
    ap.add_argument("--passwd", dest="pw", default=os.environ.get("WS_PASS", ""))
    a = ap.parse_args()

    c = WsClient(a.host, a.port, auth=f"{a.user}:{a.pw}", timeout=20).connect()
    print(f"  hello: {c.hello}")

    # ── ① 开始 ──
    c.send_text(f"trace op=start timeout_ms={a.timeout}")
    print(f"  ▶ start（上限 {a.timeout} ms）→ {c.recv()[1]!r}")

    # ── ② 等它自己停（⭐ 超时自停是**板上**的行为，这儿只是等）──
    t0 = time.time()
    last = ""
    while time.time() - t0 < a.timeout / 1000 + 8:
        time.sleep(0.5)
        c.send_text("trace op=state")
        _, msg = c.recv()
        # ⚠️ 文本帧回来是 bytes ⇒ 先解码（🧪 忘了这一步，`startswith(str)` 当场 TypeError）
        text = msg.decode(errors="replace") if isinstance(msg, bytes) else msg
        if text.startswith("trace "):
            last = text[len("trace "):]
            if "state=done" in last:
                break
    print(f"  ⏹ 板上状态：{last or '（没读到 —— 板上有 robotd 吗？）'}")

    # ── ③ 取回（二进制帧 + 一个文字收尾）──
    c.send_text("trace op=fetch")
    got = bytearray()
    frames = 0
    end = ""
    while True:
        op, data = c.recv()
        if op == OP_BIN:
            if len(data) < 4:
                print(f"  ❌ 有一段没有偏移头（{len(data)} 字节）")
                break
            off = int.from_bytes(data[:4], "big")
            # ⭐ **验缺段/乱序**：这段的偏移必须正好接在已收的后面
            if off != len(got):
                print(f"  ❌ 段对不上：这段说偏移 {off}，可我手上只有 {len(got)} 字节")
                break
            got += data[4:]
            frames += 1
        elif op == OP_TEXT:
            text = data.decode(errors="replace") if isinstance(data, bytes) else data
            if text.startswith("trace end"):
                end = text
                break
            if text.startswith("err"):
                print(f"  ❌ 板上回了个错：{text}")
                break
    print(f"  ⬇ {end or '（没有收尾那条）'}")
    print(f"  收下 {len(got)} 字节 / {frames} 段")

    if not got:
        print("  ⛔ 一个字节都没有 —— 别往下走了")
        c.close()
        return 1
    with open(a.out, "wb") as f:
        f.write(got)
    print(f"  → {a.out}")
    print(f"  ⭐ 下一步：cargo run -p robot-core --example trace-dump -- {a.out} {a.out}.vcd")
    c.close()
    return 0


if __name__ == "__main__":
    sys.exit(main())
