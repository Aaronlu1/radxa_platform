#!/usr/bin/env python3
"""log-pull —— 从板子上**取日志**

    python3 tools/log-pull.py                              # 默认：和网页同一个源（journald）
    python3 tools/log-pull.py -u robotd                    # ⭐ 某个服务的最后 200 行
    python3 tools/log-pull.py -u robotd -m warning         # 只要 warning 及以上
    python3 tools/log-pull.py --out /tmp/robotd.log        # 存文件（再 `diff` 两圈）
    python3 tools/log-pull.py --json                       # stdout 只出一个 JSON 对象
    python3 tools/log-pull.py --src syslog                 # 老那条路（rsyslog 的 /run/log/syslog）

── ⭐ 两个源，**别混**（🧪 2026-12-05 实测）─────────────────────────
  | 源 | 从哪读 | 特点 |
  |---|---|---|
  | `--src journal`（**默认**）| `ssh … journalctl` | ⭐ **能在源头按单元/级别过滤**（`-u robotd -n 200` 真的给你 robotd 的最后 200 行）= **网页现在读的那一份** ✓ |
  | `--src syslog`          | **HTTP** `/api/log?u=&m=` | rsyslog 的 `/run/log/syslog`。⚠️ **只能 tail 最后 200 行、再过滤** ⇒ 大噪音下**看不到我们自己的服务**；tag 还是**程序名**（`audiod.sh`）不是单元名 |

  ⛔ 为什么默认给 journal：**"页面上看到的"和"命令行拿到的"要永远是同一份**（一份解析，两处用）——
     而页面已经改读 journald 了（[D-031]）。
  ⚠️ **`--src syslog` 那条在 2026-12-05 之后多半是空的** —— 那台机器上 rsyslog 已经
     **关掉**了（`log.rsyslog = off`，省 4.7 MB + 一份重复日志）。留着这个源是为了
     "没关 rsyslog 的卡"和对照排查。
  ⭐ "0 行 + 给了 `-u`"时这个脚本**会把原因说出来**，别让"没测"装成"通过"。
     （⚠️ 我第一版把 syslog 那条写成了"源里根本没有我们自己的服务" —— 那是**读不到被当成 0**，
       见 [D-029 → D-031]。）

── ⭐ 两条讲究 ─────────────────────────────────────────────────────
  · ⭐ 打出来的就是**逐行原文**（syslog 那条只去掉 `<pre>` 包装 + HTML 反转义）——
    ⛔ 不重排、不加前缀：这样 `diff` 两圈的日志才有意义
  · ⭐ `--u` / `--m` 的含义和网页那两个下拉框**一致**：
      `--u` = 模块（单元名）· `--m` = **最低级别**
      `debug` < `info` < `notice` < `warning` < `err` < `crit` < `alert` < `emerg`

⚠️ 退出码（同 core 那套规矩）：**0** 拿到了 · **2** 用法/环境不对 · **3** 拿不到（板子不在网 / 401）
   ⛔ **"没拿到"不许说成"没有日志"** —— 那正是"没测 ≠ 通过"那一类误读
"""

import argparse
import base64
import html
import json
import os
import re
import subprocess
import sys
import urllib.error
import urllib.parse
import urllib.request

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENVF = os.path.join(REPO, "cache", "provision.env")

# ⚠️ 这份别名表和 `core::logline::Level::parse` **必须一致**（那边是权威）——
#    journalctl 只认短名（`err` 不认 `error`），所以先在这边归一。
LEVEL_ALIAS = {
    "panic": "emerg", "emerg": "emerg",
    "alert": "alert",
    "critical": "crit", "crit": "crit",
    "error": "err", "err": "err",
    "warn": "warning", "warning": "warning",
    "notice": "notice", "info": "info", "debug": "debug",
}


