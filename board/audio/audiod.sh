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
#                   [period_us=<这一圈多长> work_us=<这一圈干了多少活> idle_us=<睡了多少> busy_pct=<忙占比> cpu_pct=<烧了多少 CPU> cpu_src=<那个数是从哪读的>]
#   ⭐ `busy_pct`（墙钟：有多少时间没在睡）和 `cpu_pct`（真烧的 CPU，含子进程）**是两个数** ——
#      🧪 2026-12-08 实测 **30% vs 11%**，差的那截是 arecord **阻塞在驱动等音频**（不是算）。
#   ⚠️ 后面那**一串**是 2026-12-08 加的（时序那一栏 · 见下面「忙占比」那块）——
#      量不到的时候**整块不写**（⛔ 不写半个、也不编一个）：读者看到缺字段，
#      就该知道「这一圈没量到」，而不是「它是 0」。
#   ⭐⭐ `cpu_src` 是**那个 CPU 数的来源**（cgroup 路径）—— 有它，判据才能**结构上**
#      判出"这数是不是这个服务自己的"（🧪 起因见下：我第一版**悄悄读成了根 cgroup**）。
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

# ── ⭐⭐ 时序：忙占比（**低功耗那条准则在【模块层】的落点**）────────────
#
#   ⭐ 为什么要它：占空比（录 ON 秒 / 睡 OFF 秒）是**设计出来**的 ——
#      而设计值必须能被**量出来核对**。⛔ 不然「我设了 20% 占空比」就只是一句话，
#      而且以后谁把它改坏了**没有任何东西会说话**（🔁 同 `make verify` 那条：
#      「服务 active」不等于「东西在工作」）。
#   ⭐ 字段名**故意和 robotd 的 trace 同名**（period_us / work_us / idle_us）——
#      以后给这个守护开 trace 出口时，同一批名字能直接搬过去，不用再翻译一遍。
#
#   ⚠️⚠️ **时钟用 bash 内建的 EPOCHREALTIME**（µs，**不走 fork**）：
#      换成 `date +%s%6N` 的话，那个 fork 的开销会**落在 work_us 里** ——
#      量出来的就是「**加了测量器的**那台机器」的数（量开销这件事自己会改被测对象）。
#      而 EPOCHREALTIME 是**墙钟**（不是单调钟）：这块板 RTC 是坏的、NTP 可能跳它
#      ⇒ ⭐ 每一圈都**校验**（负值 / 离谱的大值 ⇒ 四个数一起留空，⛔ 不编一个看着合理的周期）。
#
#   ⭐⭐ **两个口径要分开**（🧪 2026-12-08 实测：**忙占比 30%**，而**真烧的 CPU 只有 11%**）：
#      · `busy_pct` = 这一圈**有多少时间没在睡**（墙钟口径）—— ⭐ 这就是占空比设计**直接控制**的那个数
#      · `cpu_pct`  = 这一圈**烧了多少 CPU**（cgroup 口径，**含子进程**）
#      ⚠️ **为什么两个数会差这么多**：work_us 里有一大截是 arecord **阻塞在驱动等音频** ——
#         墙钟上它"占着"，可它几乎不烧 CPU。
#      🔁 MCU 类比：在 MCU 上这两个数**几乎相等**（忙就是烧，因为没有"阻塞"这回事）；
#         在 Linux 上会分开 —— ⭐ 这是这一层的**新事实**，而"低功耗"要看的是 `cpu_pct`
#         （占空比是**怎么调**，CPU 是**烧多少**）。
#
#   🔁 MCU 类比：定时器读出（T0 在圈首、T1 在睡醒，周期 = 两次差值）+
#      cgroup 的 `usage_usec` 就是那个**CPU 计数器**。
CYCLE_T0=""          # 这一圈的起点（µs）
CYCLE_CPU0=""        # 这一圈起点时的 CPU 账（µs，cgroup）
CYCLE_IDLE=0         # 这一圈里睡了多少（µs，**直接量的** —— 见下面主循环第 ③ 步）
PERIOD_US=""; WORK_US=""; IDLE_US=""; BUSY_PCT=""; CPU_PCT=""     # 上一圈的账（写 level 时带上）
CPU_SRC=""           # ⭐ 那个 CPU 数是**从哪读的**（cgroup 路径）—— 见 cpu_us_now 那段注释

