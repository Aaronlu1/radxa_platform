#!/usr/bin/env python3
"""ws-probe —— 宿主机侧的 **WebSocket 探针**（量这条链路**稳不稳**）

    python3 tools/ws-probe.py <主机> [--secs 30] [--rate 5] [--user k --pass xxx]
    python3 tools/ws-probe.py 192.168.71.63 --secs 60

为什么要有它（而不是用浏览器点一下）：
  ⭐ **"连上了"和"连得稳"是两件事** —— 这个探针量的是后者：
     重连了几次 · 心跳 RTT 的分布 · 有没有一段静默（卡住）· 断线后能不能自己接回来。
  ⭐ 协议那半在 `tools/wslib.py` —— 和 `ws-load.py` **共用一份**（别写两遍）。

⚠️ 它**只发 ping**，不改板子上任何东西。
⚠️ **短样本不可信**：8 秒那次 p90 到过 102 ms，45 秒那次 p90 只有 5.8 ms ——
   "量一个尾巴"这件事本身就需要长样本（见 cmemory/04-实测数字.md A.6）。
"""

import argparse
import os
import statistics
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from wslib import WsClient, OP_TEXT  # noqa: E402


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("host")
    ap.add_argument("--port", type=int, default=8080)
    ap.add_argument("--secs", type=float, default=20.0, help="跑多久")
    ap.add_argument("--rate", type=float, default=5.0, help="每秒几个心跳")
    ap.add_argument("--user", default=os.environ.get("WS_USER", "k"))
    ap.add_argument("--passwd", dest="pw", default=os.environ.get("WS_PASS", ""))
    a = ap.parse_args()

    rtts, gaps, timeouts = [], [], 0
    reconnects = 0
    t_end = time.time() + a.secs
    interval = 1.0 / a.rate if a.rate > 0 else 1.0
    last_rx = None

    while time.time() < t_end:
        # ── 连接（断了就重连 —— 这一步本身就是在验"能不能自己接回来"）──
        try:
            c = WsClient(a.host, a.port, auth=f"{a.user}:{a.pw}").connect()
            if reconnects == 0:
                print(f"  hello: {c.hello}")
            else:
                print(f"  ↻ 重连成功（第 {reconnects} 次）：{c.hello}")
        except Exception as e:  # noqa: BLE001
            reconnects += 1
            print(f"  ⛔ 连不上/握手失败：{e}", file=sys.stderr)
            time.sleep(0.5)
            continue

        # ── 在这个连接上跑到断、或到时间 ──
        while time.time() < t_end:
            ts = int(time.time() * 1000)
            t0 = time.time()
            try:
                c.send_text(f"ping ts={ts}")
                while True:
                    op, data = c.recv()   # wslib 会**自动回 Pong**（对端的 keepalive）
                    if op == OP_TEXT and data.startswith(b"pong"):
                        break
                rtts.append((time.time() - t0) * 1000)
                if last_rx is not None:
                    gaps.append((t0 - last_rx) * 1000)
                last_rx = time.time()
            except Exception:  # noqa: BLE001
                timeouts += 1
                break
            time.sleep(max(0.0, interval - (time.time() - t0)))
        try:
            c.close()
        except Exception:  # noqa: BLE001
            pass
        reconnects += 1

    print()
    print(f"  ===== 结果（{a.secs:.0f} 秒，目标 {a.rate:g}/秒）=====")
    print(f"  重连次数（含最后一次正常结束）：{reconnects}")
    print(f"  超时次数：{timeouts}")
    print(f"  心跳成功：{len(rtts)} 次")
    if rtts:
        r = sorted(rtts)
        at = lambda q: r[min(len(r) - 1, int((len(r) - 1) * q))]  # noqa: E731
        print(f"  RTT  min {r[0]:.1f} · 中位 {at(.5):.1f} · p90 {at(.9):.1f} · "
              f"p99 {at(.99):.1f} · max {r[-1]:.1f} ms")
        print(f"  平均 {statistics.mean(r):.1f} ms")
    if gaps:
        g = sorted(gaps)
        print(f"  两次心跳的间隔 中位 {g[len(g)//2]:.1f} ms · max {g[-1]:.1f} ms")


if __name__ == "__main__":
    main()
