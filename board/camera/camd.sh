#!/bin/bash
# camd —— 摄像头的守护：**唯一碰 /dev/video0 的进程**
#
# ── 它做什么 ────────────────────────────────────────────────────
#   **按需**抓一帧（webd 写请求文件），落成：
#     /run/camd/frame.nv12   原始 NV12（Y 平面 + 交错 UV）
#     /run/camd/status.txt   一行 key=value：分辨率 / 字节数 / Y 平面统计
#     /run/camd/loop.txt     ⭐ **这个环自己的账**（时序 / 低功耗那一栏，2026-12-08 加的）——
#                            `period_us` / `work_us` / `idle_us` / `busy_pct` / `cpu_pct` / `cpu_src`
#                            + `snap=0|1`（这一圈有没有抓帧）。见下面「这个环的账」那段。
#   网页那边把 Y 平面画成灰度图（webd 负责转 BMP）—— **不转就看不见**，
#   而"看得见"正是这个平台存在的理由。
#
# ── 为什么是【按需】不是常开 ─────────────────────────────────────
#   低功耗是设计准则。要看一眼才抓一帧；抓一帧 640×480 只要 0.34 秒。
#   常开视频流会把 ISP 那条管线一直点着 —— 在电池供电的机器上没道理。
#   ⚠️⚠️ 上面那个 0.34 秒**已经被量出来的数替换了**：🧪 2026-12-08 实测
#      **抓一帧 ≈ 1.6 秒**（走网页那条真实的路触发，含 AE 两步、`steps=2`），单帧 ≈ 0.8 秒。
#      ⛔ 报数只说量到的（同「日志准则」）—— 那个数是"某个条件下的一步"，
#      而**AE 要重试几步**取决于光照，所以**它不是一个能判定的数**。
#
# ── ⚠️⚠️ 这个环是【轮询】的 —— 而它恰恰是费电的那种形状 ─────────────
#   它每 `SLEEP`（默认 0.5）秒**醒一次**、跑 `sed` 看一眼请求文件。
#   🧪 2026-12-08 实测：**没人用它的时候，它占着一个核的 6.7%** ——
#      而一圈的"活"就是**两次 sed**（各约 18 ms，⚠️ 其中绝大部分是**起进程**的开销）。
#   ⭐ [09-软件架构 · 五] 那条准则说的就是这个形状：**能阻塞就别轮询**
#      （FIFO/unix socket 上 `read` 会睡着 = 0 CPU / 0 唤醒）。
#   📌 换不换是**另一个决定**（动的是 IPC 的形状：写端要有读者才不阻塞）——
#      这一版**只把它量出来**，让人拿着数去定（先量后定）。
#
# ── 请求协议：和 audiod 一模一样（文件当命令寄存器 + ts 当请求号）───
#   webd 写 /run/webd/cam-req：  ts=<毫秒> cmd=snap
#   camd 只处理【没见过的 ts】—— 所以谁都不用删文件，权限模型一点没动。
#
# ── ⚠️ 判据：怎么知道摄像头"真的在工作" ───────────────────────────
#   节点在、驱动认了，都**不算**（这一路撞过太多次"看着有、其实没跑"）。
#   真正的判据是这一帧的**空间方差**：
#     · 方差 ≈ 0      → 一片死黑/死白（镜头盖着、或者根本没出图）
#     · 方差明显 > 0  → 画面里**有结构**，是真的在成像
#   ⚠️ 但方差大【不等于】画面是对的（对着白墙也会小、对着噪点也会大）——
#      所以页面把图也画出来，让人**自己看一眼**。

set -u

DEV="${CAM_DEV:-/dev/video0}"
W="${CAM_W:-640}"
H="${CAM_H:-480}"
OUT="${CAM_OUT:-/run/camd/frame.nv12}"
STATUS="${CAM_STATUS:-/run/camd/status.txt}"
LOOP="${CAM_LOOP:-/run/camd/loop.txt}"
LOOP_EVERY="${CAM_LOOP_EVERY:-30}"     # 每几圈写一次那个账（⛔ **不是每圈** —— 见下面那段）
REQ="${CAM_REQ:-/run/webd/cam-req}"
SLEEP="${CAM_SLEEP:-0.5}"
# 和 webd 里那条判据同一个阈值（"画面里有没有结构"）—— 爬曝光阶梯时用它决定停不停
FLAT_VAR="${CAM_FLAT_VAR:-25}"
# ⭐ 亮度统计**每几行取一整行**（1 = 全取 · 8 = 取 1/8 的行 = 60 行）
#    🧪 2026-12-08 同一帧实测：**8 这一档和"全帧逐字节"几乎一模一样**（94.6/1710.4 vs 94.3/1710.5），
#    而时间从 **0.37 s** 掉到 **0.079 s** ⇒ ⛔ 别为了"更准"把它改成 1（那是白花钱）
SCAN_ROW_STEP="${CAM_SCAN_ROW_STEP:-8}"

# ── ⭐⭐ 「盯着看」（租约）的旋钮 ────────────────────────────────────────
WATCH="${CAM_WATCH:-/run/camd/watch.txt}"
WATCH_MAX_S="${CAM_WATCH_MAX_S:-600}"       # 再长也不给（⛔ 防忘记关）
WATCH_DEF_S="${CAM_WATCH_DEF_S:-30}"
WATCH_DEF_FPS="${CAM_WATCH_DEF_FPS:-0.2}"   # ⭐ 默认和【网页 5 秒刷新】对齐
WATCH_MAX_FPS="${CAM_WATCH_MAX_FPS:-1}"     # 🧪 单帧机制的天花板（~1.3 fps）

# ── ⭐⭐ 「流」那条路（`mode=stream`）的旋钮 ───────────────────────────────
FRAME_BYTES=$(( W * H * 3 / 2 ))            # NV12 = W×H×1.5（🧪 实测 460800 ✓）
STREAM_FILE="${CAM_STREAM_FILE:-/run/camd/stream.raw}"   # ⚠️ 它在 /run（tmpfs）⇒ 占的是 RAM
STREAM_CHUNK="${CAM_STREAM_CHUNK:-50}"     # 每段流几帧（⭐ 越大越接近边际 ~21 fps；但那段占 RAM）
STREAM_RAM_MAX_MB="${CAM_STREAM_RAM_MAX_MB:-32}"   # ⭐ **硬顶**：一段最多占多少 MB（在 /run = 内存）
# ⭐ 帧时间戳（0.1a）：抓的时候加 --verbose，让它把**每帧的时间戳**吐进这份
#    🧪 那行长这样：cap dqbuf: 0 seq: 1 bytesused: 460800 ts: 751277.254099 field: Any (ts-monotonic, ts-src-eof)
#    ⚠️ 是**单调时基**（和 /proc/uptime 同一把尺子 ✓）· ⚠️ ts-src-eof = 帧**结束**的时刻
TS_FILE="${CAM_TS_FILE:-/run/camd/v4l2-verbose.txt}"
FRAME_TS_US=""       # 最近发布那一帧的时间戳（µs，单调）—— ⛔ 取不到就留空

# ── ⭐⭐ 模式（0.3）：**这台相机现在归谁用** ────────────────────────────
MODE_FILE="${CAM_MODE_FILE:-/run/camd/mode.txt}"
MODE="${CAM_MODE:-both}"                    # 代码默认 ✓（配置能覆盖 ⇒ D-023 那三层）
# ⚠️ **降级顺序**：不够用时**先舍哪条**（⭐ 这是【策略】，不是实现细节）
#    默认 human,algo = 先舍「人看」、保「算法」（算法那条喂决策 ⇒ 更安全相关）
#    ⛔ 但这是**用户的事**：改它只改这一处，而且它写进状态、被判据盯着 ✓
DEGRADE_ORDER="${CAM_DEGRADE_ORDER:-human,algo}"

