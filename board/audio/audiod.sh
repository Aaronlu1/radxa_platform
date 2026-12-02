#!/bin/bash
# audiod —— 声卡的守护：电平表 + **录音 / 回放**（2026-12-01 起）
#
# ── 为什么录音/回放也归它 ────────────────────────────────────────
#   声卡是**独占**的：它一直开着 arecord 跑电平表，第二个进程再 open 就失败。
#   ⭐ 所以"谁持有设备谁干活" —— 让 audiod 自己让出来录、录完再回来，
#     而不是让 webd 去抢（webd 的定位是不碰设备、不起子进程）。
#
# ── 它怎么"接请求"：文件当命令寄存器 ─────────────────────────────
#   webd 把请求**原子地**写进 `/run/webd/audio-req`：
#       ts=<毫秒> cmd=rec secs=5      → 录 5 秒到 /run/audiod/last.wav
#       ts=<毫秒> cmd=play            → 把 last.wav 从扬声器放出来
#   audiod 每 0.25 秒瞄一眼这个文件；**用 ts 当"请求号"**：
#   ⭐ 只处理没见过的 ts —— 所以【谁都不用删文件】，
#     也就不需要让 audiod 对 webd 的目录有写权限（权限模型一点没动）。
#   🔁 MCU 类比：`/run/webd/audio-req` 就是个**命令寄存器**，
#     ts 是"序号"，audiod 是轮询它的状态机；`/run/audiod/audio-status.txt` 是状态寄存器。
#
# ── 输出 ────────────────────────────────────────────────────────
#   /run/audiod/level.txt        电平（一行 key=value，见下）
#   /run/audiod/last.wav         最近一次录音
#   /run/audiod/audio-status.txt 最近一次请求的状态
#
#   level.txt 格式：ts=<毫秒> peak=<满量程32768的绝对值> rms=<去均值后的有效值> dbfs=<分贝> n=<样本数>
#   ⚠️ rms 是【去掉直流分量之后】算的 —— 这一点很要紧：
#      我们一开始就是被"看着有信号，其实是直流偏置"骗过的
#      （见 docs/架构-通用Linux开发.md 附录 F.12）。
#      所以这里先减均值再算，报出来的才是【真的声音】。
#
#   dbfs：0 = 满量程，负得越多越安静。安静房间大概 -60 ~ -40，说话 -30 ~ -15。

set -u

CARD="${AUDIO_CARD:-aic3104}"
DEV="plughw:$CARD"
OUT="${AUDIO_OUT:-/run/audiod/level.txt}"
STATUS="${AUDIO_STATUS:-/run/audiod/audio-status.txt}"
WAV="${AUDIO_WAV:-/run/audiod/last.wav}"
REQ="${AUDIO_REQ:-/run/webd/audio-req}"
RATE=16000
CHUNK=16000        # 字节：16000Hz × 2声道 × 2字节 = 64000 B/s → 这一块 = 0.25 秒

LAST_REQ=""        # ⭐ 已经处理过的"请求号"

put()    { printf '%s\n' "$1" > "$2.tmp" && mv "$2.tmp" "$2"; }   # 原子：读者看不到写了一半的
status() { put "ts=$(date +%s%3N) $1" "$STATUS"; }

write_level() {
    put "ts=$(date +%s%3N) peak=$1 rms=$2 dbfs=$3 n=$4" "$OUT"
}

# ── 读请求文件 ──────────────────────────────────────────────────
req_ts()  { sed -n 's/^ts=\([0-9]*\).*/\1/p' "$REQ" 2>/dev/null | head -1; }
req_get() { tr ' ' '\n' < "$REQ" 2>/dev/null | sed -n "s/^$1=//p" | head -1; }

