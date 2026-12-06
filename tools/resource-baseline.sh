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
SETTLE=5          # ⭐ 采样前先等一会儿（见下面那条方法学规则）
# ⚠️⚠️ **别写成 `JSON=""`** —— 那会把 `env JSON=1 …` 传进来的**覆盖掉** ✗
#    🧪 2026-12-06 真栽过：闭环第 ⑧ 步落下来的**是人看的表**，不是 JSON
#    （别的脚本都是 `JSON="${JSON:-}"`，就这条漏了 —— 而闭环那个 `--json` 契约是"stdout 只出一个对象"）
JSON="${JSON:-}"
IP="${BOARD:-}"
for a in "$@"; do
    case "$a" in
        --json)     JSON=1 ;;
        --secs=*)   SECS="${a#--secs=}" ;;
        --settle=*) SETTLE="${a#--settle=}" ;;
        [0-9]*)     SECS="$a" ;;
        -*)         echo "用法：sh tools/resource-baseline.sh [秒数] [--json] [--settle=N] [板子IP]" >&2; exit 2 ;;
        *)          IP="$a" ;;
    esac
done
case "$SECS" in *[!0-9]*|"") echo "❌ 秒数要是个正整数：$SECS" >&2; exit 2 ;; esac
case "$SETTLE" in *[!0-9]*|"") echo "❌ --settle 要是个非负整数：$SETTLE" >&2; exit 2 ;; esac

# ⚠️⚠️ **先等机器静下来再量** —— 🧪 2026-12-06 真栽过：刚 `make apply` 完就量，
#    SD 写读到 **80 KB/s**（那是 **OTA 解包**写盘 ✗，不是被测模块的）；
#    等余波过去再量 ⇒ **0.0 KB/s** ✓
#    ⇒ 所以默认先静 5 秒；**刚做过 OTA/重启的**请显式给大一点（`--settle=20`）。
#    🔁 这条属于 P3 那个"每条数都要带条件"—— **机器的状态本身就是条件之一**。
if [ "$SETTLE" -gt 0 ]; then
    printf '  先静 %s 秒（躲开 OTA/启动的余波）… ' "$SETTLE" >&2
    sleep "$SETTLE"
    echo "好" >&2
fi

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
snap | sed "s/^/T0 /"
sleep __SECS__
snap | sed "s/^/T1 /"
'

# ⚠️⚠️ **进度话必须走 stderr** —— 🧪 我第一版打在 stdout，于是 `--json` 的 stdout
#    被"量 6 秒…"污染 ⇒ 下游 `json.load` 当场炸 ✗（正是我自己定的那条 --json 规矩）
printf '  量 %s 秒（两次采样求差）… ' "$SECS" >&2
set +e
RAW=$(printf '%s' "$BOARD" | sed "s/__SECS__/$SECS/" | \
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