# ── ⭐⭐ 「人看」那条路的成品：一张 JPEG（1.1b）────────────────────────
#   ⭐ 为什么要 JPEG：🧪 现在内联的是 **BMP（没压缩）**，半分辨率灰度就 ~103 KB ✗；
#      换成灰度 JPEG **7.2 KB**（小 14 倍 ✓，同一帧上比过 ✓）
#   ⚠️ 编码是**软件的**（`camjpeg`，CPU）—— 🧪 320×240 大约 **12–48 ms/帧** ⇒ 这是笔要算的账 ✓
#   ⚠️ 没有 `camjpeg` 这个可执行文件时：**什么都不产出**（⛔ 不编一个假的 ✓ 状态里也就没有那两个字段）
JPG="${CAM_JPG:-/run/camd/frame.jpg}"
JPG_BIN="${CAM_JPEG_BIN:-camjpeg}"
JPG_SCALE="${CAM_JPG_SCALE:-2}"       # 2 ⇒ 320×240（够看 + 便宜 ✓）
JPG_QUALITY="${CAM_JPG_QUALITY:-75}"
# ⭐ 「人看」那条在跑时，环的节拍可以**收紧**（不然 2 Hz 的流看着一顿一顿 ✓）
#   ⚠️ 代价要算清：收得多紧，**环自己的开销（~18 ms/拍）+ 每帧编码（~12–48 ms）**就乘几倍 ✓
LIVE_HZ="${CAM_LIVE_HZ:-6}"
JPG_BYTES=""; JPG_US=""       # 最近一次编码的账（⛔ 取不到就留空）
STREAM_TIMEOUT="${CAM_STREAM_TIMEOUT:-20}"
# ⚠️⚠️ 这两个**必须初始化**：`set -u` 下在函数里引用未定义的变量 = **脚本直接退出**
#    （🧪 2026-12-08 就这么崩过一次：加了 stream_chunk 却没初始化它用的这两个）
STREAM_FRAMES=0; STREAM_US=0
STREAM_PID=""        # 后台那支 v4l2-ctl（⭐ 它在流，主循环**不阻塞**）
STREAM_T0=""         # 这一段什么时候开的（µs）
STREAM_CAP=""        # 这一段最多几帧（按 RAM 硬顶算出来）
STREAM_TICK=0        # 发布了几拍（决定"多久扫一次亮度"）

# ── ⭐⭐ V2：把 `camcap` 接进【流】那条路（2026-12-13）────────────────────
#   ⭐ 第一性：这条路的上限就是**每拍起进程**（🧪 97–107 ms/拍 ⇒ ~5 帧/秒 那个天花板）。
#      ⇒ 只有**高帧率**那条路值得换架构。而「盯着看」按 1 fps / 5 秒一帧时**离天花板远着呢**
#      ⇒ 那条**不动** ✓（⛔ 别为了"统一"把本来够用又简单的那条也换掉）
#   ⭐ camcap 干的事：上游 v4l2-ctl 长命地流到 stdout，它从 **stdin** 读帧，
#      在一台进程里出「最新 raw + 灰度 JPEG + 状态」⇒ 每帧只剩纯计算（编码 ~4–15 ms ✓）
#   ⛔ **它不在就退回老办法**（老的每帧 fork 那套**留着** = 回退路 ✓）
CAP_BIN="${CAM_CAP_BIN:-camcap}"
CAP_JOB=""        # ⚠️ 管道那个作业号（收工要连它下面的两个孩子一起收 —— 见 cap_kill）
CAP_T0=""         # 这条流什么时候开的（µs）
CAP_TO=""         # timeout 的秒数（租约秒数 + 余量）
CAP_USED=0        # 这一程走的是不是 camcap 那条（1 = 是）
CAP_TIMEOUT_PAD="${CAM_CAP_TIMEOUT_PAD:-5}"

# ── ⭐⭐ 软件 AE（自适应曝光）：一个反馈环，不是"试几档挑最好" ──────────
#   ⚠️ 为什么不用 rkaiq：参考实现**量过** —— rkaiq 做白平衡/色彩矩阵/gamma/降噪，
#      但**不持续做曝光**（"启动时收敛一次，不叫自动曝光；从窗户走进走廊的机器人
#      会一直用着窗户的曝光"）。而且我们只取 **Y 平面**（灰度调试图），
#      色彩那一套对我们**根本用不上** → 装 rkaiq 是错的路。
#   ⭐ 参数是抄参考实现的（他们在同一颗芯片族上调过）：
#      目标亮度 90 · 死区 12% · 步进阻尼 0.6 · **先曝光后增益**（噪声顺序）。
TARGET_Y="${CAM_TARGET_Y:-90}"
DEADZONE="${CAM_DEADZONE:-0.12}"
AE_STEPS="${CAM_AE_STEPS:-6}"
# ⚠️ 曝光上限留余量：参考实现的教训是**曝光超过帧长会把帧时间拉长**
#    （3500 行悄悄把帧率砍到 15.1 fps）。到顶之后剩下的倍率交给增益。
EXP_MAX="${CAM_EXP_MAX:-3000}"
GAIN_MIN=256          # 256 = 1 倍（这颗传感器的增益是 256 基准）
GAIN_MAX="${CAM_GAIN_MAX:-30000}"

put()    { printf '%s\n' "$1" > "$2.tmp" && mv "$2.tmp" "$2"; }
status() { put "ts=$(date +%s%3N) $1" "$STATUS"; }
req_ts() { sed -n 's/^ts=\([0-9]*\).*/\1/p' "$REQ" 2>/dev/null | head -1; }

# ⭐ 读请求文件里的【某一个键】的值（同 audiod 那份的写法）——
#    ⚠️⚠️ 原来 camd **只有 req_ts**（它以前只需要读 ts + 一个写死的 cmd=snap）；
#    2026-12-08 加租约（要读 `secs` / `fps`）才需要它。
#    🧪 教训：**把一份写法抄进另一个脚本时，先数清它依赖了哪些函数** ——
#      我第一版直接用了 `req_get`，而 camd 里没有 ⇒ 它返回空 ⇒ 租约请求被当成"抓一帧" ✗
req_get() { tr ' ' '\n' < "$REQ" 2>/dev/null | sed -n "s/^$1=//p" | head -1; }

# ── ⭐⭐ 「这个环的账」：时序 / 低功耗那一栏 ─────────────────────────
#
#   ⭐ 这一套（字段名 · 时钟 · CPU 口径 · 校验）**和 `audiod` 那份一模一样** ——
#      照 [场景搭建-原则] 定的模板抄的，⛔ 不要在这儿另起一套写法。
#      字段名 = `robotd` trace 里的那几个（以后要开 trace 出口能直接搬）。
#
#   ⭐ **为什么要量**：camd 是**按需**守护 —— 它 99% 的时间"没人用它"，
#      所以**待机时它烧多少**才是这个模块的主要账（P4 那条：「待机那一条最值钱」）。
#
#   ⚠️⚠️ **写到另一个文件、而且不是每圈写**（三个理由都实测过）：
#     · 每圈写 `status.txt` 会把「最近一次抓帧」的信息**冲掉** ✗（那是页面在看的寄存器）
#     · 🧪 一次 `put()` 实测 **16 ms** ⇒ 每 0.5 秒写一次 = **再多烧 ~3% 的一个核**，
#       比它自己要量的那个 6.7% 还显眼（⭐「量开销」这件事自己会改被测对象）
#     · [09 · 五] 第 3 条：**没人看的状态就别写那么勤**
#     ⇒ 每 `LOOP_EVERY` 圈（默认 30 ≈ 15 秒）写一次，成本摊到 ~0.1% ✓
CYCLE_T0=""          # 这一圈的起点（µs）
CYCLE_CPU0=""        # 这一圈起点时的 CPU 账（µs，cgroup）
CYCLE_IDLE=0         # 这一圈里睡了多少（µs，**直接量的**）
CYCLE_N=0            # 跑到第几圈了（只是给人一个"它在动"的数）
CYCLE_SNAP=0         # ⭐ 这一圈**有没有抓帧** —— ⛔ 不标的话，抓帧那一圈的高账会被当成待机
PERIOD_US=""; WORK_US=""; IDLE_US=""; BUSY_PCT=""; CPU_PCT=""; CPU_SRC=""

