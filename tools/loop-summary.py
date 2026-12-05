#!/usr/bin/env python3
"""loop-summary —— 把**这一圈闭环**的证据收成一份 `summary.json`（给下一个窗口的 AI / CI 看）

    python3 tools/loop-summary.py <证据目录> <场景> <判据文件> <这一圈的退出码>

⭐ 它回答一个问题：**"上一圈验过什么、过没过、证据在哪"** —— 一句话，不用去翻日志。
   于是下一个会话的 AI（或明天的你）**不用从给人看的输出里抠结论**。

产出（都在证据目录里）：
  · `<证据目录>/summary.json`  —— 这一圈的汇总（各步退出码 + 各步的 JSON）
  · `cache/loop/history.jsonl` —— ⭐ **追加**一行（一轮一行）⇒ `tail -1` 就是上一圈
  · 顺带打印一行给人看的话（⛔ 不是给机器读的那个）

⚠️ 各步的 JSON 是 **`--json` 那几个出口**吐的；没有 `--json` 的步（如 `make check`）
   只有 `.txt` + `.rc` —— ⭐ 这份汇总**如实照抄**，⛔ 不假装它也是机器读的。
"""

import json
import os
import re
import subprocess
import sys
import time


def git(*a):
    try:
        return subprocess.run(["git"] + list(a), capture_output=True, text=True,
                              timeout=10).stdout.strip()
    except Exception:  # noqa: BLE001
        return ""


def main():
    if len(sys.argv) < 5:
        print(__doc__.split("产出")[0].strip(), file=sys.stderr)
        return 2
    evid, scen, spec, rc = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
    evid = evid.rstrip("/")

    steps = []
    for fn in sorted(os.listdir(evid)):
        m = re.match(r"^(\d\d)-(.+)\.(json|txt)$", fn)
        if not m:
            continue
        num, slug, ext = m.group(1), m.group(2), m.group(3)
        path = os.path.join(evid, fn)
        rcfile = os.path.join(evid, f"{num}-{slug}.rc")
        sr = int(open(rcfile).read().strip()) if os.path.exists(rcfile) else None
        step = {"n": int(num), "name": slug, "rc": sr, "out": fn}
        if ext == "json":
            try:
                with open(path, encoding="utf-8") as f:
                    step["json"] = json.load(f)
            except Exception as e:  # noqa: BLE001
                # ⚠️ 说好是 JSON 却读不出来 —— 如实记，别吞掉（那正是"抠错了不报错"那一类）
                step["json_error"] = f"{type(e).__name__}: {e}"
        steps.append(step)

    # 各服务的日志行数（`log-<服务>.txt`）
    logs = {}
    for fn in sorted(os.listdir(evid)):
        m = re.match(r"^log-(.+)\.txt$", fn)
        if m:
            with open(os.path.join(evid, fn), encoding="utf-8", errors="replace") as f:
                logs[m.group(1)] = sum(1 for _ in f)

    dirty = "yes" if git("status", "--porcelain") else "no"
    summary = {
        "ts": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "scenario": scen,
        "spec": spec,
        "ok": rc == 0,
        "rc": rc,
        "commit": git("rev-parse", "--short", "HEAD"),
        "dirty": dirty,
        "steps": steps,
        "logs": logs,
        "dir": evid,
    }
    with open(os.path.join(evid, "summary.json"), "w", encoding="utf-8") as f:
        json.dump(summary, f, ensure_ascii=False, indent=2)

    # ⭐ 追加式历史：一轮一行 ⇒ `tail -1 cache/loop/history.jsonl` 就是上一圈
    os.makedirs("cache/loop", exist_ok=True)
    with open("cache/loop/history.jsonl", "a", encoding="utf-8") as f:
        f.write(json.dumps(summary, ensure_ascii=False) + "\n")

    bad = [s["name"] for s in steps if s["rc"] not in (0, None)]
    print(f"  📁 {evid}/summary.json（{len(steps)} 步"
          + (f"，挂的：{' '.join(bad)}" if bad else "，全过")
          + ("·⚠️ 工作区是脏的" if dirty == "yes" else "") + "）", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
