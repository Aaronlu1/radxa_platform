#!/bin/sh
# resource-baseline.sh —— ⭐ **一张卡的资源基线**（CPU / 内存 / 唤醒 / 中断 / **SD 写入** / 温度 / 频率）
#
#   make resource                  # 采样默认 10 秒，打一张表
#   make resource SECS=30 JSON=1   # 30 秒；stdout 只出一个 JSON 对象（进证据目录用）
#
# ── 它是谁的判据（用户 2026-12-06："确定性能和资源消耗情况"）────────────
#   逐模块搭场景时**每个场景都要有一份基线**（[场景搭建-原则](../../docs/场景搭建-原则.md) 的 P1）。
#   量法固定成"**两次采样求差**"—— "占了多少"这种数**只有带时间窗才有意义**
#   （瞬时值会带偏；而唤醒/中断/写盘本来就是"每秒多少"）。
#
# ⚠️⚠️ **它不量功耗**（电流/功率）—— 那要 **PPK 那种硬件**（用户手里暂时没有，会单独补）。
#    这里量的是**软件看得到的开销**；JSON 里 `power_ma` 那一栏**留空**，
#    ⛔ 宁可空着也不编一个数（同"陈旧的 0"那条误解）。
#
# ⭐ **怎么减出"这个模块自己的账"**：先量 `base` 那张卡（只有观察窗 webd），
#    再量 `<模块>` 那张卡，**两个数相减** ⇒ 差值才是模块自己的（见原则 P1/P2）。
#
# ⚠️ 退出码：0 = 量到了 · 2 = 用法/环境 · **3 = 板子问不到**（⛔ "没测"不许说成"开销为 0"）

set -eu
cd "$(dirname "$0")/.." || exit 2

SECS=10
# ⚠️⚠️ **别写成 `JSON=""`** —— 那会把 `env JSON=1 …` 传进来的**覆盖掉** ✗
#    🧪 2026-12-06 真栽过：闭环第 ⑧ 步落下来的**是人看的表**，不是 JSON
JSON="${JSON:-}"
SETTLE=0          # ⛔ 固定睡眠：**默认不用**（见下面"事件优先"那段）—— 留着当显式兜底
SETTLE_MAX=30     # ⭐ 事件（等盘静下来）的**兜底超时**，秒
# ⭐ "静"的**阈值**：每秒写 ≤ 这么多扇区就算静（32 扇区 = 16 KB/秒）
#    ⚠️ 用阈值不用"完全相等" —— 盘上总有涓流，要求相等会白等（🧪 第一版等了 24 秒）
QUIET_SECTORS=${QUIET_SECTORS:-32}
IP="${BOARD:-}"
for a in "$@"; do
    case "$a" in
        --json)        JSON=1 ;;
        --secs=*)      SECS="${a#--secs=}" ;;
        --settle=*)    SETTLE="${a#--settle=}" ;;      # 显式要"睡固定几秒"（兜底/应急）
        --settle-max=*) SETTLE_MAX="${a#--settle-max=}" ;;
        [0-9]*)        SECS="$a" ;;
        -*)            echo "用法：sh tools/resource-baseline.sh [秒数] [--json] [--settle=N] [--settle-max=N] [板子IP]" >&2; exit 2 ;;
        *)             IP="$a" ;;
    esac
done
case "$SECS" in *[!0-9]*|"") echo "❌ 秒数要是个正整数：$SECS" >&2; exit 2 ;; esac
case "$SETTLE" in *[!0-9]*|"") echo "❌ --settle 要是个非负整数：$SETTLE" >&2; exit 2 ;; esac
case "$SETTLE_MAX" in *[!0-9]*|"") echo "❌ --settle-max 要是个非负整数：$SETTLE_MAX" >&2; exit 2 ;; esac