# ⭐⭐ 读钟：**直接展开内建变量**，⛔ 不用「printf + 命令替换」——
#    命令替换会 **fork 一个子 shell**，那个开销**会落进 work_us 里** ✗
#    🧪 2026-12-08 实测：那样每圈多花 ~5-8 ms —— 对「待机就是主要账」的 camd 很显眼。
#    ⇒ 用法：**直接调用** clock_now，结果在 CLOCK_US 里（⛔ 别写成 x=$(clock_now)）
CLOCK_US=""
clock_now() {
    if [ -n "${EPOCHREALTIME:-}" ]; then
        CLOCK_US="${EPOCHREALTIME//[!0-9]/}"      # 去掉小数点 ⇒ 正好是 µs ✓
    else
        CLOCK_US=$(date +%s%6N)                   # 退路 —— 只有这一支才 fork
    fi
}

# ⭐ 这个服务自己的 CPU 账（含子进程：v4l2-ctl / dd / od / awk 都在同一个 cgroup）
#   ⚠️⚠️ `/proc/self/cgroup` **只读一次**，⛔ 别写成 `while read …; do :; done <`：
#      bash 5.2 在退出时那次"读空"的 read 会**把变量清空** ⇒ 路径退化成**根 cgroup**的文件
#      （它读得到！）⇒ 报出来的是**整机**的数，一个看着完全合理的假数 ✗
#      （🧪 2026-12-08 在 audiod 上真踩过，判据才因此加了「来源」那一层）
# ⭐ 这个服务自己的 CPU 账（含子进程：v4l2-ctl / dd / od / awk 都在同一个 cgroup）
#   ⚠️⚠️ `/proc/self/cgroup` **只读一次**，⛔ 别写成 while read 循环 ——
#      bash 5.2 在退出时那次「读空」的 read 会**把变量清空** ⇒ 路径退化成**根 cgroup** 的文件
#      （它读得到！）⇒ 报出来的是**整机**的数，一个看着完全合理的假数 ✗
#      （🧪 2026-12-08 在 audiod 上真踩过，判据才因此加了「来源」那一层）
#   ⭐ 用法：**直接调用** cpu_us_now ⇒ 结果在 CPU_NOW / CPU_SRC 两个全局里
#      （⛔ 别写成 read … < <(cpu_us_now)：进程替换会 fork，开销落进 work_us 里）
CPU_NOW=""
CPU_SRC=""
cpu_us_now() {
    local rel f k v
    CPU_NOW=""; CPU_SRC=""
    IFS= read -r rel < /proc/self/cgroup
    rel="${rel##*:}"                         # 去掉前面的 "0::" ⇒ 只剩路径
    f="/sys/fs/cgroup${rel}/cpu.stat"
    [ -r "$f" ] || return 0                  # 读不到就说读不到（⛔ 不编一个 0）
    while read -r k v; do
        if [ "$k" = usage_usec ]; then CPU_NOW="$v"; CPU_SRC="$rel"; return 0; fi
    done < "$f"
    return 0                                 # 没那个字段 ⇒ 说没有（⛔ 不编）
}

# ⭐ 把【上一圈】的账算出来（周期要等那一圈转完才成立，所以在这儿算）
account_cycle() {
    local t0="$1" c1="$2" p w cu
    PERIOD_US=""; WORK_US=""; IDLE_US=""; BUSY_PCT=""; CPU_PCT=""
    if [ -z "$CYCLE_T0" ]; then return 0; fi      # 第一圈没有上一圈 ⇒ 不报（⛔ 不编一个 0）
    p=$(( t0 - CYCLE_T0 ))
    w=$(( p - CYCLE_IDLE ))
    if [ "$p" -lt 0 ] || [ "$w" -lt 0 ] || [ "$p" -gt 3600000 ]; then
        echo "这一圈的时序算不出来（period=${p}µs work=${w}µs）—— 墙钟被跳了？**这几个数都不写**"
        return 0
    fi
    PERIOD_US="$p"; WORK_US="$w"; IDLE_US="$CYCLE_IDLE"
    [ "$p" -gt 0 ] && BUSY_PCT=$(( w * 100 / p ))
    if [ -n "$CYCLE_CPU0" ] && [ -n "$c1" ] && [ "$p" -gt 0 ]; then
        cu=$(( c1 - CYCLE_CPU0 ))
        [ "$cu" -ge 0 ] && [ "$cu" -le "$p" ] && CPU_PCT=$(( cu * 100 / p ))
    fi
    return 0
}

write_loop() {
    local line="ts=$(date +%s%3N) cycle=$CYCLE_N period_us=$PERIOD_US work_us=$WORK_US idle_us=$IDLE_US busy_pct=$BUSY_PCT"
    [ -n "$CPU_PCT" ] && line="$line cpu_pct=$CPU_PCT"
    [ -n "$CPU_SRC" ] && line="$line cpu_src=$CPU_SRC"
    # ⭐ **必须标出这一圈有没有抓帧** —— 抓帧那一圈的账**天然高**（要几秒），
    #    不标的话读者（和判据）会把它当成"待机就烧这么多" ✗
    line="$line snap=$CYCLE_SNAP"
    put "$line" "$LOOP"
}

# ⭐ 这一帧花了多久（µs）—— 量不到就**什么都不打**（⛔ 不编一个数），
#    读者（和判据）看到缺这个字段，就知道「这一帧的耗时没量到」。
snap_span() {
    [ -n "$1" ] || return 0
    clock_now
    printf ' snap_us=%s' "$(( CLOCK_US - $1 ))"
}

# ── ⭐⭐ 亮度统计（AE 和"画面有没有结构"都要它）────────────────────────
#
#   🧪 2026-12-08 改的，两个理由**都量过**：
#     · **慢**：老那种把 30 万字节**逐个转成文本**（`od -w1`，约 1 µs/字节）⇒ 实测 **0.37 s**
#     · ⚠️ **而且偏**：它抽的是每一行**固定的那 10 列** ⇒ 画面有竖向结构时就偏
#       （🧪 同一帧：它报 mean **97.4**，而全帧逐字节是 **94.3** —— 差 3%）
#   现在：**每 SCAN_ROW_STEP 行取【一整行】**（默认 8 ⇒ 60 行 / 480 行）——
#     行内**一个都不抽**（没有列偏）· 竖向铺满整幅（没有"只取顶部"那类偏）
#     🧪 同一帧：mean 94.6 · var 1710.4（真值 94.3 / 1710.5）✓ 几乎一模一样，**0.079 s**
#
#   ⚠️ 用 `python3 -S`：`-S` = 不跑 site 那套初始化 ⇒ 起一次从 **91 ms 降到 65 ms**
#      （⭐ 这个解释器启动就是它的大头，而**干活只占 ~10 ms**）
#   ⚠️⚠️ **留退路**：没有 python3 就回到老那条 od 路（慢 + 有列偏，但至少能用）——
#      ⭐ 而且**把"这次用的是哪条"打出来**（写进 status.txt 的 `scan=`）：
#      ⛔ 别让读者不知道那个 mean/var 是哪把尺子量的（同 cpu_src 那条纪律）
scan_y() {   # scan_y <文件> ⇒ 打一行：mean var 样本数 用了哪条
    local f="$1"
    if command -v python3 >/dev/null 2>&1; then
        if python3 -S -c '
import sys
f, W, H, step = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4])
raw = open(f, "rb").read(W * H)
n = s = q = 0
for y in range(0, H, step):
    for v in raw[y * W:(y + 1) * W]:
        n += 1; s += v; q += v * v