# ⭐⭐ 读钟：**直接展开内建变量**，⛔ 不用「printf + 命令替换」——
#    命令替换会 **fork 一个子 shell**，那个开销**会落进 work_us 里** ✗
#    🧪 2026-12-08 实测：那样每圈多花 ~5-8 ms（在 camd 上量得最清楚：work_us 64 → 18 ms）。
#    ⇒ 用法：**直接调用** clock_now，结果在 CLOCK_US 里（⛔ 别写成 x=$(clock_now)）
CLOCK_US=""
clock_now() {
    if [ -n "${EPOCHREALTIME:-}" ]; then
        CLOCK_US="${EPOCHREALTIME//[!0-9]/}"      # 去掉小数点 ⇒ 正好是 µs ✓
    else
        CLOCK_US=$(date +%s%6N)                   # 退路 —— 只有这一支才 fork
    fi
}

# ⭐ 这个服务**自己的 CPU 账**（µs）—— 读 cgroup 的 `cpu.stat`。
#   ⚠️ 路径**现算**（从 /proc/self/cgroup 来），⛔ 不写死 `/sys/fs/cgroup/system.slice/...`
#      —— 那是 systemd 的布局，换个启动方式（或者跑成用户服务）就变了。
#   ⭐ **含子进程**：arecord / od / awk 都在同一个 cgroup 里，它们烧的算在这儿 ✓
#   ⚠️ 全用 `read` 内建（**不走 fork**）—— 每圈读两次，fork 的开销会落进 work_us 里。
#
#   ⚠️⚠️ **`/proc/self/cgroup` 只读【一次】**，⛔ **不要写成 `while read …; do :; done <`**：
#      🧪 2026-12-08 实测（宿主 bash 5.2.21 / 板上 5.2.37 **都一样**）：
#      那个循环**退出时最后那次"读空"的 read 会把变量清成空的** ✗
#      （验过：往变量里塞哨兵 → `read -r x < /dev/null` → x 变空，返回码 1）
#      ⭐⭐ 而这里踩的更深一层：路径一旦变空，`/sys/fs/cgroup${rel}/cpu.stat`
#      就**退化成根 cgroup 那个文件** —— 它**读得到**！⇒ 报出来的是**整机的 CPU**
#      （🧪 第一次就真读到了 80349805298 µs ≈ 22 小时，**看着完全合理**）✗
#      🔁 这是那个反复出现的形状：**错的东西长得和对了的一模一样**。
#      🙏 唯一救回来的原因：拿 `systemctl show -p CPUUsageNSec` 交叉对了一眼 ——
#         **同一个量，换一条路量出来对不上，才发现**。
# ⭐ 这个服务自己的 CPU 账（含子进程：arecord / od / awk 都在同一个 cgroup）
#   ⚠️⚠️ `/proc/self/cgroup` **只读一次**，⛔ 别写成 while read 循环 ——
#      bash 5.2 在退出时那次「读空」的 read 会**把变量清空** ⇒ 路径退化成**根 cgroup** 的文件
#      （它读得到！）⇒ 报出来的是**整机**的数，一个看着完全合理的假数 ✗
#      （🧪 2026-12-08 真踩过，判据才因此加了「来源」那一层：见 D-035）
#   ⭐ 用法：**直接调用** cpu_us_now ⇒ 结果在 CPU_NOW / CPU_SRC 两个全局里
#      （⛔ 别写成 read … < <(cpu_us_now)：进程替换会 fork，开销落进 work_us 里）
CPU_NOW=""
CPU_SRC=""
cpu_us_now() {
    local rel f k v
    CPU_NOW=""; CPU_SRC=""
    IFS= read -r rel < /proc/self/cgroup     # ⭐ 这文件就一行（0::/system.slice/<名字>）⇒ 读一次够
    rel="${rel##*:}"                         # 去掉前面的 "0::" ⇒ 只剩路径
    f="/sys/fs/cgroup${rel}/cpu.stat"
    [ -r "$f" ] || return 0                  # 读不到就说读不到（⛔ 不编一个 0）
    while read -r k v; do
        if [ "$k" = usage_usec ]; then CPU_NOW="$v"; CPU_SRC="$rel"; return 0; fi
    done < "$f"                              # ⚠️ 这里用循环没事：值**在循环里就返回了**
    return 0                                 # 没那个字段 ⇒ 说没有（⛔ 不编）
}