ENVF=cache/provision.env
[ -f "$ENVF" ] || { echo "❌ 读不到 $ENVF（板子地址在里面）" >&2; exit 2; }
# shellcheck disable=SC1091
. "$ENVF"
IP="${IP:-$STATIC_IP}"
U="${USER_NAME:-k}"
[ -n "$IP" ] || { echo "❌ 不知道板子地址" >&2; exit 2; }

# ── 板子那侧：两次快照，各打一行 `T0 key value` / `T1 key value` ──────────
#   ⚠️ **两次采样都在板上做**（不是拉两次 ssh）—— 免得网络抖动被算成"板上开销"
BOARD='
snap() {
    awk "/^cpu /{t=0; for(i=2;i<=NF;i++) t+=\$i; print \"cpu_total \" t; print \"cpu_idle \" \$5+\$6}" /proc/stat
    awk "/^ctxt /{print \"ctxt \" \$2}" /proc/stat
    awk "/^intr /{print \"intr \" \$2}" /proc/stat
    # ⚠️ /proc/diskstats 的列：#6 = 读扇区 · #10 = 写扇区
    # ⚠️⚠️ awk 的**每个 `$n` 都要转义**（这段在双引号里）—— 🧪 我第一版给 `\$10` 转了、
    #    却漏了 `\$3` ⇒ 程序变成 `/dev/mmcblk1==d{…}` ⇒ **静默取不到**（那一栏显示 `?`）
    dev=$(lsblk -no PKNAME "$(findmnt -no SOURCE /)" 2>/dev/null | head -1)
    [ -n "$dev" ] && awk -v d="$dev" "\$3==d{print \"sd_wr_sect \" \$10; print \"sd_rd_sect \" \$6}" /proc/diskstats
    for z in /sys/class/thermal/thermal_zone*; do
        [ -r "$z/temp" ] && echo "temp.$(basename "$z") $(cat "$z/temp")"
    done
    cp=/sys/devices/system/cpu/cpu0/cpufreq
    [ -r "$cp/scaling_cur_freq" ] && echo "freq.cur $(cat "$cp/scaling_cur_freq")"
    [ -r "$cp/cpuinfo_min_freq" ] && echo "freq.min $(cat "$cp/cpuinfo_min_freq")"
    [ -r "$cp/cpuinfo_max_freq" ] && echo "freq.max $(cat "$cp/cpuinfo_max_freq")"
    for i in wlan0 usb0; do
        [ -r "/sys/class/net/$i/statistics/rx_bytes" ] && {
            echo "link.$i.rx $(cat /sys/class/net/$i/statistics/rx_bytes)"
            echo "link.$i.tx $(cat /sys/class/net/$i/statistics/tx_bytes)"
        }
    done
    # 每个服务：CPU 时间（systemd 报的，**服务退出后也还在**）+ 真实 RSS/线程（读 /proc/<pid>）
    # ⚠️ **oneshot 服务的 MemoryCurrent/TasksCurrent 是 `[not set]`** —— 🧪 我第一版直接
    #    `int(m/1024)` ⇒ **打印成 0.0 MB**，看着像"不占内存" ✗（同"陈旧的 0"那类误解）
    # ⇒ 这边**只出原始值**，判"有没有数"交给宿主机那侧（⛔ 不在这儿编 0）
    for s in $SVCS; do
        pid=$(systemctl show -p MainPID --value "$s" 2>/dev/null || echo 0)
        cpu=$(systemctl show -p CPUUsageNSec --value "$s" 2>/dev/null || echo "")
        rss=""; thr=""
        if [ -n "$pid" ] && [ "$pid" != 0 ] && [ -r "/proc/$pid/status" ]; then
            rss=$(awk "/^VmRSS:/{print \$2}" "/proc/$pid/status")
            thr=$(awk "/^Threads:/{print \$2}" "/proc/$pid/status")
        fi
        echo "svc.$s.cpu_ns $cpu"
        [ -n "$rss" ] && echo "svc.$s.rss_kb $rss"
        [ -n "$thr" ] && echo "svc.$s.tasks $thr"
    done
    awk "{print \"load1 \" \$1}" /proc/loadavg
    awk "{print \"uptime \" \$1}" /proc/uptime
}
# ⭐ 服务清单**从场景文件读**（⛔ 不写死 —— 同 verify-card：判据跟着场景走）
SVCS=$(sed -n "s/^services=//p" /etc/radxa-platform/scenario 2>/dev/null | head -1 | tr "," " ")
[ -n "$SVCS" ] || SVCS="webd"