if n == 0:
    print("0 0 0 od"); sys.exit(0)
m = s / n
print("%.0f %.0f %d py%d" % (m, q / n - m * m, n, step))
' "$f" "$W" "$H" "$SCAN_ROW_STEP" 2>/dev/null; then
            return 0
        fi
        echo "python3 那条路没成（它没说话）—— 退回 od 那条" >&2
    fi
    # 退路：老那条（⚠️ 慢 + 有列偏）
    dd if="$f" bs="$W" count="$H" 2>/dev/null | od -An -tu1 -v -w1 \
        | awk 'NR % 64 == 1 { n++; s += $1; q += $1 * $1 }
               END { if (n == 0) { print "0 0 0 od"; exit }
                     m = s / n; printf "%.0f %.0f %d od", m, q / n - m * m, n }'
}

# ── ⭐⭐ 「盯着看」（租约）：按一个【有期限】的节奏连拍 ──────────────────
#
#   ⭐ 为什么是"租约"而不是"常开"：人要看的时候才开、**到点自己关** ——
#      正是用户那两条准则的落点：
#        · **事件优先**：有人要（请求）才开始，⛔ 不是常开
#        · **超时兜底**：**一定自停**（⛔ 防忘记关 —— 同 trace 那条 DEFAULT_TIMEOUT_MS）
#   ⭐ 频率**由消费方在请求里说**（`cmd=watch secs=… fps=…`）—— ⛔ camd 不写死一个常数；
#      上限钳在 **1 fps**（🧪 单帧机制的天花板 ~1.3 fps：每帧都要开关一次管线 0.34 s）
#   ⚠️ 默认 **0.2 fps（5 秒一帧）** —— 和**网页那条 5 秒刷新**对齐（⛔ 拍得再快也没人看，
#      除非页面也提速 ⇒ 那时在请求里把 fps 提上去）
#
#   ⚠️ 这一版是【单帧】连拍（每帧照旧开关一次管线）⇒ **"设备被占住"这事不存在**：
#      「抓一张」（`cmd=snap`）和租约**不冲突** ✓（每帧都是原子的一次抓）
#      ⭐ 表里那条"互斥"是给**流**那条路径预备的（流才会把管线一直占着）——
#      这一版**不需要**互斥（⛔ 表里那行要跟着改）
WATCH_END_US=""; WATCH_GAP_US=""; WATCH_NEXT_US=""
WATCH_FPS=""; WATCH_TOTAL_S=""; WATCH_FRAMES=0; WATCH_FAILED=0
WATCH_MODE=""; WATCH_FIRST=1                 # ⭐ mode=stream 时：第一件事先 snap 一次（做 AE）
# （流那段的账用 STREAM_FRAMES / STREAM_US —— 见上面配置那一段）

# ⭐ 把当前那一帧编成 JPEG（给「人看」那条用）
#   ⚠️ 先写 `.tmp` 再 `mv` ⇒ 读者永远看不到半张图 ✓（同状态文件的规矩 ✓）
#   ⚠️ 工具不在就**什么都不做**（状态里那两个字段也就没有 ✓ —— 读者看到缺字段 = "没这回事" ✓）
jpeg_publish() {
    JPG_BYTES=""; JPG_US=""
    command -v "$JPG_BIN" >/dev/null 2>&1 || return 0
    [ -s "$OUT" ] || return 0
    local line
    line=$("$JPG_BIN" "$OUT" "$W" "$H" "$JPG_SCALE" "$JPG_QUALITY" "$JPG.tmp" 2>/dev/null) || {
        rm -f "$JPG.tmp"
        return 0
    }
    mv "$JPG.tmp" "$JPG"
    JPG_BYTES=$(printf '%s\n' "$line" | sed -n 's/.*bytes=\([0-9]*\).*/\1/p')
    JPG_US=$(printf '%s\n' "$line" | sed -n 's/.*us=\([0-9]*\).*/\1/p')
    return 0
}

# ⭐ 模式的"配置寄存器"：启动写一行、`cmd=mode` 改它
#    ⚠️ `source=` 记的是**谁定的**（default=配置 / req=请求）—— 切换要**有记录** ✓
mode_write() {   # mode_write <default|req>
    put "ts=$(date +%s%3N) mode=$MODE source=$1 degrade=$DEGRADE_ORDER" "$MODE_FILE"
}

watch_write() {   # watch_write <state> [reason]
    local state="$1" reason="$2" left="" line
    clock_now
    if [ -n "$WATCH_END_US" ]; then left=$(( (WATCH_END_US - CLOCK_US) / 1000000 )); fi
    line="ts=$(date +%s%3N) state=$state"
    [ -n "$reason" ] && line="$line reason=$reason"
    [ -n "$WATCH_FPS" ] && line="$line fps=$WATCH_FPS secs=$WATCH_TOTAL_S gap_us=$WATCH_GAP_US"
    [ -n "$left" ] && line="$line ends_in_s=$left"
    line="$line frames=$WATCH_FRAMES failed=$WATCH_FAILED"
    # ⭐ 流那条额外报两样：**流了多少原始帧** + **有效 fps**
    #    （⛔ 有效 fps 是**量出来的**，不是请求里那个数 —— 请求里的 fps 对流没有意义）
    if [ "$WATCH_MODE" = stream ]; then
        local sfps="0"
        [ "$STREAM_US" -gt 0 ] && sfps=$(awk -v f="$STREAM_FRAMES" -v u="$STREAM_US" \
            'BEGIN{ printf "%.1f", f / (u / 1000000) }')
        line="$line mode=stream stream_frames=$STREAM_FRAMES stream_fps=$sfps"
    fi
    put "$line" "$WATCH"
}

watch_start() {   # watch_start <秒> <fps> <mode>（mode 空/其它 = snap；stream = 流）
    local secs="$1" fps="$2" mode="$3" req
    [ -n "$secs" ] || secs="$WATCH_DEF_S"
    [ -n "$fps" ] || fps="$WATCH_DEF_FPS"
    req="$fps"
    secs=$(awk -v s="$secs" -v d="$WATCH_DEF_S" -v m="$WATCH_MAX_S" \
        'BEGIN{ if (s+0 <= 0) s=d; if (s > m) s=m; printf "%d", s }')
    fps=$(awk -v f="$fps" -v d="$WATCH_DEF_FPS" -v m="$WATCH_MAX_FPS" \
        'BEGIN{ if (f+0 <= 0) f=d; if (f > m) f=m; printf "%.3f", f }')
    WATCH_GAP_US=$(awk -v f="$fps" 'BEGIN{ printf "%d", 1000000 / f }')
    WATCH_TOTAL_S="$secs"; WATCH_FPS="$fps"
    WATCH_FRAMES=0; WATCH_FAILED=0
    STREAM_FRAMES=0; STREAM_US=0; WATCH_FIRST=1
    WATCH_MODE=""
    CAP_USED=0
    if [ "$mode" = stream ]; then
        WATCH_MODE="stream"
        WATCH_GAP_US=0        # ⭐ 流是**一段接一段**（没有间隔）
        # ⭐ V2：人看那条改走 camcap（一台进程里出图）—— ⛔ 它不在就退回老那条 ✓
        if cap_available; then
            CAP_USED=1
            CAP_TO=$(( secs + CAP_TIMEOUT_PAD ))
        else
            echo "⚠️ 没有 $CAP_BIN ⇒ 人看那条退回老办法（每拍 fork 一次 camjpeg）：慢，但能用 ✓"
        fi
    fi
    clock_now
    WATCH_END_US=$(( CLOCK_US + secs * 1000000 ))
    WATCH_NEXT_US="$CLOCK_US"        # ⭐ 立刻抓第一帧（"点了就开始"）
    if [ "$WATCH_MODE" = stream ]; then
        if [ "$CAP_USED" = 1 ]; then
            echo "租约开始（**流** · $CAP_BIN）：${secs} 秒（在一台进程里出图；「每段 N 帧」那套不用了）"
        else
            echo "租约开始（**流**）：${secs} 秒 · 每段 ${STREAM_CHUNK} 帧（⭐ 能到多少看驱动给的边际）"
        fi
    else
        echo "租约开始：${secs} 秒 · ${fps} fps（请求里写的 $req；上限 $WATCH_MAX_FPS）"
    fi
    watch_write watching ""
}

