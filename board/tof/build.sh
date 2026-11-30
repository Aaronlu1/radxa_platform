#!/bin/sh
# 编并跑 ToF demo（VL53L5CX）
#
# ── 用法 ────────────────────────────────────────────────────────
#   sh board/tof/build.sh <板子IP> [用户名]
#
# ── 关于源码 —— ⚠️ 我们【不 vendor】那 552 KB ──────────────────
#   ST 的 Ultra Lite Driver 和那个 552 KB 的固件数组，都在【本地参考仓】里：
#       ~/microduck/tof/vendor/
#   本脚本编译时把它们临时送上去，**不复制进我们的仓库**。
#   → 好处：我们仓库干净（少 600 KB 的第三方代码 + 许可声明负担）
#   → 代价：这台机器上得有那个参考仓
#   （它俩都是 BSD-3-Clause，真要 vendor 进来也可以，只是没必要。）
#
# ── 前提 ────────────────────────────────────────────────────────
#   ⚠️ i2c3 必须已经换到 M0 引脚（rk3566-aic3104 overlay 顺带做了这件事），
#      否则传感器根本不在 `0x29` 上。用 board/tof/probe-tof.c 先确认。

set -eu

IP="${1:-}"
USER="${2:-k}"
REF="${REF:-$HOME/microduck/tof/vendor}"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }

echo "==> 1/5  从本地参考仓取第三方源码（不 vendor 进我们仓库）"
[ -d "$REF/vl53l5cx" ] || { echo "❌ 缺 $REF/vl53l5cx（参考仓不在？）" >&2; exit 2; }
for f in platform.c; do
    cp "$REF/$f" "$STAGE/" && printf '    %-26s ← %s\n' "$f" "$REF/$f"
done
for f in vl53l5cx_api.c vl53l5cx_api.h vl53l5cx_buffers.h platform.h shim.c; do
    cp "$REF/vl53l5cx/$f" "$STAGE/" && printf '    %-26s ← %s\n' "$f" "$REF/vl53l5cx/$f"
done
cp "$(dirname "$0")/demo.c" "$STAGE/"
printf '    %-26s ← %s\n' "demo.c" "$(dirname "$0")/demo.c"

echo
echo "==> 2/5  送上去"
ssh -o BatchMode=yes "$USER@$IP" "rm -rf /tmp/tofbuild && mkdir -p /tmp/tofbuild"
scp -q -o BatchMode=yes "$STAGE"/* "$USER@$IP:/tmp/tofbuild/"

echo
echo "==> 3/5  在板上编（板上自带 gcc）"
ssh -o BatchMode=yes "$USER@$IP" "bash -s" <<'REMOTE'
set -e
cd /tmp/tofbuild
# -DTOF_PLATFORM：platform.c 里 `typedef TOF_PLATFORM Platform;` 要这个名字。
#   参考实现按世代加 vl5_/vl8_ 前缀重命名那六个钩子，是为了两代共存一个二进制；
#   我们只要一代，就不用重命名。
gcc -O2 -I. -DTOF_PLATFORM=VL53L5CX_Platform \
    vl53l5cx_api.c platform.c shim.c demo.c \
    -o vl53l5cx-demo 2>&1 | grep -vE "^$" | head -20
ls -la vl53l5cx-demo 2>/dev/null && echo "    ✅ 编好了"
REMOTE

echo
echo "==> 4/5  ⭐ 跑（要 sudo —— /dev/i2c-* 是 root:i2c 0660）"
ssh -o BatchMode=yes "$USER@$IP" "sudo /tmp/tofbuild/vl53l5cx-demo /dev/i2c-3 0x29" || true

echo
echo "==> 5/5  完"
echo "    ⭐ 怎么读结果：矩阵里【有效格】的数字应该随距离变 ——"
echo "       手在传感器前面移动，最近/平均那两行应该跟着动。"
echo "       全是 '.' 或 '一个有效格都没有' → 没出数据。"
