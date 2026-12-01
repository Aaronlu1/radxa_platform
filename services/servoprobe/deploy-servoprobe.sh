#!/bin/sh
# 装 servoprobe（总线调试 CLI）
#
# 用法：  sh services/servoprobe/deploy-servoprobe.sh <板子IP> [用户名]
#
# ⭐ **为什么它需要一个自己的脚本**：以前它没有 —— 它是**搭 `busd` 的车**装的
#    （`deploy-busd.sh` 里顺手 scp 了两个二进制）。2026-12-01 `busd` 退役，
#    而接手的 `robotd` **不需要它**（直接调 `robot-device`）→
#    ⚠️ 它就**没有部署路径了**，只剩"重刷整张卡"。
#    可它是**人在板上敲的调试工具**，必须能单独更新。
#
# ⚠️ 部署前先停 `robotd`：它**常年占着** `/dev/ttyS2` 那把锁 ——
#    不停的话，你在板上敲任何 servoprobe 命令都会被打回（那是**设计**，不是坏）。

set -eu
IP="${1:-}"
USER="${2:-k}"
HERE="$(cd "$(dirname "$0")" && pwd)"
# ⚠️ workspace 之后产物在【仓库根】的 target/ 下（各成员不再有自己的 target/）
BIN="$HERE/../../target/aarch64-unknown-linux-gnu/release/servoprobe"

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }
[ -f "$BIN" ] || {
    echo "❌ 缺 servoprobe 的 aarch64 产物：$BIN" >&2
    echo "   先：在仓库根跑 make build" >&2
    exit 2
}

echo "==> 送上去并装"
scp -q -o BatchMode=yes "$BIN" "$USER@$IP:/tmp/servoprobe"
ssh -o BatchMode=yes "$USER@$IP" 'bash -s' <<'REMOTE'
set -e
sudo install -m 755 /tmp/servoprobe /usr/local/bin/servoprobe
rm -f /tmp/servoprobe
echo "    装好了：$(ls -l /usr/local/bin/servoprobe | awk '{print $5" 字节  "$6" "$7" "$8}')"

echo
echo "     --- ⭐ 现在谁占着 /dev/ttyS2 ---"
sudo fuser -v /dev/ttyS2 2>&1 | sed 's/^/     /' || true
echo "     ⚠️ 上面有 robotd 的话，直接敲 servoprobe 会被【明确拒绝】（那是设计）——"
echo "        要手工测就先： sudo systemctl stop robotd，测完 sudo systemctl start robotd"
REMOTE

echo
echo "==> 完"
