#!/bin/sh
# loop-trace.sh —— 闭环里**第 ⑥ 步**（时序判据）：录一段 → 取回 → 解成 VCD → **按判据断言**
#
#   sh tools/loop-trace.sh <场景> <判据文件> [录制秒数] [输出目录]
#
# ⚠️ 它把**三段**串成**一条命令**：
#     `trace-pull.py`（取回字流）→ `trace-dump`（解 + 断言）→ 退出码
#   ⭐ 退出码就是**判据**的退出码（0 全过 · 1 有判据不过 · 2/3 用法/解析错）
#   ⭐ 第 4 个参数给个目录 ⇒ 字流和波形**直接落那儿**（闭环用它把证据收到一处）

set -u
cd "$(dirname "$0")/.." || exit 2
S=$1
SPEC=$2
SECS=${3:-5}
OUTDIR=${4:-/tmp}

# ⭐ `--json`（或 `JSON=1`）：**stdout 只留一个 JSON 对象**，人看的那份整体走 stderr
JSON="${JSON:-}"
if [ -n "$JSON" ]; then exec 3>&1 1>&2; fi

. cache/provision.env 2>/dev/null || { echo "❌ 读不到 cache/provision.env（板子地址在里面）" >&2; exit 2; }

# ⚠️ 落盘位置（闭环会给一个证据目录）—— `mkdir` 放在写文件之前
OUT="$OUTDIR/trace-$S-$(date +%H%M%S)"
mkdir -p "$OUTDIR"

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

# ⭐ `--json`：一个对象，就这一行（⚠️ 退出码**照样**是判据的退出码 —— 两个出口不打架）
if [ -n "$JSON" ]; then
    python3 - "$rc" "$SPEC" "$OUT.words" "$OUT.vcd" "$SECS" >&3 <<'PY'
import json, sys
(rc, spec, words, vcd, secs) = sys.argv[1:6]
print(json.dumps({
    "ok": rc == "0", "rc": int(rc), "spec": spec,
    "words": words, "vcd": vcd, "seconds": int(secs),
    # ⚠️ 逐条判据的结果**还在人看的那份里**（trace-dump 印的）——
    #    这里如实标出来，别假装它是机器读的（同 verify 那边 hw 的处理）
    "note": "逐条判据的明细在 stderr 那份输出里（core::check 还没出 --json）",
}, ensure_ascii=False))
PY
fi
exit "$rc"