# ══ ⭐⭐ 采样**之前**：等"盘静下来"这个**事件**（⛔ 不是睡固定几秒）══════════
# 🧪 2026-12-06 真栽过：`make apply S=audio` 刚完就量，SD 写读到 **80 KB/s** ——
#    那是 **OTA 解包自己写的**（`tar` 往 `/` 写 22 个路径），**不是被测模块的**。
# ⚠️⚠️ **为什么"睡固定几秒"治不了**（用户 2026-12-06 指出）：根 fs 挂的是 **`commit=120`**
#    —— 内核攒着的脏页**最多能躺 120 秒**才落盘 ✗ ⇒ settle 短了会撞上回写、长了是白等，
#    而且**OTA payload 一变、回写量就变**，那个秒数还得跟着改 ✗（治标不治本）
# ⭐ 所以按"**事件优先、超时兜底**"（⭐ 这条是通用准则，见 01-准则与工作方式）：
#     ① `sync` 把脏页**现在**推下去 → ② 轮询写扇区：连续 2 次增量 ≤ 阈值 ⇒ 静了（事件）
#     ③ `SETTLE_MAX` 秒**只当兜底**：超了照量，但**如实说"没静下来"**
# ⚠️ 这一段**放在板上做**（一次 ssh 做完）—— 🧪 第一版在宿主机每秒 ssh 取一个数，
#    嵌套引号 + 往返开销 ⇒ **量了 25 秒还说没静**（而盘其实是静的 ✗）
if [ "__SETTLE__" -gt 0 ]; then
    echo "SETTLE_INFO 按你说的睡 __SETTLE__ 秒（固定睡眠 = 兜底手段）"
    sleep __SETTLE__
else
    sync 2>/dev/null || true
    _t0=$(date +%s); _prev=""; _quiet=0
    while :; do
        # ⚠️ awk 的程序用**双引号**（这段在 BOARD 的单引号串里 —— 用单引号会把串提前掐断 ✗）
        _cur=$(awk -v d="$(lsblk -no PKNAME "$(findmnt -no SOURCE /)" | head -1)" \
               "\$3==d{print \$10}" /proc/diskstats)
        if [ -n "$_cur" ] && [ -n "$_prev" ] && [ $(( _cur - _prev )) -le __QUIET__ ]; then
            _quiet=$((_quiet + 1)); [ "$_quiet" -ge 2 ] && break
        else
            _quiet=0
        fi
        _prev="$_cur"
        [ $(( $(date +%s) - _t0 )) -ge __SETTLE_MAX__ ] && break
        sleep 1
    done
    if [ "$_quiet" -ge 2 ]; then
        echo "SETTLE_INFO 静了（等了 $(( $(date +%s) - _t0 )) 秒）"
    else
        echo "SETTLE_INFO ⚠️ __SETTLE_MAX__ 秒还没静下来 —— 照量，但这个数里可能混着别人的写盘"
    fi
fi

snap | sed "s/^/T0 /"
sleep __SECS__
snap | sed "s/^/T1 /"
'

