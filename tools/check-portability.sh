#!/bin/sh
# 可移植性体检：扫【可移植那一半】的代码，看有没有写死的"平台事实"
#
#   sh tools/check-portability.sh
#
# ── 为什么要它 ──────────────────────────────────────────────────
#   目标：**代码本身不绑硬件** —— 万一要换平台，希望只改少数几处。
#   判据：代码里的设备名/芯片名，**只能以"可覆盖的默认值"出现**
#         （`FOO="${BAR:-默认}"` 或参数），不能是写死的字面量。
#   ⚠️ 这个脚本**只列出来给人看**，不断言（"是不是可覆盖"要人判断）——
#      但它会把"要审的地方"一次列全，换平台时照着过一遍就行。
#
# ⚠️ 平台特有的东西**本来就该写死**，别把它们算进来：
#   board/overlays/（设备树）· board/{tlv320aic3x,bmi088}/（内核模块）·
#   board/machine.conf（这台机器有什么）· docs/ · 注释
#   所以下面 TARGETS 只列"可移植那一半"。

set -u
cd "$(dirname "$0")/.."

TARGETS="services/webd/src services/servoprobe/src services/robotd/src board/camd board/audio board/tof"
# 平台专有名词（换平台这些全都要重新量）
TOKENS="rk3566 rk3568 rockchip aic3104 imx219 bmi088 bmg160 rk817 fusb302
        /dev/ttyS2 /dev/i2c-3 /dev/i2c-4 /dev/video0 /dev/dsp /dev/snd/pcmC1D0c
        ttyS2 i2c-3 plughw:aic3104"

echo "== 可移植性体检：$TARGETS =="
echo "   （找的是【写死的平台事实】—— 以可覆盖默认值出现的会标 ✓）"
echo
hits=0
for tok in $TOKENS; do
    # shellcheck disable=SC2086
    out=$(grep -rn -- "$tok" $TARGETS 2>/dev/null | grep -v "Binary file")
    [ -z "$out" ] && continue
    printf '  %s\n' "$tok"
    echo "$out" | while IFS= read -r line; do
        case "$line" in
            # ⭐ "可覆盖的默认值"有三种写法，都算合格：
            #   shell: `${VAR:-默认}` · `"${VAR}"`     Rust: `env_str("K", "默认")` / `env_num(…)`
            #   ⚠️ 少了 Rust 那两种的话，`env_str("ROBOTD_DEV", "/dev/ttyS2")` 会被误报成
            #      "写死的字面量" —— 而**喊狼来了的体检器会被无视**（这比不检查更糟）。
            *':-'"$tok"*|*'="${'*"$tok"*'}"'*|*'env_str('*"$tok"*|*'env_num('*"$tok"*) \
                mark="  ✓ 可覆盖的默认值" ;;
            # ⚠️ Rust 的注释是 `//` —— 只认 `#` 的话，`//! … /dev/ttyS2 …` 也会被算成写死的
            *'#'*|*'//'*)                       mark="  · 注释（不算）" ;;
            *)                                  mark="  ⚠️ 写死的字面量 —— 换平台要改" ;;
        esac
        printf '    %s%s\n' "$line" "$mark"
    done
    hits=$((hits + 1))
done

echo
echo "== 平台特有的地方（换平台必须重做，这里不列）=="
echo "   board/overlays/ · board/tlv320aic3x/ · board/bmi088/ · board/machine.conf"
echo
echo "⭐ 换平台时的做法：把上面 ⚠️ 的每一处，改成从 machine.conf / 环境变量传进来。"
