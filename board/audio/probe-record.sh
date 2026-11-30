#!/bin/sh
# 音频手工探针 —— 在【板上】跑：录两段 WAV，给人听 / 给宿主机分析
#
#   ssh k@<板子> 'bash -s' < board/audio/probe-record.sh
#
# 录两段：
#   ① /tmp/probe-quiet.wav  安静时录 5 秒（这段是"机器人听到了什么"）
#   ② /tmp/probe-loop.wav   ⭐ **一边放 880 Hz 一边录** 5 秒
#      —— 回环。录音里有没有那根 880 Hz 的谱线，就是"扬声器到底出没出声"的判据。
#
# ── ⚠️ 为什么必须先停 audiod ────────────────────────────────────
#   `audiod` **一直占着录音设备**（pcmC1D0c，一个 arecord 常驻在跑电平表）。
#   第二个进程再 open 它就会失败 —— 所以这里**先停、录完再拉起来**。
#   ⭐ 这正好是"谁持有设备"那个老问题的现场：**设备的独占性不会因为你想测试就消失。**
#   （trap EXIT 保证异常退出也会把 audiod 拉回来，别让它一直躺着。）
#
# ⚠️ 关于回环的判读：**录不到 880 Hz ≠ 扬声器坏了**。
#   机器人是拆开的 —— 喇叭可能根本没接、或者被压在别的东西下面。
#   所以这条判据只能说"**这次没测到**"，不能说"扬声器是坏的"。

set -eu

CARD="${AUDIO_CARD:-plughw:aic3104}"
SECS="${PROBE_SECS:-5}"
TONE="${PROBE_TONE:-880}"

echo "== 声卡：$CARD · 每段 $SECS 秒 · 回环音 ${TONE} Hz"

echo "== 1/5 停 audiod（让出录音设备）"
sudo systemctl stop audiod
# ⭐ 无论中间哪一步失败，都要把 audiod 拉回来
trap 'sudo systemctl start audiod' EXIT

echo "== 2/5 录一段安静的（$SECS 秒）"
arecord -D "$CARD" -f S16_LE -r 16000 -c 2 -d "$SECS" /tmp/probe-quiet.wav 2>&1 | sed 's/^/     /'

echo "== 3/5 起 880 Hz 放音（后台，${SECS}+2 秒后自己停）"
# ⚠️ speaker-test 不指定 -l 时会一直放 —— 用 timeout 兜住，别让它常驻
( timeout "$((SECS + 2))" speaker-test -D "$CARD" -c 2 -t sine -f "$TONE" >/tmp/probe-spk.log 2>&1 & )
sleep 1   # 等它真的开始响（给 I2S 一点时间）

echo "== 4/5 一边放一边录（回环，$SECS 秒）"
arecord -D "$CARD" -f S16_LE -r 16000 -c 2 -d "$SECS" /tmp/probe-loop.wav 2>&1 | sed 's/^/     /'

echo "== 5/5 恢复 audiod"
sudo systemctl start audiod
trap - EXIT

echo
echo "──────── 结果 ────────"
ls -l /tmp/probe-quiet.wav /tmp/probe-loop.wav 2>&1 | sed 's/^/  /'
echo "  --- 放音那边的日志（最后 3 行）---"
tail -3 /tmp/probe-spk.log 2>/dev/null | sed 's/^/    /' || echo "    （没有日志）"
echo "  --- audiod 回来了吗 ---"
printf '    %s\n' "$(systemctl is-active audiod)"
echo
echo "拿到宿主机去听 / 去算："
echo "  scp k@<板子>:/tmp/probe-*.wav ."
echo "  python3 tools/analyze-audio.py probe-loop.wav 880"
