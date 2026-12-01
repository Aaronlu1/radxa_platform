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

# ⚠️⚠️ **每一条都要能被看见失败** —— 早先这里是 `amixer … >/dev/null`，
#    结果：**控件名对不上也照样打印"配好了"**（错误被 2>/dev/null 吞掉），
#    服务显示 active，而实际上一条都没配上。
#    ⭐ 这正是这一路反复撞的那类假象："跑通了"和"配上了"是两件事。
#    → 现在逐条记账，**有失败就打印是哪条、并且 exit 1**
#      （unit 是 Type=oneshot，非零退出会让 systemctl 把它标成 failed）。
fail=0
setmix() {   # 用法：setmix cset name='X' 1,1
    if ! amixer -c "$CARD" "$@" >/dev/null; then
        echo "aic3104-mixer: ⚠️ 这条没配上：$*" >&2
        fail=$((fail + 1))
    fi
}

# ── 放音：扬声器挂在 codec 的线输出（LEFT_LOP / RIGHT_LOP）上 ──
setmix cset name='PCM Playback Volume'      127,127
setmix cset name='Line DAC Playback Volume' 118,118
setmix cset name='Line Playback Switch'     on,on     # ⚠️ 见上，必须 on
setmix cset name='Line Playback Volume'     9,9

# ── 拾音：板载 mic 走 Mic3R → 只开【右】PGA ──
# ⚠️ 这九条是**简单控件**，要用 `sset '<简单名>' on/off`；
#    写成 `cset name='…'` 会报 "Cannot find the given element" ——
#    🧪 2026-12-01 实测：我图省事把它们统一成 cset，**9 条全挂**，
#    而正因为加了下面的记账才被发现（不然就是"配好了"+静音）。
setmix sset 'Right PGA Mixer Mic3R'  on
setmix sset 'Left PGA Mixer Mic3R'   off
setmix sset 'Left PGA Mixer Mic3L'   off
setmix sset 'Right PGA Mixer Mic3L'  off
setmix sset 'Right PGA Mixer Line1R' off
setmix sset 'Right PGA Mixer Line1L' off
setmix sset 'Left PGA Mixer Line1R'  off
setmix sset 'Left PGA Mixer Line1L'  off
setmix sset 'Right PGA Mixer Line2R' off
setmix cset name='PGA Capture Switch' on,on
setmix cset name='PGA Capture Volume' 60,60

if [ "$fail" -gt 0 ]; then
    echo "aic3104-mixer: ❌ 有 $fail 条没配上（见上面）—— 声音可能不对，别当成功" >&2
    exit 1
fi
echo "aic3104-mixer: 16 条都配上了"