# ⭐ 把【上一圈】的账算出来 —— 周期要等那一圈**转完**才成立，所以在这儿算：
#    ⚠️ 于是这四个数比同一行里的电平**晚一拍**（差一个周期 ≈ 1 秒，看着是同一刻）。
#
#    ⭐ `work_us` 是**减出来的**（= 周期 − 睡），⛔ 不是把几段工时加起来 ——
#      这样「睡完才处理的那条请求」不会被记成 idle（🔁 同 robotd 的 idle = period − work：
#      这个环要么在睡、要么在干活，两件互斥的事，一减就准）。
account_cycle() {
    local t0="$1" c1 p w cu
    PERIOD_US=""; WORK_US=""; IDLE_US=""; BUSY_PCT=""; CPU_PCT=""
    if [ -z "$CYCLE_T0" ]; then return 0; fi      # 第一圈没有上一圈 ⇒ 不报（⛔ 不编一个 0）
    p=$(( t0 - CYCLE_T0 ))
    w=$(( p - CYCLE_IDLE ))
    if [ "$p" -lt 0 ] || [ "$w" -lt 0 ] || [ "$p" -gt 3600000 ]; then
        echo "这一圈的时序算不出来（period=${p}µs work=${w}µs）—— 墙钟被跳了？**这几个数都不写**"
        return 0
    fi
    PERIOD_US="$p"; WORK_US="$w"; IDLE_US="$CYCLE_IDLE"
    [ "$p" -gt 0 ] && BUSY_PCT=$(( w * 100 / p ))   # ⭐ 算出来的，⛔ 不是另一次测量
    # ⭐ CPU 占比：这一圈烧掉的那些 µs ÷ 这一圈的周期
    #   ⚠️ 读不到 CPU 账（或者它比周期还大 —— 那说明读到的东西不对）⇒ **这个数留空**，
    #      ⛔ 不写一个 0（"没量到"和"没烧 CPU"是两件事）
    c1=$2
    if [ -n "$CYCLE_CPU0" ] && [ -n "$c1" ] && [ "$p" -gt 0 ]; then
        cu=$(( c1 - CYCLE_CPU0 ))
        [ "$cu" -ge 0 ] && [ "$cu" -le "$p" ] && CPU_PCT=$(( cu * 100 / p ))
    fi
    return 0
}

write_level() {
    local line="ts=$(date +%s%3N) peak=$1 rms=$2 dbfs=$3 n=$4"
    if [ -n "$PERIOD_US" ]; then
        line="$line period_us=$PERIOD_US work_us=$WORK_US idle_us=$IDLE_US"
        [ -n "$BUSY_PCT" ] && line="$line busy_pct=$BUSY_PCT"
        [ -n "$CPU_PCT" ] && line="$line cpu_pct=$CPU_PCT"
        # ⭐⭐ **把"这数是从哪读的"也写出来** —— 于是读者（判据/人）能**结构上**看出
        #    它读的是不是【这个服务自己的】cgroup，⛔ 不用靠"数看着对不对"去猜。
        #    🧪 起因：我第一版路径推导失败 ⇒ 悄悄读成了**根 cgroup**（报的是整机的数），
        #       而那个数**看着完全合理**（29% vs 真值 14%）✗
        [ -n "$CPU_SRC" ] && line="$line cpu_src=$CPU_SRC"
    fi
    put "$line" "$OUT"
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
    # ── 圈首：把**上一圈**的账算出来（这一圈写 level 时带上），再开这一圈 ──
    clock_now; NOW_US="$CLOCK_US"
    # ⚠️⚠️ **别写成 `NOW_CPU=$(cpu_us_now)`** —— 命令替换把它扔进**子 shell**，
    #    那个函数就**只剩一个返回值**，来源（cpu_src）就丢了 ✗
    #    ⭐ 用 `read` 接两个字段：`read` 跑在**当前 shell**，两个都留得下来 ✓
    cpu_us_now; NOW_CPU="$CPU_NOW"     # ⭐ 直接调用 ⇒ 来源 CPU_SRC 也一起拿到了
    account_cycle "$NOW_US" "$NOW_CPU"
    CYCLE_T0="$NOW_US"
    CYCLE_CPU0="$NOW_CPU"
    CYCLE_IDLE=0          # ⚠️ 每条出口都得从 0 起 —— 处理请求那几支**不睡**（它们的 idle 就是 0 ✓）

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

    # ③ 睡 —— ⭐ **这一觉就是低功耗准则的落点**（也是上面那个「忙占比」的分母里被减掉的那半）
    #    ⚠️ 睡多长**直接量**（前后各读一次钟）—— ⛔ 不是拿 $OFF 去填：
    #       设的是 0.8 秒，实际可能是 0.81 秒（调度、定时器粒度都算在里面）✓
    clock_now; SLEEP_T0="$CLOCK_US"
    sleep "$OFF"
    clock_now; CYCLE_IDLE=$(( CLOCK_US - SLEEP_T0 ))

    # ④ 睡醒再看一次，免得白等一整个周期
    if has_req; then run_request; continue; fi
done
