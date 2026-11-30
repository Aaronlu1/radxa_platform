#!/bin/bash
# audiod —— 周期性采一小段麦克风，把【电平】写到一个文件里，给网页画电平条
#
# ── 为什么是"写文件"而不是别的 ──────────────────────────────────
#   同 tofd：写文件最省事，而且天然解决"谁独占麦克风"。
#   只有这一个进程开录音设备，别人只读文件。
#
# ── 输出格式（一行 key=value）────────────────────────────────────
#   ts=<毫秒> peak=<满量程32768的绝对值> rms=<去均值后的有效值> dbfs=<相对满量程的分贝> n=<样本数>
#
#   ⚠️ rms 是【去掉直流分量之后】算的 —— 这一点很要紧：
#      我们一开始就是被"看着有信号，其实是直流偏置"骗过的
#      （见 docs/架构-通用Linux开发.md 附录 F.12）。
#      所以这里先减均值再算，报出来的才是【真的声音】。
#
#   dbfs：0 = 满量程，负得越多越安静。安静房间大概 -60 ~ -40，说话 -30 ~ -15。

set -u

CARD="${AUDIO_CARD:-aic3104}"
OUT="${AUDIO_OUT:-/run/audiod/level.txt}"
RATE=16000
CHUNK=16000        # 字节：16000Hz × 2声道 × 2字节 = 64000 B/s → 这一块 = 0.25 秒

write_level() {
    printf 'ts=%s peak=%s rms=%s dbfs=%s n=%s\n' \
        "$(date +%s%3N)" "$1" "$2" "$3" "$4" > "$OUT.tmp" \
        && mv "$OUT.tmp" "$OUT"      # ⭐ 原子：读者看不到写了一半的
}

# ⚠️ 外层循环是为了 arecord 万一死了能自己重来（拔了设备、被别的进程抢了…）
while :; do
    arecord -D "plughw:$CARD" -f S16_LE -r "$RATE" -c 2 -t raw 2>/dev/null | \
    while :; do
        # 每次读 0.25 秒，算这一块的电平
        line=$(dd bs="$CHUNK" count=1 2>/dev/null | od -An -td2 -v | awk '
            {
                for (i = 1; i <= NF; i++) {
                    v = $i; n++; s += v; a = (v < 0 ? -v : v); if (a > peak) peak = a
                    val[n] = v
                }
            }
            END {
                if (n == 0) { print "0 0 -99 0"; exit }
                mean = s / n
                for (i = 1; i <= n; i++) { d = val[i] - mean; ss += d * d }
                rms = sqrt(ss / n)
                # dBFS：相对满量程 32768
                db = (rms > 0) ? 20 * log(rms / 32768) / log(10) : -99
                printf "%d %.0f %.1f %d\n", peak, rms, db, n
            }')
        [ -z "$line" ] && break          # arecord 断了 → 回外层重来
        set -- $line
        write_level "$1" "$2" "$3" "$4"
    done
    sleep 1
done