watch_stop() {   # watch_stop <原因>（timeout = 自停 · manual = 人按停 · cap-died = camcap 那条自己退了）
    local reason="$1"
    # ⚠️⚠️ **一定要先杀后台那支**（camcap 那条也算）—— 不然租约结束了它还在流 ✗
    cap_kill
    stream_kill
    rm -f "$STREAM_FILE.tmp"
    WATCH_END_US=""; WATCH_NEXT_US=""
    watch_write idle "$reason"
    echo "租约结束（$reason）：这一程抓了 $WATCH_FRAMES 帧（失败 $WATCH_FAILED）"
}

snap() {
    local snap_t0
    SNAP_OK=0          # ⭐ 给调用方看的（租约要数"成了几帧、废了几帧"）
    clock_now; snap_t0="$CLOCK_US"   # ⭐ 这一帧从这一刻算起（下面写进 status.txt 的 snap_us）
    status "state=capturing"

    # ── ⭐⭐ 软件 AE：抓住一帧 → 量平均亮度 → 按【割线法】调增益 → 再来 ──
    #   收敛判据是**平均亮度落在目标附近**（不是"方差够大"——那是"有没有结构"，
    #   是另一回事：一片死黑也有方差，只是很小）。
    #   ⚠️ `pg`/`pm` 是"上一点"，割线法要用它算局部斜率 —— 必须初始化（`set -u` 下引用未定义变量会直接退出）
    local exp gain bytes mean var step=0 alpha=0.5 pg="" pm="" scan_n="" scan_way=""
    exp=$(v4l2-ctl -d "$DEV" --get-ctrl=exposure 2>/dev/null | sed 's/.*: *//')
    gain=$(v4l2-ctl -d "$DEV" --get-ctrl=gain 2>/dev/null | sed 's/.*: *//')
    exp="${exp:-$EXP_MAX}"; gain="${gain:-256}"

    # ⭐ 噪声顺序：**先把曝光用满**（曝光长 = 噪声小），剩下的倍率才交给增益。
    #    ⚠️ 但不超过 EXP_MAX —— 曝光超过帧长会让驱动**悄悄拉长帧时间**（掉帧率）。
    if [ "$exp" -lt "$EXP_MAX" ]; then
        v4l2-ctl -d "$DEV" --set-ctrl="exposure=$EXP_MAX" >/dev/null 2>&1 || true
        exp="$EXP_MAX"
    fi

    while :; do
        step=$((step + 1))
        rm -f "$TS_FILE"
        if ! timeout 15 v4l2-ctl -d "$DEV" \
                --set-fmt-video="width=$W,height=$H,pixelformat=NV12" \
                --stream-mmap --stream-count=1 --stream-to="$OUT.tmp" --verbose \
                2> "$TS_FILE"; then
            rm -f "$OUT.tmp"
            # ⚠️ **把工具自己的原话留下来**（日志准则：报错只许说知道的事实、⛔ 不猜原因）
            echo "v4l2-ctl 失败了，它自己说：$(tail -1 "$TS_FILE" 2>/dev/null)"
            status "state=idle ok=0 error=capture-failed steps=$step$(snap_span "$snap_t0")"
            return
        fi
        FRAME_TS_US=""
        if _ts=$(frame_ts_of "$TS_FILE" 1); then FRAME_TS_US="$_ts"; fi
        jpeg_publish

        # ⭐ 亮度从【同一帧】里量 —— **不为了测光再开一次摄像头**。
        #    参考实现踩过这个坑：并行的第二个 v4l2-ctl 在驱动层抢资源，
        #    **间歇性地把整条 ISP 管线搞死**。
        # 抽样（每 64 个字节取 1 个）：30 万字节全喂 awk 是白费时间。
        read -r mean var scan_n scan_way < <(scan_y "$OUT.tmp")
        mean="${mean:-0}"; var="${var:-0}"

        # 收敛了（或步数用完）→ 这一帧就是要的
        if [ "$(awk -v m="$mean" -v t="$TARGET_Y" -v d="$DEADZONE" \
                 'BEGIN{print ((m-t)/t <= d && (t-m)/t <= d) ? 1 : 0}')" = 1 ] \
           || [ "$step" -ge "$AE_STEPS" ]; then
            break
        fi

        # ⭐⭐ 步进律：**增益是被压缩的，而且指数随工作点变**（实测过，见下），
        #    所以不能写死一个指数 —— 用【上一点和当前点】定出**局部斜率**（割线法）：
        #         α = log(亮度比) / log(增益比)      ← 自标定，不靠猜
        #        新增益 = 增益 × (目标/当前亮度)^(1/α)
        #    🧪 2026-12-01 实测（exposure=3000）：增益 256→30000 亮度 18.7→189.8，
        #       局部 α 从 **0.18**（低段几乎压死）一路变到 **0.73**（中段）再回 0.44（接近天花板）。
        #       ⚠️ 早先用固定的 ^0.6「阻尼」是**错的**：从很暗起步每步只走一点点，
        #          6 步爬到 60 就停了（目标 90）。
        if [ -n "$pm" ] && [ "${pm:-0}" -gt 0 ] && [ "$gain" -gt "${pg:-0}" ]; then
            alpha=$(awk -v m1="$mean" -v m0="$pm" -v g1="$gain" -v g0="$pg" 'BEGIN{
                      a = log(m1 / m0) / log(g1 / g0)
                      if (a < 0.25) a = 0.25
                      if (a > 1.5)  a = 1.5
                      printf "%.3f", a }')
        fi

        local ng
        ng=$(awk -v m="$mean" -v t="$TARGET_Y" -v g="$gain" -v a="$alpha" \
             -v gmin="$GAIN_MIN" -v gmax="$GAIN_MAX" 'BEGIN{
               if (m < 1) m = 1
               r = t / m
               if (r < 0.05) r = 0.05
               if (r > 20)   r = 20
               k = r ^ (1 / a)                 # 按局部指数放大
               ng = g * k
               if (ng > gmax) ng = gmax
               if (ng < gmin) ng = gmin
               printf "%d", int(ng + 0.5) }')

        # 增益已经到底还太亮 → 该降曝光了（这条平时用不上，但"亮房间"会撞上）
        if [ "$ng" = "$GAIN_MIN" ] && [ "$gain" = "$GAIN_MIN" ] && [ "$exp" -gt 1 ]; then
            local ne
            ne=$(awk -v e="$exp" -v r="$(awk -v t="$TARGET_Y" -v m="$mean" 'BEGIN{print t/m}')" \
                 'BEGIN{ n = e * r; if (n < 1) n = 1; printf "%d", int(n + 0.5) }')
            v4l2-ctl -d "$DEV" --set-ctrl="exposure=$ne" >/dev/null 2>&1 || true
            exp="$ne"
            pg=""; pm=""          # 换了曝光，斜率作废，重新标定
            continue
        fi

        # ⚠️ 值没变就别写 —— 参考实现靠这条修掉过一个"卡在天花板上的写循环"
        if [ "$ng" = "$gain" ]; then
            break
        fi
        pg="$gain"; pm="$mean"      # 记下这一点：下一步用它算斜率
        v4l2-ctl -d "$DEV" --set-ctrl="gain=$ng" >/dev/null 2>&1 || true
        gain="$ng"
    done

    mv "$OUT.tmp" "$OUT"
    SNAP_OK=1          # ⭐ 到这儿才算成了（失败那几条出口留着 0）
    bytes=$(stat -c %s "$OUT" 2>/dev/null || echo 0)
    status "state=idle ok=1 w=$W h=$H bytes=$bytes mean=$mean var=$var gain=$gain exp=$exp steps=$step samples=$scan_n scan=$scan_way${FRAME_TS_US:+ frame_ts_us=$FRAME_TS_US}${JPG_BYTES:+ jpg_bytes=$JPG_BYTES}${JPG_US:+ jpg_us=$JPG_US}$(snap_span "$snap_t0")"
}

