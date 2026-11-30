#!/bin/bash
# TLV320AIC3104 的 mixer 配置。
#
# ── 为什么需要它 ────────────────────────────────────────────────
#   codec 驱动和 overlay 只管 PLL / DAC / 输出级的【硬件配置】；
#   音量、静音开关、mic 路由这些【mixer 设置】开机是默认值，必须有人配。
#
# ── ⚠️ 里面有一个坑，是参考实现踩过的 ────────────────────────────
#   `Line Playback Switch` 是 **LOP 输出级的静音开关**（不是 line-in bypass）。
#   参考实现以前把它设成 **off**，结果把机器人弄哑了 —— 而且【不报错】，
#   只是没声音。树莓派上之所以没事，是因为 alsa-restore 恰好把一份旧存档
#   状态重新应用了上去，掩盖了 bug。
#   → ⭐ **这一条必须 on。**
#
# ── 另一个坑 ────────────────────────────────────────────────────
#   声卡可能不是开机就注册好的（codec 模块加载、i2c 探测都要时间），
#   所以这里【重试】而不是 sleep 一个固定值。

set -u

CARD=aic3104
TRIES=30

# 等声卡出现
for i in $(seq 1 "$TRIES"); do
    if amixer -c "$CARD" info >/dev/null 2>&1; then
        break
    fi
    sleep 1
done

if ! amixer -c "$CARD" info >/dev/null 2>&1; then
    echo "aic3104-mixer: 等不到声卡 $CARD（试了 ${TRIES}s）" >&2
    exit 1
fi

# ── 放音：扬声器挂在 codec 的线输出（LEFT_LOP / RIGHT_LOP）上 ──
amixer -c "$CARD" cset name='PCM Playback Volume'      127,127 >/dev/null
amixer -c "$CARD" cset name='Line DAC Playback Volume' 118,118 >/dev/null
amixer -c "$CARD" cset name='Line Playback Switch'     on,on   >/dev/null   # ⚠️ 见上，必须 on
amixer -c "$CARD" cset name='Line Playback Volume'     9,9     >/dev/null

# ── 拾音：板载 mic 走 Mic3R → 只开【右】PGA ──
amixer -c "$CARD" sset 'Right PGA Mixer Mic3R'  on  >/dev/null
amixer -c "$CARD" sset 'Left PGA Mixer Mic3R'   off >/dev/null
amixer -c "$CARD" sset 'Left PGA Mixer Mic3L'   off >/dev/null
amixer -c "$CARD" sset 'Right PGA Mixer Mic3L'  off >/dev/null
amixer -c "$CARD" sset 'Right PGA Mixer Line1R' off >/dev/null
amixer -c "$CARD" sset 'Right PGA Mixer Line1L' off >/dev/null
amixer -c "$CARD" sset 'Left PGA Mixer Line1R'  off >/dev/null
amixer -c "$CARD" sset 'Left PGA Mixer Line1L'  off >/dev/null
amixer -c "$CARD" sset 'Right PGA Mixer Line2R' off >/dev/null
amixer -c "$CARD" cset name='PGA Capture Switch' on,on >/dev/null
amixer -c "$CARD" cset name='PGA Capture Volume' 60,60 >/dev/null

echo "aic3104-mixer: 配好了"
