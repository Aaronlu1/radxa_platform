#!/usr/bin/env python3
"""ws-probe —— 宿主机侧的 **WebSocket 探针**（只读，用来量链路的稳不稳）

    python3 tools/ws-probe.py <主机> [--secs 30] [--rate 5] [--user k --pass xxx]
    python3 tools/ws-probe.py 192.168.71.63 --secs 60        # 跑一分钟看稳不稳

为什么要有它（而不是用浏览器点一下）：
  ⭐ **"连上了"和"连得稳"是两件事** —— 这个探针量的是后者：
     重连了几次 · 心跳 RTT 的分布 · 有没有一段静默（卡住）· 断线后能不能自己接回来。
  ⭐ 而且它**只用标准库**（socket + hashlib + base64）—— 和 webd "零依赖"是同一个取舍：
     别为了一个探针去装一个 WebSocket 生态。

⚠️ 它**只发 ping**，不改板子上任何东西。
"""

import argparse
import base64
import hashlib
import os
import socket
import statistics
import sys
import time

GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def _recv_exact(sock, n):
    buf = b""
    while len(buf) < n:
        c = sock.recv(n - len(buf))
        if not c:
            raise ConnectionError("对端关了")
        buf += c
    return buf


def handshake(sock, host, path, auth_b64):
    key = base64.b64encode(os.urandom(16)).decode()
    req = (
        f"GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\n"
        f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
        f"Sec-WebSocket-Version: 13\r\nAuthorization: Basic {auth_b64}\r\n\r\n"
    )
    sock.sendall(req.encode())
    # 读到 \r\n\r\n
    head = b""
    while b"\r\n\r\n" not in head:
        c = sock.recv(1)
        if not c:
            raise ConnectionError("握手时对端就关了")
        head += c
    line = head.split(b"\r\n", 1)[0].decode(errors="replace")
    if "101" not in line:
        raise ConnectionError(f"握手失败：{line}")
    want = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
    if want.encode() not in head:
        raise ConnectionError("Sec-WebSocket-Accept 对不上（服务端 SHA-1/base64 不对？）")


def send_text(sock, s):
    """客户端帧必须带掩码（RFC）。"""
    payload = s.encode()
    mask = os.urandom(4)
    hdr = bytes([0x81])
    n = len(payload)
    if n <= 125:
        hdr += bytes([0x80 | n])
    elif n <= 0xFFFF:
        hdr += bytes([0x80 | 126]) + n.to_bytes(2, "big")
    else:
        hdr += bytes([0x80 | 127]) + n.to_bytes(8, "big")
    masked = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
    sock.sendall(hdr + mask + masked)


def recv_frame(sock):
    b0, b1 = _recv_exact(sock, 2)
    fin, op = b0 & 0x80, b0 & 0x0F
    n = b1 & 0x7F
    if n == 126:
        n = int.from_bytes(_recv_exact(sock, 2), "big")
    elif n == 127:
        n = int.from_bytes(_recv_exact(sock, 8), "big")
    masked = b1 & 0x80
    mask = _recv_exact(sock, 4) if masked else b"\0\0\0\0"
    data = _recv_exact(sock, n) if n else b""
    if masked:
        data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
    return fin, op, data


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("host")
    ap.add_argument("--port", type=int, default=8080)
    ap.add_argument("--path", default="/ws")
    ap.add_argument("--secs", type=float, default=20.0, help="跑多久")
    ap.add_argument("--rate", type=float, default=5.0, help="每秒几个心跳")
    ap.add_argument("--user", default=os.environ.get("WS_USER", "k"))
    ap.add_argument("--passwd", dest="pw", default=os.environ.get("WS_PASS", ""))
    a = ap.parse_args()

    auth = base64.b64encode(f"{a.user}:{a.pw}".encode()).decode()
    rtts, reconnects, timeouts = [], 0, 0
    t_end = time.time() + a.secs
    interval = 1.0 / a.rate if a.rate > 0 else 1.0
    gaps = []
    last_msg = None
    hello = None

    while time.time() < t_end:
        # ── 连接（断了就重连 —— 这一步本身就是在验"能不能自己接回来"）──
        try:
            s = socket.create_connection((a.host, a.port), timeout=5)
            s.settimeout(3)
            handshake(s, a.host, a.path, auth)
            fin, op, data = recv_frame(s)
            hello = data.decode(errors="replace") if op == 1 else None
            if reconnects == 0:
                print(f"  hello: {hello}")
        except Exception as e:
            reconnects += 1
            print(f"  ⛔ 连不上/握手失败：{e}", file=sys.stderr)
            time.sleep(0.5)
            continue

        # ── 在这个连接上跑到断、或到时间 ──
        while time.time() < t_end:
            ts = int(time.time() * 1000)
            t0 = time.time()
            try:
                send_text(s, f"ping ts={ts}")
                while True:
                    fin, op, data = recv_frame(s)
                    if op == 1 and data.startswith(b"pong"):
                        break
                    if op == 9:  # 服务端 Ping → 回 Pong
                        s.sendall(bytes([0x8A, 0x80]) + os.urandom(4))
                rtts.append((time.time() - t0) * 1000)
                if last_msg is not None:
                    gaps.append((t0 - last_msg) * 1000)
                last_msg = time.time()
            except socket.timeout:
                timeouts += 1
                break
            except Exception:
                break
            time.sleep(max(0.0, interval - (time.time() - t0)))
        try:
            s.close()
        except Exception:
            pass
        reconnects += 1

    print()
    print(f"  ===== 结果（{a.secs:.0f} 秒，目标 {a.rate:g}/秒）=====")
    print(f"  重连次数（含最后一次正常结束）：{reconnects}")
    print(f"  超时次数：{timeouts}")
    print(f"  心跳成功：{len(rtts)} 次")
    if rtts:
        r = sorted(rtts)
        at = lambda q: r[min(len(r) - 1, int((len(r) - 1) * q))]
        print(f"  RTT  min {r[0]:.1f} · 中位 {at(.5):.1f} · p90 {at(.9):.1f} · "
              f"p99 {at(.99):.1f} · max {r[-1]:.1f} ms")
        print(f"  平均 {statistics.mean(r):.1f} ms")
    if gaps:
        g = sorted(gaps)
        print(f"  两次心跳的间隔 中位 {g[len(g)//2]:.1f} ms · max {g[-1]:.1f} ms")


if __name__ == "__main__":
    main()