def from_env_file(path):
    """把 `cache/provision.env` 读成 dict（⭐ 凭据只从这儿来，⛔ 不进命令行历史/git）"""
    kv = {}
    try:
        with open(path, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line or line.startswith("#") or "=" not in line:
                    continue
                k, _, v = line.partition("=")
                kv[k.strip()] = v.strip().strip("'\"")
    except OSError:
        pass
    return kv


def fetch_journal(host, user, unit, level, lines, timeout=20):
    """`ssh … journalctl` 取日志 —— ⭐ **我们自己的服务**（robotd/webd…）在这儿

    ⚠️ `-o short-iso`：默认那种 `Aug 14 06:32:16` **没有年份**，跨年/跨圈对不上；
       ISO 带完整日期，`diff` 两圈才有意义。
    ⚠️ 不带 `--no-pager` 的话，非交互 ssh 下 journalctl 会**卡住等翻页**。
    """
    cmd = ["journalctl", "--no-pager", "-o", "short-iso", "-n", str(lines)]
    if unit:
        cmd += ["-u", unit]
    if level:
        lv = LEVEL_ALIAS.get(level.lower())
        if lv is None:
            raise ValueError(f"不认识的级别：{level}（认这些：{' '.join(sorted(set(LEVEL_ALIAS)))}）")
        cmd += ["-p", lv]
    r = subprocess.run(
        ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8", f"{user}@{host}"]
        + [" ".join(cmd)],
        capture_output=True, text=True, timeout=timeout)
    if r.returncode != 0:
        raise RuntimeError(f"journalctl 退出码 {r.returncode}：{(r.stderr or '').strip()[:200]}")
    return r.stdout.splitlines()


def fetch(host, port, user, pw, unit, level, timeout=15):
    """问一次 /api/log —— 返回 (行列表, 原始片段)；拿不到就抛异常"""
    q = []
    if unit:
        q.append("u=" + urllib.parse.quote(unit))
    if level:
        q.append("m=" + urllib.parse.quote(level))
    url = f"http://{host}:{port}/api/log" + ("?" + "&".join(q) if q else "")
    req = urllib.request.Request(url)
    # ⚠️ webd 是 Basic 认证（局域网明文，见 cmemory/12）；凭据**只**从 provision.env 来
    tok = base64.b64encode(f"{user}:{pw}".encode()).decode()
    req.add_header("Authorization", "Basic " + tok)
    with urllib.request.urlopen(req, timeout=timeout) as r:
        raw = r.read().decode("utf-8", errors="replace")
    # 板子回的是 `<pre class="log">…</pre>`（和网页刷的那块**同一个**）——
    # ⚠️ 只脱这层壳：>、<、& 是 html_escape 过的，要转回来才是原文
    m = re.search(r"<pre[^>]*>(.*)</pre>", raw, re.S)
    body = m.group(1) if m else raw
    body = html.unescape(body)
    lines = body.splitlines()
    # ⚠️ 空日志时 `<pre>` 里就是一个空行 —— 别把它当成"有一行日志"
    if lines == [""]:
        lines = []
    return lines


def main():
    ap = argparse.ArgumentParser(description="取板上日志（syslog = 网页同一个源 · journal = 我们服务的）")
    ap.add_argument("host", nargs="?", default="", help="板子地址（不给就从 cache/provision.env 拿）")
    ap.add_argument("--port", type=int, default=8080)
    ap.add_argument("--src", choices=("journal", "syslog"), default="journal",
                    help="journal = ssh journalctl（⭐ 默认，和网页同一个源）· "
                         "syslog = HTTP /api/log（老那条路；那台机器上 rsyslog 已关 ⇒ 多半是空的）")
    ap.add_argument("-u", "--u", default="", help="模块（单元名）")
    ap.add_argument("-m", "--m", default="", help="最低级别")
    ap.add_argument("-n", "--lines", type=int, default=200, help="最多几行（只在 --src journal 时有用）")
    ap.add_argument("--out", default="", help="写到文件（不给就打到 stdout）")
    ap.add_argument("--json", action="store_true", help="stdout 只出一个 JSON 对象")
    ap.add_argument("--user", default=os.environ.get("WS_USER", ""))
    ap.add_argument("--passwd", dest="pw", default=os.environ.get("WS_PASS", ""))
    a = ap.parse_args()

    env = from_env_file(ENVF)
    host = a.host or env.get("STATIC_IP", "")
    a.user = a.user or env.get("USER_NAME", "k")
    a.pw = a.pw or env.get("USER_PASSWORD", "")
    if not host:
        print("❌ 不知道板子地址：给一个位置参数，或写 cache/provision.env", file=sys.stderr)
        return 2
    if a.src == "syslog" and not a.pw:
        print("❌ 没有凭据（cache/provision.env 里的 USER_PASSWORD）—— webd 是 Basic 认证", file=sys.stderr)
        return 2
    # ⚠️ 级别名**先查**（用法错 = 2）—— 别等 ssh 跑完才报，那时会被当成"板子的问题"（🧪 第一版就是这样）
    if a.m and a.m.lower() not in LEVEL_ALIAS:
        print(f"❌ 不认识的级别：{a.m}（认这些：{' '.join(sorted(set(LEVEL_ALIAS)))}）", file=sys.stderr)
        return 2

    if a.src == "journal":
        try:
            lines = fetch_journal(host, a.user, a.u, a.m, a.lines)
        except Exception as e:  # noqa: BLE001
            print(f"⚠️ 拿不到：{type(e).__name__}: {e}（板子在网吗？能 ssh 吗？）", file=sys.stderr)
            return 3
    else:
        try:
            lines = fetch(host, a.port, a.user, a.pw, a.u, a.m)
        except urllib.error.HTTPError as e:
            # 401 = webd 在，但凭据不对（⚠️ 和"板子不在"是两件事，分开说）
            print(f"⚠️ 拿不到：HTTP {e.code}"
                  + ("（401 = webd 在，但凭据不对）" if e.code == 401 else ""), file=sys.stderr)
            return 3
        except Exception as e:  # noqa: BLE001
            print(f"⚠️ 拿不到：{type(e).__name__}: {e}（板子在网吗？）", file=sys.stderr)
            return 3

    # ⭐⭐ **0 行 + 指定了模块** ⇒ 主动说清"为什么"，别让它看着像"没有错误"
    #    ⚠️ 这个提示第一版写错过（说"syslog 里没有我们的服务"）—— 那是**读不到被当成 0**，
    #       见 [D-029 → D-031]。**真实原因是这两个**（都在源那一侧，不是"没记"）：
    if not lines and a.src == "syslog" and a.u:
        print(f"⚠️ 0 行 —— 但**别当成「{a.u} 没有问题」**。两个原因："
              f"① 这个源只 tail **最后 200 行**，而那段窗口被 systemd/ssh/sudo 占满 "
              f"（🧪 我们的服务一条都排不进去）；"
              f"② 这里的 tag 是**程序名**（比如 `audiod.sh`），不是单元名 ⇒ 对不上。"
              f"想看它的话：`--src journal -u {a.u}`（⭐ 那边能在**源头**按单元过滤）", file=sys.stderr)

    if a.out:
        with open(a.out, "w", encoding="utf-8") as f:
            f.write("\n".join(lines) + ("\n" if lines else ""))
        print(f"  → {a.out}（{len(lines)} 行）", file=sys.stderr)

    if a.json:
        obj = {"host": host, "src": a.src, "unit": a.u or None, "level": a.m or None,
               "count": len(lines), "lines": lines}
        if a.out:
            obj["file"] = a.out
        print(json.dumps(obj, ensure_ascii=False))
    else:
        for l in lines:
            print(l)
    return 0


if __name__ == "__main__":
    sys.exit(main())
