#!/bin/bash
# 逐个 codec 输入录一段，看**哪个脚上真的接着 mic**（在【板上】跑）
#
#   ssh k@<板子> 'bash -s' < board/audio/probe-inputs.sh
#
# ── 为什么需要它 ────────────────────────────────────────────────
#   HAT 上有 **3 个 mic**（2 个咪头 + 1 个板载），但 codec（TLV320AIC3104）
#   有好几个**输入脚**：Mic3L/Mic3R（带偏置的 mic 输入）+ Line1L/R、Line2L/R（line 级）。
#   ⚠️ **"有几个 mic"和"codec 有几个输入脚"是两件事。**
#
# ── ⚠️ 判据：**音量分不出"接着 mic"和"输入悬空"**（这是我一开始想反的）
#   🧪 2026-12-01 实测（这块 HAT）：
#     · Mic3R   → -29 dBFS   ← ★ 我们实际在用的那颗，真实房间本底
#     · Line2R  → -29 dBFS    ← 读数接近，但相关测试说**不是同一路信号**
#     · Mic3L   → -0.0 dBFS   ⚠️ **满量程**（去直流后还是满幅 → 不是 DC，是晃/自激）
#     · Line1L/R→ -1.8 dBFS   ⚠️ 接近满量程
#     · Line2L  → 静音
#   ⭐ **悬空的高阻输入反而"更响"**（拾噪 / 自激），而没接的也可能就是静音。
#      → 所以本脚本给的是**三类判读**，不是"有没有接"的结论：
#        静音 / 真实本底（像 mic）/ 满量程（悬空或自激）。
#      → 要真正分清"哪颗 physical mic 在哪个脚上"，只能做**因果实验**：
#        搓其中一颗，看哪一路跳（见文件尾）。
#
# ── 两个坑（都踩过）────────────────────────────────────────────
#   ① 要独占录音设备 → 先停 audiod，trap 拉回来
#   ② ⚠️ bash 函数里的变量**默认是全局的**：内层循环变量不 `local`，
#      会把外层的循环变量冲掉 → **每一轮都印同一个输入，而看着像跑完了**。
#      （这是第二次踩，第一次在别的地方。）所以下面用 python3 分析、用 `local`。
#   ③ ⚠️ 别用 od+awk 拆声道 —— 我自己写的那套读出来的数和 python 差了 7 倍。
#      板上有 python3，就用它。

set -u
CARD="${AUDIO_CARD:-aic3104}"
DEV="plughw:$CARD"
SECS="${PROBE_SECS:-2}"
SOURCES="Mic3R Mic3L Line1R Line1L Line2R Line2L"

command -v python3 >/dev/null || { echo "❌ 要 python3（板上有，见 /usr/bin/python3）" >&2; exit 2; }

echo "== 逐个输入录 ${SECS} 秒（启用【右】PGA，读右声道）=="
sudo systemctl stop audiod
trap 'sudo systemctl start audiod' EXIT
sleep 1

all_off() {   # ⚠️ `local` 见文件头坑 ②
    local _s
    for _s in $SOURCES; do
        amixer -c "$CARD" sset "Right PGA Mixer $_s" off >/dev/null 2>&1
        amixer -c "$CARD" sset "Left PGA Mixer $_s"  off >/dev/null 2>&1
    done
}

printf '  %-8s %10s %9s %8s   %s\n' 输入 RMS dBFS 直流 "判读"
for s in $SOURCES; do
    all_off
    amixer -c "$CARD" sset "Right PGA Mixer $s" on >/dev/null 2>&1 || {
        printf '  %-8s %s\n' "$s" "（没有这个控件）"; continue; }
    arecord -D "$DEV" -f S16_LE -r 16000 -c 2 -d "$SECS" /tmp/probe-in.wav >/dev/null 2>&1 || {
        printf '  %-8s %s\n' "$s" "（录音失败）"; continue; }

    python3 - "$s" <<'PY'
import sys, wave, struct, math
s = sys.argv[1]
w = wave.open("/tmp/probe-in.wav", "rb")
d = w.readframes(w.getnframes())
v = struct.unpack("<%dh" % (len(d) // 2), d)
R = [float(x) for x in v[1::2]]          # 右声道
mean = sum(R) / len(R)
rms = math.sqrt(sum((x - mean) ** 2 for x in R) / len(R))
db = 20 * math.log10(rms / 32768) if rms > 0 else -99.0
if rms < 1:
    verdict = "静音 —— 这条路没信号"
elif rms > 30000:
    verdict = "⚠️ 满量程 —— 悬空/自激，不是 mic"
else:
    verdict = "✓ 真实本底 —— 像是有东西接着"
print("  %-8s %10.0f %9.1f %8.0f   %s" % (s, rms, db, mean, verdict))
PY
done

all_off
amixer -c "$CARD" sset 'Right PGA Mixer Mic3R' on >/dev/null 2>&1
echo
echo "⭐ 要确认【哪颗 physical mic 在哪个脚上】，只能做因果实验："
echo "   1) 选一路：   amixer -c aic3104 sset 'Right PGA Mixer <脚>' on"
echo "   2) 录 8 秒：  arecord -D plughw:aic3104 -f S16_LE -r 16000 -c 2 -d 8 /tmp/tap.wav"
echo "   3) 录的时候【搓你指定的那颗 mic】（比如第 3~6 秒），然后看电平包络在不在那一段跳。"
echo "   ⚠️ 一定要『指定一颗 + 看时间点』—— 光比总音量分不出来（见文件头）。"
