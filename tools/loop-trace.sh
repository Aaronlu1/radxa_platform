#!/bin/sh
# loop-trace.sh —— 闭环里**第 ⑥ 步**（时序判据）：录一段 → 取回 → 解成 VCD → **按判据断言**
#
#   sh tools/loop-trace.sh <场景> <判据文件> [录制秒数]
#
# ⚠️ 它把**三段**串成**一条命令**：
#     `trace-pull.py`（取回字流）→ `trace-dump`（解 + 断言）→ 退出码
#   ⭐ 退出码就是**判据**的退出码（0 全过 · 1 有判据不过 · 2/3 用法/解析错）

set -u
cd "$(dirname "$0")/.." || exit 2
S=$1
SPEC=$2
SECS=${3:-5}
. cache/provision.env 2>/dev/null || { echo "❌ 读不到 cache/provision.env（板子地址在里面）" >&2; exit 2; }

OUT="/tmp/loop-$S-$(date +%H%M%S)"
mkdir -p /tmp/loop-out

echo "  板子 $STATIC_IP · 录 ${SECS} 秒 · 判据 $SPEC"

# ── ① 取回字流（走 WS；⚠️ 凭据从 provision.env 来，⛔ 不进版本库）──
WS_USER="$USER_NAME" WS_PASS="$USER_PASSWORD" \
python3 tools/trace-pull.py "$STATIC_IP" --timeout $((SECS * 1000)) \
    --out "$OUT.words" || { echo "❌ 取回失败" >&2; exit 1; }

# ── ② 解 + 断言（⭐ 同一份 core::trace / core::check）──────────────
cargo run -q -p robot-core --example trace-dump -- "$OUT.words" "$OUT.vcd" "$SPEC"
rc=$?
echo
if [ "$rc" = 0 ]; then
    echo "  ✅ 时序判据全过 · 波形 $OUT.vcd"
else
    echo "  ❌ 时序判据没过（退出码 $rc）· 波形照样留着：$OUT.vcd"
fi
exit "$rc"
