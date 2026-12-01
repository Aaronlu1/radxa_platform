#!/bin/bash
# 因果实验：录一段，把【电平随时间】打出来 —— 用来确认"搓这颗 mic，是不是这一路在跳"
#
#   ssh k@<板子> "bash -s -- Mic3R 12" < board/audio/probe-tap.sh
#   用法：probe-tap.sh <codec 输入脚> [秒数]
#
# ── 为什么要这么测（而不是"量本底"）──────────────────────────────
#   🧪 2026-12-01 试过"逐个输入量本底"，结论是**不可靠**：
#     · 读数不可重复（同一路两次相差 20 dB）
#     · 好几个脚直流偏置顶在轨上（-32700 / +26000）
#     · ⚠️ **悬空的高阻输入反而更"响"**（拾噪/自激），静音的也可能是没接
#   → ⭐ **"有信号"和"接着 mic"不是一回事。** 要分清只有一招：
#     **让一个已知的动作发生在一个已知的时刻**，看哪一路在**那一刻**跳。
#     这就是本项目一直在用的那类判据（有因果，不是"看着像"）。
#
# ── 怎么用 ──────────────────────────────────────────────────────
#   1) 先跟操作的人说好：跑起来之后，**在第 3~7 秒搓【板载那颗】**（或指定的那颗）
#   2) 跑本脚本，看那张条形图 —— **哪一段跳起来，就是哪一段的时间窗**
#   3) 换一路（换 <输入脚>）再跑一次，搓**另一颗**，对照
#   ⚠️ 一定要"指定一颗 + 指定时间窗" —— 同时搓两颗就分不出来了。
#
# ── 坑 ──────────────────────────────────────────────────────────
#   · 要独占录音设备 → 先停 audiod（trap 拉回来）
#   · ⚠️ bash 函数里循环变量要 `local`（不然冲掉外层的，见 probe-inputs.sh）
#   · ⚠️ 别用 od+awk 拆声道（我自己那套读出来差 7 倍）；板上有 python3 就用它

set -u
CARD="${AUDIO_CARD:-aic3104}"
INPUT="${1:-Mic3R}"
SECS="${2:-12}"

SOURCES="Mic3R Mic3L Line1R Line1L Line2R"
command -v python3 >/dev/null || { echo "❌ 要 python3" >&2; exit 2; }

echo "== 输入脚：$INPUT · 录 ${SECS} 秒 =="
echo "   ⚠️ 现在开始就要【搓指定的那颗 mic】了（建议第 3~7 秒）"

sudo systemctl stop audiod
trap 'sudo systemctl start audiod' EXIT
sleep 1

for s in $SOURCES; do
    amixer -c "$CARD" sset "Right PGA Mixer $s" off >/dev/null 2>&1
done
amixer -c "$CARD" sset "Right PGA Mixer $INPUT" on >/dev/null 2>&1 \
    || { echo "❌ 没有 'Right PGA Mixer $INPUT' 这个控件" >&2; exit 2; }

arecord -D "plughw:$CARD" -f S16_LE -r 16000 -c 2 -d "$SECS" /tmp/tap.wav >/dev/null 2>&1 \
    || { echo "❌ 录音失败" >&2; exit 2; }

# 恢复我们实际在用的那一路
for s in $SOURCES; do
    amixer -c "$CARD" sset "Right PGA Mixer $s" off >/dev/null 2>&1
done
amixer -c "$CARD" sset 'Right PGA Mixer Mic3R' on >/dev/null 2>&1

python3 - "$INPUT" "$SECS" <<'PY'
import sys, wave, struct, math
inp, secs = sys.argv[1], float(sys.argv[2])
w = wave.open("/tmp/tap.wav", "rb")
rate = w.getframerate()
d = w.readframes(w.getnframes())
v = struct.unpack("<%dh" % (len(d) // 2), d)
R = [float(x) for x in v[1::2]]          # 右声道（mic 那边）
step = rate // 4                          # 每 0.25 秒一格
print()
print("  时间(秒)  电平           0 ............................................ 32768")
peak = 1
buckets = []
for i in range(0, len(R) - step + 1, step):
    seg = R[i:i + step]
    m = sum(seg) / len(seg)
    rms = math.sqrt(sum((x - m) ** 2 for x in seg) / len(seg))
    buckets.append(rms)
    peak = max(peak, rms)
for n, rms in enumerate(buckets):
    bar = int(rms / peak * 44) if peak else 0
    print("  %6.2f    %8.0f     %s" % (n * 0.25, rms, "#" * bar))
print()
print("  ⭐ 哪一段跳起来 = 那段时间里那次动作，确实进了【%s】这一路。" % inp)
print("     如果全程平（没有一段明显高）→ 这颗 mic 不在这一路上。")
PY