# ══ ⭐⭐ 采样**之前**：等"盘静下来"这个**事件**（⛔ 不是睡固定几秒）════════
#
# 🧪 2026-12-06 真栽过：`make apply S=audio` 刚完就量，SD 写读到 **80 KB/s** ——
#    那是 **OTA 解包自己写的**（`tar` 往 `/` 写 22 个路径），**不是被测模块的**。
#
# ⚠️⚠️ **为什么"睡固定几秒"治不了**（用户 2026-12-06 指出的）：这块卡的根 fs 挂的是
#     **`commit=120`** —— 内核攒着的脏页**最多能躺 120 秒**才落盘 ✗
#     ⇒ settle 短于 120 秒可能撞上那次回写；长于 120 秒就是白等；
#       而且**OTA payload 一变、回写量就变**，那个秒数还得跟着改 ✗（治标不治本）
#
# ⭐ 所以按"**事件优先、超时兜底**"来（⭐ 这条本身是条通用准则，见 01-准则与工作方式）：
#     ① `sync`：把脏页**现在**就推下去（不躺那 120 秒）
#     ② 轮询 `/proc/diskstats`：**连着两次采样都没写** ⇒ 认为"静了"（事件）
#     ③ `--settle-max`（默认 30 秒）**只当兜底**：超了也量，但**如实说"没静下来"**
# ⚠️⚠️ **进度话必须走 stderr** —— 🧪 我第一版打在 stdout，于是 `--json` 的 stdout
#    被"量 6 秒…"污染 ⇒ 下游 `json.load` 当场炸 ✗（正是我自己定的那条 --json 规矩）
printf '  量 %s 秒（两次采样求差）… ' "$SECS" >&2
set +e
RAW=$(printf '%s' "$BOARD" | \
      sed -e "s/__SECS__/$SECS/" -e "s/__SETTLE__/$SETTLE/" \
          -e "s/__SETTLE_MAX__/$SETTLE_MAX/" -e "s/__QUIET__/$QUIET_SECTORS/" | \
      ssh -o BatchMode=yes -o ConnectTimeout=8 "$U@$IP" 'sh -s' 2>&1)
rc=$?
set -e
if [ "$rc" != 0 ] || [ -z "$RAW" ]; then
    echo >&2
    echo "⚠️ 量不到（ssh 退出码 $rc）：$(printf '%s' "$RAW" | tail -1)" >&2
    echo "   ⛔ 这不是「开销为 0」—— 是**没测**" >&2
    exit 3
fi
echo "好了" >&2

# ⭐ 把板上那几行"等盘静下来"的话转成人看的（走 stderr，⛔ 不污染 JSON 的 stdout）
printf '%s\n' "$RAW" | sed -n 's/^SETTLE_INFO /  ⭐ 等盘静下来：/p' >&2

