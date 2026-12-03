#!/usr/bin/env python3
"""wslib —— 宿主机侧的**最小 WebSocket 客户端**（只读工具用，只用标准库）

⭐ 为什么单独成模块：`ws-probe.py`（量稳不稳）和 `ws-load.py`（量能扛多少）
  **用的是同一段协议** —— 两份各写一遍，迟早会漂。
⭐ 为什么只用标准库：和 `webd` "零依赖"是同一个取舍 —— **别为了一个探针去装一个生态**。

⚠️ 客户端帧**必须带掩码**（RFC 6455）；服务端发回来的**不带**。
"""

import base64
import hashlib
import os
import socket

GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

OP_CONT, OP_TEXT, OP_BIN, OP_CLOSE, OP_PING, OP_PONG = 0, 1, 2, 8, 9, 10


def _mask(payload, mask):
    return bytes(b ^ mask[i % 4] for i, b in enumerate(payload))


def _header(op, n, masked):
    h = bytes([0x80 | op])
    m = 0x80 if masked else 0
    if n <= 125:
        h += bytes([m | n])
    elif n <= 0xFFFF:
        h += bytes([m | 126]) + n.to_bytes(2, "big")
    else:
        h += bytes([m | 127]) + n.to_bytes(8, "big")
    return h


class WsClient:
    """一条 WebSocket 连接。⚠️ 不是线程安全的，一个实例一个线程。"""

    def __init__(self, host, port=8080, path="/ws", auth=None, token=None, timeout=15):
        self.host, self.port, self.path = host, port, path
        self.timeout = timeout
        self._auth = auth          # "user:pass" → 走 Authorization 头
        self._token = token        # 或者 base64(user:pass) → 走 ?token=（浏览器那条路）
        self.sock = None
        self.rf = None             # 带缓冲的读端（⭐ 压测要它：逐字节读会慢到量不出吞吐）
        self.hello = None
        self._pre = b""

    def connect(self):
        self.sock = socket.create_connection((self.host, self.port), timeout=self.timeout)
        self.sock.settimeout(self.timeout)
        key = base64.b64encode(os.urandom(16)).decode()
        path = self.path
        if self._token:
            path += ("&" if "?" in path else "?") + "token=" + self._token
        req = (
            f"GET {path} HTTP/1.1\r\nHost: {self.host}\r\nUpgrade: websocket\r\n"
            f"Connection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n"
        )
        if self._auth:
            req += "Authorization: Basic " + base64.b64encode(self._auth.encode()).decode() + "\r\n"
        self.sock.sendall((req + "\r\n").encode())

        # ⚠️⚠️ 这里读的是**一大块**（4096），所以很可能**把服务端紧接着发的
        #    `hello` 帧也一起读进来了** —— 那截**绝不能扔**，要留给后面的 recv。
        #    🧪 2026-12-03 踩过：扔掉之后 `recv()` 永远等不到数据，直接超时。
        #    （逐字节读到 `\r\n\r\n` 就不会有这个问题 —— 但那样每次握手多几百次系统调用。）
        head = b""
        while b"\r\n\r\n" not in head:
            c = self.sock.recv(4096)
            if not c:
                raise ConnectionError("握手时对端就关了")
            head += c
        idx = head.index(b"\r\n\r\n") + 4
        first = head.split(b"\r\n", 1)[0].decode(errors="replace")
        if "101" not in first:
            raise ConnectionError(f"握手失败：{first}")
        want = base64.b64encode(hashlib.sha1((key + GUID).encode()).digest()).decode()
        if want.encode() not in head[:idx]:
            raise ConnectionError("Sec-WebSocket-Accept 对不上（服务端 SHA-1/base64 不对？）")
        self._pre = head[idx:]          # ⭐ 多读的那截：`hello` 很可能就在这儿
        self.rf = self.sock.makefile("rb")
        op, data = self.recv()
        self.hello = data.decode(errors="replace") if op == OP_TEXT else None
        return self

    def _read(self, n):
        """先吃握手剩下的那截，不够再去 socket 上读。"""
        if not self._pre:
            return self.rf.read(n)
        take, self._pre = self._pre[:n], self._pre[n:]
        if len(take) == n:
            return take
        return take + self.rf.read(n - len(take))

    def send_text(self, s):
        self._send(OP_TEXT, s.encode())

    def send_binary(self, b):
        self._send(OP_BIN, b)

    def _send(self, op, payload):
        m = os.urandom(4)
        self.sock.sendall(_header(op, len(payload), True) + m + _mask(payload, m))

    def recv(self):
        """读一帧 → `(opcode, data)`。

        ⚠️ 服务端的 `Ping` **自动回 `Pong`**（不然对端 60 秒会把我们踢掉）——
           但**仍然把它返回给调用方**，因为"收到过 ping"本身是个信号。
        """
        b = self._read(2)
        if len(b) < 2:
            raise ConnectionError("对端关了")
        b0, b1 = b[0], b[1]
        op = b0 & 0x0F
        n = b1 & 0x7F
        if n == 126:
            n = int.from_bytes(self._read(2), "big")
        elif n == 127:
            n = int.from_bytes(self._read(8), "big")
        mask = self._read(4) if (b1 & 0x80) else None
        data = self._read(n) if n else b""
        if mask:
            data = _mask(data, mask)
        if op == OP_PING:
            self._send(OP_PONG, data)
        return op, data

    def close(self):
        try:
            self._send(OP_CLOSE, (1000).to_bytes(2, "big"))
        except Exception:
            pass
        try:
            if self.rf:
                self.rf.close()
            self.sock.close()
        except Exception:
            pass


def parse_kv(line):
    """把一行 `类型 k=v …` 拆成 `(类型, {k: v})` —— 和服务端同一个形状。"""
    parts = line.split()
    if not parts:
        return "", {}
    kv = {}
    for p in parts[1:]:
        if "=" in p:
            k, _, v = p.partition("=")
            kv[k] = v
    return parts[0], kv
