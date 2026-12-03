#!/usr/bin/env python3
"""ws-load —— **WebSocket 的负载测试**：这条链路单位时间能扛多少

    python3 tools/ws-load.py <主机>                     # 默认：推（量吞吐）
    python3 tools/ws-load.py <主机> --n 50000 --size 4096
    python3 tools/ws-load.py <主机> --mode rtt --secs 10     # 量往返速率
    python3 tools/ws-load.py <主机> --mode conns --count 8    # 量并发

── 三个模式量的**不是同一件事**，别混 ──────────────────────────────
  · **push**  服务端**主动推** N 个帧 → 量**吞吐能力**（B/s）⭐ 这才是"能扛多少"
  · **rtt**   一问一答连着打 → 量**往返速率**（受延迟限制，不是吞吐）
  · **conns** 多个连接同时打 → 量**并发**（⚠️ 服务端是一连接一线程，板子小）

── ⭐ 它同时量"丢没丢" ───────────────────────────────────────────
  每个推帧的头 4 字节是**序号** → 客户端能验**缺口/乱序/重复**。
  ⚠️ 只报吞吐、不报丢没丢，等于没量 —— 这条链路的毛病本来就是"会丢"。

⚠️ 它**只读**：`bench` 是服务端主动推，不改板子上任何东西。
⚠️ 压测会让板子 CPU 拉满、发热上升（低功耗准则的反面）—— 跑完就停，别常开。
"""

import argparse
import base64
import os
import statistics
import sys
import multiprocessing as mp  # noqa: F401  (conns 模式用【进程】——线程会被 GIL 带偏)
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from wslib import WsClient, parse_kv, OP_TEXT, OP_BIN, OP_PING  # noqa: E402


def mb(b):
    return b / 1024 / 1024


def human_rate(bytes_, secs):
    return f"{mb(bytes_)/secs:.2f} MiB/s（{bytes_*8/1e6/secs:.1f} Mbit/s）"


def do_push(a):
    c = WsClient(a.host, a.port, auth=f"{a.user}:{a.pw}").connect()
    print(f"  hello: {c.hello}")
    total = a.n * a.size
    print(f"  要推 {a.n} 帧 × {a.size} 字节 = {mb(total):.1f} MiB")
    c.send_text(f"bench n={a.n} size={a.size}")

    got = 0
    bytes_got = 0
    gaps = 0
    dups = 0
    out_of_order = 0
    expect = 0
    seen_max = -1
    srv_ms = None
    t0 = time.time()
    while True:
        op, data = c.recv()
        if op == OP_TEXT:
            kind, kv = parse_kv(data.decode(errors="replace"))
            if kind == "done":
                srv_ms = int(kv.get("ms", "0"))
                break
            if kind == "err":
                print(f"  ⛔ 服务端拒绝：{data.decode(errors='replace')}")
                return 2
            continue
        if op != OP_BIN:
            continue
        got += 1
        bytes_got += len(data)
        idx = int.from_bytes(data[:4], "big")
        if idx < expect:
            dups += 1
        elif idx > expect:
            gaps += idx - expect
        if idx < seen_max:
            out_of_order += 1
        seen_max = max(seen_max, idx)
        expect = idx + 1
    wall = time.time() - t0
    c.close()

    print()
    print("  ── 结果 ──")
    print(f"  收到 {got}/{a.n} 帧 · {mb(bytes_got):.1f} MiB")
    lost = a.n - got
    mark = "✅" if (lost == 0 and gaps == 0 and dups == 0 and out_of_order == 0) else "⚠️"
    print(f"  {mark} 缺帧 {lost} · 序号缺口 {gaps} · 重复 {dups} · 乱序 {out_of_order}")
    print()
    if srv_ms:
        # ⚠️⚠️ **别把这个数说成"不含网络"** —— 那是我第一版写错的话。
        #    它量的是"服务端**把帧写进 socket** 花的时间"，而 write 会在
        #    **发送缓冲满了的时候被内核阻塞** —— 数据量一大，这里面**就含了链路**。
        #    🧪 证据：4 KiB × 16000（62.5 MiB）那次，服务端侧 0.96 MiB/s，
        #       而 64 B × 100000（6.1 MiB）那次是 1.72 MiB/s —— 前者**比后者慢**，
        #       说明前者是被反压住的，不是"板子算得慢"。
        print(f"  服务端写出去用了 {srv_ms} ms  ⚠️ **大数据量下这里面就含了链路**"
              f"（内核在发送缓冲满了时会阻塞写）")
        print(f"    ⇒ {human_rate(bytes_got, srv_ms/1000)} · {got/(srv_ms/1000):,.0f} 帧/s")
    print(f"  客户端收完用了 {wall*1000:.0f} ms  ← 含网络")
    print(f"    ⇒ {human_rate(bytes_got, wall)} · {got/wall:,.0f} 帧/s")
    if srv_ms:
        print(f"  两侧差值 {(wall*1000-srv_ms):.0f} ms —— ⚠️ 差得小**不代表**链路快，"
              f"只代表服务端那侧的写也被链路堵着")
    return 0


