#!/bin/sh
# 装 Rockchip 的 NPU 用户态运行时 librknnrt.so
#
# ── 为什么 NPU 要"两半" ─────────────────────────────────────────
#   RK3566 那颗 0.8 TOPS 的 NPU，要用起来需要两样东西，而且【来自两个地方】：
#     ① **内核驱动** —— 在 vendor 内核里，要么有要么没有（我们已经有，且已 enable 节点）
#     ② **用户态运行时 librknnrt.so** —— 厂商二进制，**不在任何 Debian 源里**
#   这个脚本装 ②，并报告 ① 的状态。
#
# ── 源码从哪来 ──────────────────────────────────────────────────
#   Rockchip 把它发在 **rknn-toolkit2** 仓里，不是一个包：
#       https://github.com/airockchip/rknn-toolkit2
#       rknpu2/runtime/Linux/librknn_api/aarch64/librknnrt.so
#   我们【钉一个 tag】直接下这一个文件 —— 不在机器人上留一个第三方 apt 源。
#   （做法参考 ~/microduck/scripts/setup-npu.sh，它们钉的是同一个 tag。）
#
# ── ⚠️ 版本必须不比做模型的 toolkit 旧 ──────────────────────────
#   运行时比模型旧的话，`rknn_init` 会返回一个数字、**没有任何解释**。
#   所以换模型时留意它是哪个 toolkit 版本转出来的。
#
# ── 两道校验（都来自参考实现，很值得留着）──────────────────────
#   1. **验是不是 ELF** —— 防"代理/网关返回了一个错误页"
#   2. **验大小 > 1 MB** —— 截断的下载会在【第一次推理时 segfault】，
#      而不是在下的时候报错。这类错误最难查，所以在装上之前先挡住。
#
# 用法：  sudo sh install-librknnrt.sh [--runtime vX.Y.Z] [--from-file /path/to/librknnrt.so]
#
# ── ⚠️ 板上【直连 raw.githubusercontent.com 不通】────────────────
#   实测（2026-11-30）：板子能上 Debian 源（apt 装过 i2c-tools），
#   但 raw.githubusercontent.com 直连超时。所以默认的下载路径**多半会失败**。
#   ⭐ 更稳的路子：**在宿主机下好**（那边有代理），再
#       scp 到板上 → sudo sh install-librknnrt.sh --from-file /tmp/librknnrt.so
#
#   ⚠️ 而且 curl 【必须带 --max-time】—— 第一版没带，直连不通时它
#      永久挂住（一个 setup 脚本挂死比它失败还糟）。

set -eu

RUNTIME="v2.3.2"
FROM_FILE=""
LIB=/usr/lib/librknnrt.so
STAMP=/usr/lib/librknnrt.version

say()  { printf '==> %s\n' "$*"; }
warn() { printf '⚠️  %s\n' "$*" >&2; }
die()  { printf '❌ %s\n' "$*" >&2; exit 1; }

while [ $# -gt 0 ]; do
    case "$1" in
        --runtime)   RUNTIME="${2:?--runtime 要一个 tag}"; shift 2 ;;
        --from-file) FROM_FILE="${2:?--from-file 要一个路径}"; shift 2 ;;
        *) die "不认得的参数：$1" ;;
    esac
done

[ "$(id -u)" = 0 ] || die "要 root：sudo sh $0"

# ── ① 先看内核驱动在不在 ────────────────────────────────────────
say "先看内核那一半"
DRIVER=""
[ -r /sys/kernel/debug/rknpu/version ] && DRIVER=$(cat /sys/kernel/debug/rknpu/version 2>/dev/null || true)
[ -z "$DRIVER" ] && [ -r /proc/rknpu/version ] && DRIVER=$(cat /proc/rknpu/version 2>/dev/null || true)
[ -z "$DRIVER" ] && DRIVER=$(dmesg 2>/dev/null | sed -n 's/.*rknpu \([0-9.]*\).*/\1/p' | tail -1)

NODE=""
[ -r /proc/device-tree/npu@fde40000/status ] && NODE=$(tr -d '\0' < /proc/device-tree/npu@fde40000/status)

printf '    驱动      : %s\n' "${DRIVER:-（没找到）}"
printf '    设备树节点: %s\n' "${NODE:-（没有）}"
if [ -z "$DRIVER" ]; then
    warn "没看到 NPU 驱动 —— 用户态运行时装了也用不了。
  · 设备树节点是 disabled？→ 需要 rk3566-npu-enable overlay（我们已经加进镜像）
  · 用了 mainline 内核？→ 它压根没有 rknpu 驱动"
fi

# ── ② 装运行时 ──────────────────────────────────────────────────
URL="https://raw.githubusercontent.com/airockchip/rknn-toolkit2/${RUNTIME}/rknpu2/runtime/Linux/librknn_api/aarch64/librknnrt.so"
installed=""
[ -r "$STAMP" ] && installed=$(cat "$STAMP")

if [ -f "$LIB" ] && [ "$installed" = "$RUNTIME" ]; then
    say "librknnrt.so ${RUNTIME} 已经装过了"
else
    tmp=$(mktemp /tmp/librknnrt.XXXXXX)
    if [ -n "$FROM_FILE" ]; then
        say "从本地文件装：$FROM_FILE"
        [ -f "$FROM_FILE" ] || die "找不到 $FROM_FILE"
        cp "$FROM_FILE" "$tmp"
    else
        say "下载 librknnrt.so ${RUNTIME}（⚠️ 板上直连 github 通常不通，见文件头）"
        curl -fsSL --max-time 120 -o "$tmp" "$URL" || die "下不下来：$URL
  检查 tag 存不存在、以及这台板子通不通外网。
  ⭐ 更稳：在宿主机下好再 --from-file 送过来。"
    fi

    # 校验 1：是不是 ELF
    case "$(head -c 4 "$tmp" | od -An -tx1 | tr -d ' \n')" in
        7f454c46) ;;
        *) rm -f "$tmp"; die "下回来的不是 ELF —— 多半是代理返回的错误页" ;;
    esac
    # 校验 2：大小
    size=$(wc -c < "$tmp")
    [ "$size" -gt 1000000 ] || { rm -f "$tmp"; die "只有 ${size} 字节，太小了（截断的下载会 segfault）"; }

    install -m 644 "$tmp" "$LIB"
    rm -f "$tmp"
    printf '%s\n' "$RUNTIME" > "$STAMP"
    ldconfig
    say "装好了：${LIB}（${size} 字节）"
fi

# ── ③ 报告 ──────────────────────────────────────────────────────
say "完"
printf '\n'
printf '    运行时 %s (%s)\n' "$LIB" "$RUNTIME"
printf '    驱动   %s\n' "${DRIVER:-没找到}"
printf '\n    ⭐ 拿一个真模型试才知道通没通，见 board/npu/rknn-test.c\n'