run_request() {
    local ts cmd secs
    ts=$(req_ts); cmd=$(req_get cmd); secs=$(req_get secs)
    LAST_REQ="$ts"

    case "$cmd" in
    rec)
        [ -n "$secs" ] || secs=5
        echo "收到请求：录音 ${secs} 秒（请求号 $ts）"
        status "state=recording cmd=rec secs=$secs"
        if arecord -D "$DEV" -f S16_LE -r "$RATE" -c 2 -d "$secs" "$WAV.tmp" 2>/dev/null; then
            mv "$WAV.tmp" "$WAV"
            status "state=idle cmd=rec ok=1 secs=$secs bytes=$(stat -c %s "$WAV" 2>/dev/null || echo 0)"
        else
            rm -f "$WAV.tmp"
            status "state=idle cmd=rec ok=0 error=arecord-failed"
        fi
        ;;
    play)
        echo "收到请求：回放（请求号 $ts）"
        status "state=playing cmd=play"
        if [ ! -f "$WAV" ]; then
            # ⚠️ "还没有录音"和"播放失败"是两回事，别混成一句
            status "state=idle cmd=play ok=0 error=no-recording"
        elif aplay -D "$DEV" "$WAV" 2>/dev/null; then
            status "state=idle cmd=play ok=1"
        else
            status "state=idle cmd=play ok=0 error=aplay-failed"
        fi
        ;;
    *)
        status "state=idle ok=0 error=unknown-cmd"
        ;;
    esac
}

# ⭐ 启动时先把【已经存在的】请求号记下来 ——
#    否则 audiod 一重启，会把上次留下的那条旧请求当成新的、再执行一遍。
[ -f "$REQ" ] && LAST_REQ="$(req_ts)"

# ⚠️ 外层循环是为了 arecord 万一死了能自己重来（拔了设备、被别的进程抢了…）
while :; do
    # 不在录音的时候也要能接请求（否则空闲时的请求要等下一轮才处理）
    if [ -f "$REQ" ]; then
        cur="$(req_ts)"
        if [ -n "$cur" ] && [ "$cur" != "$LAST_REQ" ]; then
            run_request
            continue
        fi
    fi

    arecord -D "$DEV" -f S16_LE -r "$RATE" -c 2 -t raw 2>/dev/null | \
    while :; do
        # ⭐ 每块（0.25 秒）瞄一眼有没有新请求：有就退出，把麦克风让出去。
        #    （这个 while 在管道里 = 子 shell，所以只能 break 出去；
        #      真正的处理留到外层做 —— 那样才拿得到设备。）
        if [ -f "$REQ" ]; then
            cur="$(req_ts)"
            [ -n "$cur" ] && [ "$cur" != "$LAST_REQ" ] && break
        fi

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
        # ⚠️⚠️ **`[ -z "$line" ]` 永远不会成立** —— 上面那个 awk 在"一个样本都没读到"时
        #    也会打印 `0 0 -99 0`（**不是空行**）→ **arecord 死了也 break 不出去** →
        #    内层 `while :` **全速空转**（每轮 fork `dd` + `od` + `awk` 三个进程），
        #    而外层那句"arecord 万一死了能自己重来"**形同虚设**（永远回不到外层）。
        #
        #    🧪 2026-12-02 在真卡上实测：声卡没起来时 audiod 吃 **23% CPU**、**31% 系统态**、
        #       把 SoC 顶到 **71 °C** —— 而 `/run/audiod/level.txt` 是 `n=0`：**什么都没干**。
        #       ⭐ 低功耗准则下这是硬伤：**花 1/5 个核的力气，产出为零。**
        [ -z "$line" ] && break                 # 真·空输出时的兜底
        set -- $line
        if [ "$4" = 0 ]; then
            # 这一轮**一个样本都没读到** = arecord 没在出数据 → 退回外层（外层会 sleep 再重来）
            echo "arecord 没出数据（声卡不在？）—— 退回外层重试"
            sleep 1
            break
        fi
        write_level "$1" "$2" "$3" "$4"
    done
    sleep 1
done