def do_rtt(a, client_factory=None, label=""):
    """能返回统计的一轮往返压测（conns 模式也复用它）。"""
    mk = client_factory or (lambda: WsClient(a.host, a.port, auth=f"{a.user}:{a.pw}").connect())
    c = mk()
    rtts = []
    t_end = time.time() + a.secs
    while time.time() < t_end:
        t0 = time.time()
        c.send_text(f"ping ts={int(t0*1000)}")
        while True:
            op, data = c.recv()
            if op == OP_TEXT and data.startswith(b"pong"):
                break
        rtts.append((time.time() - t0) * 1000)
    c.close()
    return rtts


def do_conns(a):
    """并发：N 条连接同时打。

    ⚠️⚠️ **必须用【进程】不能用【线程】**。
    🧪 2026-12-03 踩过：第一版用 `threading`，8 条连接只给出 3.4 倍（591 vs 176 次/秒），
       看着像"板子扛不住并发"。**但那是假的** —— 同一时刻量板子：
       **load 0.43（基线 0.42）· webd CPU 0.9% · 温度不变**，板子**根本没忙**。
       瓶颈是**测试客户端自己**：Python 的多线程受 **GIL** 限制，一个进程里
       8 条连接**用不上多核**。
    ⭐ 教训：**压测工具本身会成为被测系统的瓶颈** ——
       所以"量负载"先得量清楚"**是谁在忙**"（这条对板子那侧也一样：
       跑的时候要同时看 `load`/`CPU`，不然分不清是链路还是板子）。

    ⚠️ 第二版踩的坑：用 `mp.Queue` + `join()` —— **经典死锁**：
       子进程往 Queue 里塞结果、父进程在 `join()` 上等，谁也不动。
       🧪 真发生了：一个 10 秒的测试**跑了 10 分钟没完**。
       ⭐ 正解是 `ProcessPoolExecutor`（它替你收结果），**别自己拿 Queue 配 join**。
    """
    from concurrent.futures import ProcessPoolExecutor

    print(f"  {a.count} 个【进程】（不是线程 —— GIL 会把结论带偏）× {a.secs:.0f} 秒")
    all_rtts, errs = [], []
    t0 = time.time()
    with ProcessPoolExecutor(max_workers=a.count) as ex:
        futs = [ex.submit(do_rtt, a) for _ in range(a.count)]
        for i, f in enumerate(futs):
            try:
                all_rtts.extend(f.result())
            except Exception as e:  # noqa: BLE001
                errs.append(f"#{i}: {e}")
    wall = time.time() - t0

    print()
    print("  ── 结果 ──")
    if errs:
        print(f"  ⛔ 有 {len(errs)} 条连接出错：")
        for e in errs[:5]:
            print(f"      {e}")
    n = len(all_rtts)
    if not n:
        print("  ⛔ 一次往返都没成功")
        return
    print(f"  总共 {n:,} 次往返 · {wall:.1f} 秒 · **{n/wall:,.0f} 次/秒**（{a.count} 条连接）")
    r = sorted(all_rtts)
    at = lambda qq: r[min(n - 1, int((n - 1) * qq))]  # noqa: E731
    print(f"  RTT  min {r[0]:.1f} · 中位 {at(.5):.1f} · p90 {at(.9):.1f} · "
          f"p99 {at(.99):.1f} · max {r[-1]:.1f} ms")
    print(f"  单条连接约 {n/wall/a.count:,.0f} 次/秒"
          f"（⚠️ 和「一条连接单跑」比一下 = 并发的扩展性）")
    print("  ⚠️ 跑的时候**同时看板子的 load / webd CPU** —— "
          "板子没忙就说明瓶颈在链路或客户端，不在板子")


def do_rtt_mode(a):
    print(f"  一条连接尽力打 {a.secs:.0f} 秒")
    t0 = time.time()
    rtts = do_rtt(a)
    wall = time.time() - t0
    print()
    print("  ── 结果 ──")
    n = len(rtts)
    print(f"  {n:,} 次往返 · {wall:.1f} 秒 · **{n/wall:,.0f} 次/秒**")
    r = sorted(rtts)
    at = lambda q: r[min(n - 1, int((n - 1) * q))]  # noqa: E731
    print(f"  RTT  min {r[0]:.1f} · 中位 {at(.5):.1f} · p90 {at(.9):.1f} · "
          f"p99 {at(.99):.1f} · max {r[-1]:.1f} ms")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("host")
    ap.add_argument("--port", type=int, default=8080)
    ap.add_argument("--mode", choices=["push", "rtt", "conns"], default="push")
    ap.add_argument("--n", type=int, default=20000, help="push：推几帧")
    ap.add_argument("--size", type=int, default=4096, help="push：每帧几字节")
    ap.add_argument("--secs", type=float, default=10.0, help="rtt/conns：跑多久")
    ap.add_argument("--count", type=int, default=8, help="conns：几条连接")
    ap.add_argument("--user", default=os.environ.get("WS_USER", "k"))
    ap.add_argument("--passwd", dest="pw", default=os.environ.get("WS_PASS", ""))
    a = ap.parse_args()

    print(f"== ws-load · {a.mode} · {a.host}:{a.port} ==")
    if a.mode == "push":
        return do_push(a)
    if a.mode == "rtt":
        do_rtt_mode(a)
    else:
        do_conns(a)
    return 0


if __name__ == "__main__":
    sys.exit(main() or 0)