# ⭐ 启动时先把已有的请求号记下来，否则一重启就会把旧请求再执行一遍（同 audiod）
LAST_REQ=""
[ -f "$REQ" ] && LAST_REQ="$(req_ts)"

# ⚠️⚠️ `state=never` **不是 `state=idle`** —— "**还没抓过帧**"和"**抓帧失败**"是两件事。
#    🧪 原来这里写的是 `state=idle ok=0`，而 webd 那边的判据先命中 `ok==false` →
#       页面上显示成「抓帧失败：」（`error` 还是空的，看着像出了个说不清的故障）。
#    ⭐ 开机后 `/run` 是空的、摄像头又**按需**抓帧 —— 所以"没抓过"是**常态**，
#      它对应的状态是「未接入」（`State::Muted`），**不是「故障」**。
# ── ⭐⭐ 流一小段（把最新那一帧抠出来）────────────────────────────────
#
#   ⛔ 工具的限制：`v4l2-ctl` 把 N 帧**写进一个文件** ⇒ 只能【一段一段地流】，
#      每段结束后抠出**最后一帧**当"最新画面"（页面看到的永远是"刚刚那一帧" ✓）
#   ⭐ 效果：管子一直开着的那段时间里，**边际**只要 0.047 s/帧（🧪 ~21.5 fps），
#      只有"每段开头"要再付一次开关管线的钱（0.34 s）
#   ⚠️ 那一小段文件落在 /run（tmpfs）⇒ **占的是 RAM**（N=10 ⇒ 4.6 MB，用完就删 ✓）
# ⭐⭐ 一次流到底（0.2）：**后台开一段 → 主循环每拍发布最新帧 → 段结束收账**
#
#   ⚠️ 为什么后台跑：一段 ~2.7 秒，在前台等就把主循环**卡住**了
#      （租约超时判不了、画面刷不了、请求收不到）✗
#   ⚠️ 为什么发布取**倒数第二帧**：最后那帧**可能正写到一半** ✗（撕裂 = 看着像花屏）
#      ⇒ 取倒数第二帧 = **保证完整**（代价：晚一帧）
#   ⭐ `dd bs=帧大小 skip=N count=1` 是 **O(1) 定位**（不是从头扫）✓
#   ⚠️ 亮度扫描**不每拍做**（0.079 s × 2/s = 16% 一个核 ✗）⇒ 每 4 拍（~2 秒）一次
# ⭐ 取【第 seq 帧】的时间戳（µs，单调时基）—— 取不到就【失败】（⛔ 不编一个数）
frame_ts_of() {   # frame_ts_of <verbose 文件> <seq>
    local f="$1" s="$2" t
    [ -f "$f" ] || return 1
    t=$(awk -v s="$s" '
        { hit = 0
          for (i = 1; i <= NF; i++) if ($i == "seq:" && $(i+1)+0 == s) hit = 1
          if (hit) for (i = 1; i <= NF; i++) if ($i == "ts:") { print $(i+1); exit } }' "$f" 2>/dev/null)
    [ -n "$t" ] || return 1
    awk -v t="$t" 'BEGIN{ if (t <= 0) exit 1; printf "%d", t * 1000000 }' || return 1
}

stream_frames_of() {   # 那个文件里现在有几个【整帧】
    local n
    n=$(stat -c %s "$STREAM_FILE.tmp" 2>/dev/null || echo 0)
    printf '%s' $(( n / FRAME_BYTES ))
}

stream_start_chunk() {
    local cap
    cap=$(( STREAM_RAM_MAX_MB * 1024 * 1024 / FRAME_BYTES ))
    [ "$cap" -lt 1 ] && cap=1
    STREAM_CAP="$STREAM_CHUNK"
    if [ "$STREAM_CAP" -gt "$cap" ]; then
        STREAM_CAP="$cap"
        echo "这一段按 RAM 硬顶砍到 ${STREAM_CAP} 帧（上限 ${STREAM_RAM_MAX_MB} MB）"
    fi
    rm -f "$STREAM_FILE.tmp"
    clock_now; STREAM_T0="$CLOCK_US"
    rm -f "$TS_FILE"
    # ⚠️ 加了 --verbose 之后：**帧数据照样进那个文件** ✓，每帧那行进 stderr ⇒ 收进 TS_FILE ✓
    timeout "$STREAM_TIMEOUT" v4l2-ctl -d "$DEV" \
        --set-fmt-video="width=$W,height=$H,pixelformat=NV12" \
        --stream-mmap --stream-count="$STREAM_CAP" --stream-to="$STREAM_FILE.tmp" --verbose \
        2> "$TS_FILE" &
    STREAM_PID=$!
}

stream_publish_latest() {   # 把"最新的【完整】帧"摆到 $OUT（成功看返回值）
    local have
    have=$(stream_frames_of)
    [ "$have" -ge 2 ] || return 1
    if ! dd if="$STREAM_FILE.tmp" bs="$FRAME_BYTES" skip=$((have - 2)) count=1 \
            of="$OUT.tmp" 2>/dev/null; then
        rm -f "$OUT.tmp"; return 1
    fi
    [ -s "$OUT.tmp" ] || { rm -f "$OUT.tmp"; return 1; }
    mv "$OUT.tmp" "$OUT"
    # ⭐ 发布的是【倒数第二帧】⇒ seq = (have-2) + 1（seq 从 1 起 ✓）
    FRAME_TS_US=""
    if _ts=$(frame_ts_of "$TS_FILE" "$((have - 1))"); then FRAME_TS_US="$_ts"; fi
    return 0
}

stream_kill() {   # ⚠️ 收工一定要调（不然租约结束了它还在流 ✗）
    if [ -n "$STREAM_PID" ]; then
        kill "$STREAM_PID" 2>/dev/null
        wait "$STREAM_PID" 2>/dev/null
        STREAM_PID=""
    fi
}

# ── ⭐⭐ V2：camcap 那条的三个函数 ─────────────────────────────────────
#
#   ⭐ 它和 camd 的分工：`/dev/video0` 归上游 `v4l2-ctl`（长命地流到 stdout），
#      camcap 从 stdin 读帧。⛔ **这一段里 camd 不碰相机、也不写 status.txt**
#      —— 一个文件一个写者 ✓（camd 只**读**它那份状态来收账 ✓）
cap_available() { command -v "$CAP_BIN" >/dev/null 2>&1; }

# ⭐ 起它（🧪 这条形状就是上个窗口量出「原始帧 20.5 fps · 出图 ~10 fps」的那条 ✓）
#    ⚠️⚠️ 收工**不能只 kill 那个作业号**：管道里那两个是**作业的子进程**，
#       杀了作业它俩会被 init 收养、继续占着设备并烧电 ✗ ⇒ 先 pkill -P 杀孩子、再杀作业 ✓
#    ⭐ 自愈：上游挂了 ⇒ camcap 读到 EOF 自己退 ✓；camcap 挂了 ⇒ 上游拿到 EPIPE 也退 ✓
#    ⚠️ `timeout` 只是**兜底**（租约秒数 + 余量）：万一 camd 被 kill -9，也得有个上限
cap_start() {
    rm -f "$TS_FILE"
    clock_now; CAP_T0="$CLOCK_US"
    { timeout "$CAP_TO" v4l2-ctl -d "$DEV" \
        --set-fmt-video="width=$W,height=$H,pixelformat=NV12" \
        --stream-mmap --stream-to=- --verbose 2> "$TS_FILE" \
      | "$CAP_BIN" "$W" "$H" "$OUT" "$JPG" "$STATUS" "$JPG_SCALE" "$LIVE_HZ" "$JPG_QUALITY" "$TS_FILE"
    } &
    CAP_JOB=$!
    echo "人看那条改走 $CAP_BIN：出图上限 ${LIVE_HZ}/秒（老那条是每拍 fork 一次 camjpeg）"
}

cap_kill() {   # ⚠️ 收工一定要调（不然租约结束了它还在流：占着设备、烧着电 ✗）
    [ -n "$CAP_JOB" ] || return 0
    if command -v pkill >/dev/null 2>&1; then pkill -P "$CAP_JOB" 2>/dev/null; fi
    kill "$CAP_JOB" 2>/dev/null
    wait "$CAP_JOB" 2>/dev/null
    CAP_JOB=""
    return 0
}

# ⭐ 设备只有一个主人：老家那条流 或 camcap 在跑 ⇒ 「抓一张」要拒收
cam_busy() {
    if [ -n "$STREAM_PID" ] && kill -0 "$STREAM_PID" 2>/dev/null; then return 0; fi
    if [ -n "$CAP_JOB" ] && kill -0 "$CAP_JOB" 2>/dev/null; then return 0; fi
    return 1
}

# ⭐ 收账：从 camcap 自己写的那份状态里读 `frames=`，并折算成 watch.txt 要的
#    `stream_frames=` / `stream_fps=`（⭐ 复用 watch_write 那套写法 ⇒ ⛔ 不另起一套）
#    ⚠️ 取键**按键整词取**（tr 切词 + sed 锚 ^）—— ⛔ 别用贪婪 sed：
#       "同一行后面还有 stream_frames=" 那个坑上个窗口刚栽过 ✗
cap_stats() {
    local n
    STREAM_FRAMES=0; STREAM_US=0
    [ -s "$STATUS" ] || return 0
    n=$(tr ' ' '\n' < "$STATUS" 2>/dev/null | sed -n 's/^frames=//p' | head -1)
    [ -n "$n" ] || return 0
    STREAM_FRAMES="$n"
    clock_now
    if [ -n "$CAP_T0" ] && [ "$CLOCK_US" -gt "$CAP_T0" ]; then
        STREAM_US=$(( CLOCK_US - CAP_T0 ))
    fi
    return 0
}

stream_finish_chunk() {   # 收一段的账 —— ⚠️ 只在它【已经退出】时调
    local n t1 bytes
    [ -n "$STREAM_PID" ] || return 0
    wait "$STREAM_PID" 2>/dev/null
    STREAM_PID=""
    n=$(stream_frames_of)
    clock_now; t1="$CLOCK_US"
    if [ "$n" -ge 1 ]; then
        STREAM_FRAMES=$((STREAM_FRAMES + n))
        STREAM_US=$((STREAM_US + t1 - STREAM_T0))
        dd if="$STREAM_FILE.tmp" bs="$FRAME_BYTES" skip=$((n - 1)) count=1 \
           of="$OUT.tmp" 2>/dev/null && mv "$OUT.tmp" "$OUT"
        read -r mean var scan_n scan_way < <(scan_y "$OUT")
        bytes=$(stat -c %s "$OUT" 2>/dev/null || echo 0)
        FRAME_TS_US=""
        if _ts=$(frame_ts_of "$TS_FILE" "$n"); then FRAME_TS_US="$_ts"; fi
        jpeg_publish
        status "state=idle ok=1 cam_mode=$MODE stream=1 w=$W h=$H bytes=$bytes mean=$mean var=$var chunk_frames=$n samples=$scan_n scan=$scan_way chunk_us=$(( t1 - STREAM_T0 ))${FRAME_TS_US:+ frame_ts_us=$FRAME_TS_US}${JPG_BYTES:+ jpg_bytes=$JPG_BYTES}${JPG_US:+ jpg_us=$JPG_US}"
    else
        status "state=idle ok=0 error=stream-empty"
        WATCH_FAILED=$((WATCH_FAILED + 1))
    fi
    rm -f "$STREAM_FILE.tmp" "$OUT.tmp"
}

# ⭐ 启动时先写一次「还没抓过帧」—— ⚠️⚠️ **这一行不能少**：
#    🧪 2026-12-08 我在重写主循环时**把它一起替换掉了** ⇒ 一重启就没有 `status.txt`，
#    面板看不到"未接入"、判据还会报 ❌（⭐ 是"重写循环顺手带走一行"这类错）
status "state=never ok=0 note=还没抓过帧"
# ⭐ 租约那个文件也**启动就写一行**（⛔ 别让它"没有"）—— 读者才分得清
#    "**还没跑过租约**"和"**文件怎么没了**"（🧪 上一轮就是栽在"文件没了"上）
watch_write idle never
mode_write default

# ⚠️ 兜底：脚本一退出就把后台那支流收掉（systemd 也会杀整个 cgroup，但⛔ 别指望它）
trap 'stream_kill; cap_kill' EXIT

# ⭐⭐ 主循环 —— ⛔ **不是照 audiod 每圈都写**：这里**每圈只把账算在内存里**，
#    每 LOOP_EVERY 圈（默认 30 ≈ 15 秒）才落一次盘（三个理由见上面「这个环的账」那段）。
while :; do
    # ── 圈首：把**上一圈**的账算出来（这一圈要是该写就写），再开这一圈 ──
    clock_now; NOW_US="$CLOCK_US"
    # ⚠️⚠️ **别写成 NOW_CPU=$(cpu_us_now)** —— 命令替换把它扔进**子 shell**，
    #    函数里那个「来源」（cpu_src）就传不出来了（🧪 audiod 上真栽过，判据当场拒绝那个数）
    cpu_us_now; NOW_CPU="$CPU_NOW"     # ⭐ 直接调用 ⇒ 来源 CPU_SRC 也一起拿到了
    account_cycle "$NOW_US" "$NOW_CPU"
    CYCLE_T0="$NOW_US"
    CYCLE_CPU0="$NOW_CPU"
    CYCLE_IDLE=0
    CYCLE_N=$((CYCLE_N + 1))
    if [ -n "$PERIOD_US" ] && [ $((CYCLE_N % LOOP_EVERY)) -eq 0 ]; then write_loop; fi

    # ── 这一圈要干的活 ①：看一眼请求文件（⭐ 这一眼就是待机那 ~4% 的来源）──
    CYCLE_SNAP=0
    cur="$(req_ts)"
    if [ -n "$cur" ] && [ "$cur" != "$LAST_REQ" ]; then
        LAST_REQ="$cur"
        case "$(req_get cmd)" in
        watch)
            # ⚠️ **algo 模式下拒收** —— 这台相机现在归算法用 ⇒ 人那条先不开
            #    （⛔ 这不是走过场：模式得**真的**管住点东西 ✓）
            if [ "$MODE" = algo ]; then
                echo "⛔ 现在是 algo 模式（相机归算法用）—— 「盯着看」先不开；要看得切回 human/both"
            else
                watch_start "$(req_get secs)" "$(req_get fps)" "$(req_get mode)"
            fi
            ;;
        mode)
            # ⚠️ 用 `value=` 这个键（⛔ 别复用 `mode=` —— 会和 watch 的 mode= 撞车 ✗）
            _m="$(req_get value)"
            case "$_m" in
                human|algo|both)
                    MODE="$_m"
                    echo "模式切到：$_m（降级顺序仍按 $DEGRADE_ORDER）"
                    # ⚠️ 切到 algo ⇒ **正在跑的人看那条要停**（⛔ 不然模式是句空话）
                    if [ "$MODE" = algo ] && [ -n "$WATCH_END_US" ]; then
                        echo "⚠️ 切到 algo：把在跑的租约停掉（人看那条不归它了）"
                        watch_stop manual
                    fi
                    mode_write req
                    ;;
                *) echo "⛔ 模式不认识：${_m:-（空）}（只认 human / algo / both）" ;;
            esac
            ;;
        stop)
            if [ -n "$WATCH_END_US" ]; then watch_stop manual
            else echo "收到停止，但没在租约里（请求号 $cur）"; fi
            ;;
        *)
            # ⚠️ **流在跑时拒收"抓一张"** —— 设备只有一个主人（老家那条流 或 camcap 占着它）✗
            if cam_busy; then
                echo "⚠️ 流正在跑（老家那条或 camcap），这一下「抓一张」先跳过（要抓就先「停止看」）"
            else
                echo "收到请求：抓一帧（请求号 $cur）"
                CYCLE_SNAP=1
                snap
            fi
            ;;
        esac
    fi

    # ── 这一圈要干的活 ②：租约（盯着看）—— 到点了抓一帧；**到期就自己停** ──
    #    ⭐ 超时兜底：到点自停（⛔ 防忘记关）；⛔ 不靠"人记得关"
    #    ⚠️ 排下一帧用**【上一帧的应到时刻 + 间隔】**（不漂）：
    #       如果那一帧本来就抓得慢、已经过点了，就**重新对齐**（⛔ 不追赶、不补拍）
    if [ -n "$WATCH_END_US" ]; then
        clock_now
        if [ "$CLOCK_US" -ge "$WATCH_END_US" ]; then
            watch_stop timeout
        elif [ "$CLOCK_US" -ge "$WATCH_NEXT_US" ]; then
            CYCLE_SNAP=1
            if [ "$CAP_USED" = 1 ]; then
                # ── camcap 那条：camd 这一拍**只做两件事**（活都在它里面 ✓）──
                #    ① 起它 —— ⚠️ 起之前先做一次普通 snap，把**软件 AE 先收敛好**
                #       （⛔ 不收敛就流：出来的是过曝/全黑的画面 —— 同老那条流路径的做法 ✓）
                #    ② 收它的账 —— 判据要 watch.txt 里的 `mode=stream` + `stream_fps` ✓
                #       ⛔ camd 这一拍**不写 status.txt**（那是 camcap 的活：一个文件一个写者 ✓）
                if [ -z "$CAP_JOB" ]; then
                    if [ "$WATCH_FIRST" = 1 ]; then
                        snap
                        WATCH_FIRST=0
                        WATCH_FRAMES=$((WATCH_FRAMES + 1))
                    fi
                    cap_start
                elif ! kill -0 "$CAP_JOB" 2>/dev/null; then
                    # ⚠️ 它自己退了（上游挂了 / 设备出错）⇒ 这一程就到这儿，
                    #    ⛔ 不假装还在看 —— 原因写进 watch.txt（reason=cap-died ✓）
                    echo "⚠️ camcap 那支管道退出了（上游或它自己先走）—— 这一程到此"
                    watch_stop cap-died
                else
                    CYCLE_SNAP=1
                    cap_stats
                    WATCH_FRAMES="$STREAM_FRAMES"
                    STREAM_TICK=$((STREAM_TICK + 1))
                    # ⚠️ 状态文件每 4 拍写一次（一次 put ≈ 16 ms；页面 5 秒才刷一次 ✓）
                    if [ $((STREAM_TICK % 4)) -eq 0 ]; then watch_write watching ""; fi
                fi
            elif [ "$WATCH_MODE" = stream ]; then
                # ⭐ 流：**后台一段段地流**，主循环只做两件事：
                #    ① 正在流 —— 每拍把最新的一帧完整帧发布出去（画面才新鲜 ✓）
                #    ② 这一段完了 —— 收账，**立刻开下一段**（gap=0 ⇒ 段与段之间不空转）
                if [ -n "$STREAM_PID" ] && kill -0 "$STREAM_PID" 2>/dev/null; then
                    CYCLE_SNAP=1
                    if stream_publish_latest; then
                        WATCH_FRAMES=$((WATCH_FRAMES + 1))
                        STREAM_TICK=$((STREAM_TICK + 1))
                        jpeg_publish          # ⭐ 「人看」那条的成品（每拍一张 ✓）
                        # ⚠️⚠️ 这两样是**每一拍都要付的钱**，而它们**没人看那么勤** ⇒ 摊开做：
                        #    🧪 量出来的账：周期 = 工作 125 ms + 睡 250 ms ⇒ 只有 2.6 张/秒 ✗
                        #    ① 状态文件（一次 put ≈ 16 ms）⇒ 每 4 张写一次（页面 5 秒才刷 ✓）
                        #    ② 亮度扫描（79 ms）⇒ 每 16 拍（~4 秒）一次 ✓
                        if [ $((STREAM_TICK % 4)) -eq 0 ]; then
                            watch_write watching ""
                        fi
                        if [ $((STREAM_TICK % 16)) -eq 0 ]; then
                            read -r mean var scan_n scan_way < <(scan_y "$OUT")
                            status "state=idle ok=1 cam_mode=$MODE mode=stream w=$W h=$H bytes=$FRAME_BYTES mean=$mean var=$var samples=$scan_n scan=$scan_way live=1${FRAME_TS_US:+ frame_ts_us=$FRAME_TS_US}${JPG_BYTES:+ jpg_bytes=$JPG_BYTES}${JPG_US:+ jpg_us=$JPG_US}"
                        fi
                    fi
                else
                    stream_finish_chunk
                    # ⚠️ 第一段之前先做一次普通 snap —— 把 AE 收敛好，后面流出来的才不过曝/全黑
                    if [ "$WATCH_FIRST" = 1 ]; then
                        snap
                        WATCH_FIRST=0
                        WATCH_FRAMES=$((WATCH_FRAMES + 1))
                    fi
                    stream_start_chunk
                fi
            else
                if [ "$SNAP_OK" = 1 ]; then WATCH_FRAMES=$((WATCH_FRAMES + 1))
                else WATCH_FAILED=$((WATCH_FAILED + 1)); fi
                clock_now
                WATCH_NEXT_US=$(( WATCH_NEXT_US + WATCH_GAP_US ))
                [ "$WATCH_NEXT_US" -lt "$CLOCK_US" ] && WATCH_NEXT_US=$(( CLOCK_US + WATCH_GAP_US ))
            fi
            # ⚠️ 流模式下**不在这儿写**（它每 4 张自己写一次 ✓）—— 那一次 put ≈ 16 ms ✗
            [ "$WATCH_MODE" = stream ] || watch_write watching ""
        fi
    fi

    # ── 睡的这段**直接量**（⛔ 不拿 $SLEEP 去填：设 0.5 秒、实际可能 0.51）──
    clock_now; SLEEP_T0="$CLOCK_US"
    # ⭐ 「人看」那条在跑（流模式）⇒ 节拍收紧到 1/LIVE_HZ（不然 2 Hz 的流一顿一顿 ✓）
    #    ⚠️ 这一觉短了，环自己的开销 + 编码开销就按同样的倍数涨 —— ⛔ 别把它调得太小 ✓
    SLEEP_NOW="$SLEEP"
    if [ -n "$WATCH_END_US" ] && [ "$WATCH_MODE" = stream ]; then
        SLEEP_NOW=$(awk -v hz="$LIVE_HZ" 'BEGIN{ s = 1 / (hz > 0 ? hz : 4); printf "%.3f", s }')
    fi
    sleep "$SLEEP_NOW"
    clock_now; CYCLE_IDLE=$(( CLOCK_US - SLEEP_T0 ))
done