# ── 宿主机这侧：求差 + 排版（⭐ 算术只有一处；人看的走 stdout，`--json` 走 stdout 那一个对象）──
PY=$(cat <<'PYEOF'
import json, os, sys, time

mode = os.environ.get("RB_MODE", "human")
secs = float(os.environ.get("RB_SECS", "10"))
host = os.environ.get("RB_HOST", "?")

t0, t1 = {}, {}
for line in sys.stdin:
    line = line.rstrip("\n")
    if line[:3] in ("T0 ", "T1 "):
        k, _, v = line[3:].partition(" ")
        (t0 if line[0] == "T" and line[1] == "0" else t1)[k] = v

def num(d, k, cast=float):
    try:
        return cast(d[k])
    except (KeyError, TypeError, ValueError):
        return None

def delta(k, cast=float):
    a, b = num(t0, k, cast), num(t1, k, cast)
    return None if a is None or b is None else b - a

out = {
    "host": host, "secs": secs, "at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    # ⚠️ 功耗要硬件（PPK）—— **留空也不编数**
    "power_ma": None,
}
dt, di = delta("cpu_total"), delta("cpu_idle")
if dt:
    out["cpu_busy_pct"] = round(100.0 * (dt - (di or 0)) / dt, 1)
out["ctxt_per_s"] = round((delta("ctxt") or 0) / secs, 1)
out["intr_per_s"] = round((delta("intr") or 0) / secs, 1)
for key, name in (("sd_wr_sect", "sd_write_kbps"), ("sd_rd_sect", "sd_read_kbps")):
    d = delta(key)
    if d is not None:
        out[name] = round(d * 512.0 / 1024.0 / secs, 1)

svcs = {}
for k, v in t1.items():
    p = k.split(".")
    if len(p) == 3 and p[0] == "svc":
        svcs.setdefault(p[1], {})[p[2]] = num(t1, k, int)
for name, f in svcs.items():
    n0 = num(t0, "svc.%s.cpu_ns" % name, int) or 0
    n1 = num(t1, "svc.%s.cpu_ns" % name, int) or 0
    f["cpu_pct"] = round(100.0 * (n1 - n0) / (secs * 1e9), 2)
out["services"] = svcs
out["temp_mC"] = {k[5:]: num(t1, k, int) for k in t1 if k.startswith("temp.")}
out["freq_khz"] = {k[5:]: num(t1, k, int) for k in t1 if k.startswith("freq.")}
out["link_kbps"] = {}
for k in t1:
    if k.startswith("link.") and k.endswith(".rx"):
        iface = k[5:-3]
        if delta(k) is not None:
            out["link_kbps"][iface] = {
                "rx": round((delta(k) or 0) / 1024.0 / secs, 1),
                "tx": round((delta("link.%s.tx" % iface) or 0) / 1024.0 / secs, 1)}
out["uptime_s"] = num(t1, "uptime", int)
out["load1"] = num(t1, "load1")

if mode == "json":
    # ⭐ `--json`：stdout **只出这一个对象**（人看的那份走 stderr —— 见 loop.sh 的用法）
    print(json.dumps(out, ensure_ascii=False))
    sys.exit(0)

def line(label, val, unit=""):
    print("  %-14s %s%s" % (label, val, unit))

print()
print("  ══ 资源基线（%s 秒 · 板子 %s）══" % (int(secs), host))
line("CPU 忙", out.get("cpu_busy_pct", "?"), " %")
line("上下文切换", out.get("ctxt_per_s", "?"), " 次/秒")
line("中断", out.get("intr_per_s", "?"), " 次/秒")
line("⭐ SD 写", out.get("sd_write_kbps", "?"), " KB/秒  ← 低功耗那条准则盯的就是它")
line("SD 读", out.get("sd_read_kbps", "?"), " KB/秒")
t = out.get("temp_mC") or {}
if t:
    line("温度", " · ".join("%s %.1f°C" % (k, v / 1000.0) for k, v in list(t.items())[:4]))
f = out.get("freq_khz") or {}
if f:
    line("CPU 频率", "当前 %.0f MHz（%s~%s 可用）" % (
        (f.get("cur") or 0) / 1000.0, (f.get("min") or 0) / 1000.0, (f.get("max") or 0) / 1000.0))
print("  ── 各服务（这张卡装的）──")
for name in sorted(svcs):
    v = svcs[name]
    rss = v.get("rss_kb")
    # ⚠️ 没数就显示 `—`（⛔ 不显示 0.0：那会让"没测到"看着像"不占内存"）
    mem = "%.1f MB" % (rss / 1024.0) if rss is not None else "—（没在跑？）"
    print("    %-16s 内存 %-12s CPU %5.2f%% · 线程 %s"
          % (name, mem, v.get("cpu_pct", 0), v.get("tasks", "—")))
lk = out.get("link_kbps") or {}
if lk:
    print("  ── 链路（KB/秒）──")
    for i, v in lk.items():
        print("    %-8s ↓%s ↑%s" % (i, v.get("rx"), v.get("tx")))
print()
print("  ⚠️ **功耗（mA）这一栏要 PPK 那种硬件** —— 现在留空（⛔ 不编数）")
print("  ⭐ 要模块**自己的**账：拿这张卡减掉「base」那张卡（见 docs/场景搭建-原则.md）")
PYEOF
)
TMP=$(mktemp)
printf '%s' "$PY" > "$TMP"
printf '%s\n' "$RAW" | RB_MODE=$([ -n "$JSON" ] && echo json || echo human) \
    RB_SECS="$SECS" RB_HOST="$IP" python3 "$TMP"
rc=$?
rm -f "$TMP"
exit $rc
