#!/bin/sh
# tools/verify.sh —— `make verify` 的宿主侧入口（两段判据**都在板上跑**）
#
#   sh tools/verify.sh [--json] [板子IP]
#
# ⭐ 两段：
#     ① `tools/verify-card.sh`  —— 这张卡：版本戳 · 服务 · 设备所有权 · 数据在不在动
#     ② `tools/verify-board.sh` —— 硬件事实：CPU / I2C / 设备节点 / 加速器（附录 B.2）
#
# ⚠️⚠️ **必须 `ssh … 'bash -s' <`**（两个脚本都是【在板上跑】的，⛔ 不是在这台机器上）。
#     🧪 这里原来写的是 `sh tools/verify-board.sh $$IP`（**本地跑**）→ 它验的是
#        **宿主机（WSL）**：`sshd`、监听端口、`/etc/os-release` 全是宿主机的。
#        ⚠️ 而它**看起来很像回事**（Linux 输出都差不多）→ 你会以为"板子都对"。
#        这就是这一路反复撞的那种**假象**：**验的东西不对，比没验更糟。**
#
# ⭐ `--json`：**stdout 只出一个 JSON 对象**，人看的那份整体走 stderr。
#    ⛔ 为什么要：AI/CI 从"给人看的字里行间"抠结论，**抠错了不报错** ——
#       和"判据撒谎"同一类（见 docs/闭环流程-方案.md 第三节）。
#
# ⚠️ 2026-12-05 顺带纠掉一处**判据撒谎**：原来 `make verify` 的退出码**只看卡那一半**，
#    `verify-board.sh` 的退出码**被丢掉了** ⇒ 硬件那半挂了它照样报成功。
#    ⇒ 现在两半都算（`ok` 和退出码都含它）—— 见 [10-决策日志 D-027](../cmemory/10-决策日志.md)。

set -u
cd "$(dirname "$0")/.." || exit 2

JSON=""; IP="${BOARD:-}"
for a in "$@"; do
    case "$a" in
        --json) JSON=1 ;;
        -*)     echo "用法：sh tools/verify.sh [--json] [板子IP]（不认识的选项：$a）" >&2; exit 2 ;;
        *)      IP="$a" ;;
    esac
done

ENVF=cache/provision.env
U=k
if [ -f "$ENVF" ]; then
    # shellcheck disable=SC1090
    _ip=$(. "$ENVF" >/dev/null 2>&1; printf '%s' "${STATIC_IP:-}")
    _u=$(. "$ENVF" >/dev/null 2>&1; printf '%s' "${USER_NAME:-k}")
    [ -n "$IP" ] || IP="$_ip"
    U="${_u:-k}"
fi
[ -n "$IP" ] || { echo "❌ 不知道板子地址：给 BOARD=<ip>，或写 $ENVF" >&2; exit 2; }

SSH="ssh -o BatchMode=yes -o ConnectTimeout=6 $U@$IP"

# ⭐ `--json` 的做法：先把现在的 stdout 存到 **fd3**，再把 stdout 指到 stderr
#    ⇒ 下面所有 echo/printf 都**自动**进 stderr（不用一句句去改），JSON 走 fd3 ✓
if [ -n "$JSON" ]; then exec 3>&1 1>&2; fi

echo "== ⭐ 送到【板上】跑（$U@$IP）—— 不是在这台机器上 =="
rc_card=0; rc_board=0; OUT_CARD=""; OUT_BOARD=""
if [ -n "$JSON" ]; then
    # ⚠️ 得**先抓下来**，才能把末尾那行机器读的挑出来（人看的那份照样打出去）
    OUT_CARD="$($SSH 'RS_JSON=1 bash -s' < tools/verify-card.sh 2>&1)" || rc_card=$?
    printf '%s\n' "$OUT_CARD" | grep -v '^##RS-JSON##' || true
    echo
    OUT_BOARD="$($SSH 'bash -s' < tools/verify-board.sh 2>&1)" || rc_board=$?
    printf '%s\n' "$OUT_BOARD" || true
else
    $SSH 'bash -s' < tools/verify-card.sh || rc_card=$?
    echo
    $SSH 'bash -s' < tools/verify-board.sh || rc_board=$?
fi

RC=0
{ [ "$rc_card" = 0 ] && [ "$rc_board" = 0 ]; } || RC=1

if [ -n "$JSON" ]; then
    JL="$(printf '%s\n' "$OUT_CARD" | sed -n 's/^##RS-JSON##//p' | tail -1)"
    # ⚠️ 抠不到就**如实报假**（⛔ 不假装通过）—— 同"没测 ≠ 通过"那条
    [ -n "$JL" ] || JL='{"ok":false,"card":{},"verdicts":[],"error":"卡上那半没吐出机器读的那行（脚本被中断了？）"}'
    printf '%s' "$JL" | python3 -c '
import json, sys
d = json.loads(sys.stdin.read())
rc = int(sys.argv[1])
# ⚠️ 硬件那半（B.2）**还是文本**，没进 verdicts —— 这儿如实标出来，别假装它有
d["hw"] = {"ok": rc == 0, "rc": rc,
           "note": "verify-board.sh（硬件事实 B.2）—— 它的判据还没做成机器读的"}
d["ok"] = bool(d.get("ok")) and rc == 0
print(json.dumps(d, ensure_ascii=False))
' "$rc_board" >&3
fi

exit "$RC"
