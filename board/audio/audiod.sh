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
#      （见 cmemory/00-index.md 附录 F.12）。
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
# ⭐⭐ **占空比**：录一小段 → 睡一段。
#
# 判据**和机身 IMU 的 5 Hz 是同一条**：⭐ **页面 5 秒才刷一次，采太快是白耗电**。
# 🧪 原来这里是**连着 `arecord` 不撒手**的：实测持续占 **~17% 的一个核**、SoC **60+ °C** ——
#    而产出（电平）**5 秒才被看一次**。低功耗准则下这是硬伤。
# → 现在录 `ON` 秒、睡 `OFF` 秒（默认 0.2 / 0.8 = 20% 占空比，等效 1 Hz）。
# ⚠️ 代价：点了「录音」最多等 `ON+OFF` 才开工（≈1 秒）—— 页面会显示「进行中」，可接受。
#    （所以下面**录完先看一眼请求**，把延迟压到一个录制窗。）
ON="${AUDIO_ON:-0.2}"
OFF="${AUDIO_OFF:-0.8}"
RAW=/tmp/audiod-chunk.raw          # ⚠️ unit 里有 PrivateTmp=true ✓

# 有新请求吗？（请求号 == 上次处理过的，就不算新）
has_req() {
    [ -f "$REQ" ] || return 1
    cur="$(req_ts)"
    [ -n "$cur" ] && [ "$cur" != "$LAST_REQ" ]
}

# 从一段**原始 PCM** 算电平：peak / rms / dBFS / 样本数
level_of() {
    od -An -td2 -v "$1" | awk '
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
        }'
}

# ⚠️ 外层循环是为了 arecord 万一死了能自己重来（拔了设备、被别的进程抢了…）
while :; do
    if has_req; then run_request; continue; fi

    # ① ⭐ 录【一小段】—— 有限时长，**不是连着跑**
    # ⚠️⚠️ **`arecord -d` 只认【整数秒】** —— 写 `-d 0.2` 它直接报
    #    `invalid duration argument 0.2` 然后**每秒失败一次** ✗
    #    🧪 2026-12-04 抓到：这条从"加占空比"那次起就**从来没生效过** ✗
    #    ⚠️ 而日志里那句「arecord 起不来（声卡不在？）」把原因**归到了声卡上** ——
    #       实际声卡好好的（手工 `arecord` 一次就成）。**报错把人带偏**，这条线第 4 次了。
    #    ✅ 用 `timeout` 拿小数时长（它收小数 ✓）；⚠️ 它超时会返回 **124**，那**不是失败** ✓
    # ⚠️⚠️ **把 arecord 的原话留下来** —— 别 `2>/dev/null` 扔掉它再**猜**一个原因 ✗
    #    🧪 2026-12-04：原来写的是「arecord 起不来（**声卡不在？**）」——
    #       而真因是**它自己的参数非法**（`-d 0.2`）✗，声卡好好的。
    #    ⭐ **报错只许说【知道的事实】**：返回码 + 工具自己那句原话。
    #       猜一个原因 → 把看日志的人带到另一个方向去（这条线第 4 次栽在同一形状上）。
    AERR=$(timeout "$ON" arecord -D "$DEV" -f S16_LE -r "$RATE" -c 2 -t raw 2>&1 > "$RAW")
    rc=$?
    if [ "$rc" = 0 ] || [ "$rc" = 124 ]; then
        line="$(level_of "$RAW")"
        set -- $line
        if [ "$4" != 0 ]; then
            write_level "$1" "$2" "$3" "$4"
        else
            # ⭐ **一个样本都没读到** → **不写电平**。
            #    宁可让页面说「未接入」，也不写一个**编出来的静默读数**（-99 dBFS 看着像真的）。
            #    🧪 这条是 2026-12-02 抓空转时顺带修的（原来每轮都往 level.txt 写 n=0）。
            echo "arecord 跑了但一个样本都没出（rc=$rc）—— 不写电平（宁可说没有，也不编一个静默读数）"
            status "state=idle ok=0 error=no-samples"
        fi
        rm -f "$RAW"
    else
        echo "arecord 返回 rc=$rc：${AERR:-（它没说话）}"
        echo "  命令行：arecord -D $DEV -f S16_LE -r $RATE -c 2 -t raw  （时长 ${ON}s 由 timeout 给）"
        status "state=idle ok=0 error=arecord-failed"
    fi

    # ② 录完**先看一次请求**（把「点录音」的延迟压到一个录制窗，不等睡完）
    if has_req; then run_request; continue; fi

    # ③ 睡 —— ⭐ **这一觉就是低功耗准则的落点**
    sleep "$OFF"

    # ④ 睡醒再看一次，免得白等一整个周期
    if has_req; then run_request; continue; fi
done
