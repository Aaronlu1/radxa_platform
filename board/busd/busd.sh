#!/bin/bash
# busd —— 舵机/IMU 总线的守护：**唯一碰 /dev/ttyS2 的进程**
#
# 现在只做一件事：周期读【机身 IMU（飞特 ID 200）】，写 /run/busd/imu.txt 给网页看。
#
# ⭐ 为什么要有它（而不是让 webd 自己去开串口）：
#   1. 读它要 **先设 1 Mbps**（`stty`）—— 那是"配设备"，不是"读文件"。
#      webd 的定位是只读 /proc 和 /sys、不碰设备、不起子进程。
#   2. ⭐ **这条总线上还挂着 15 个舵机**。以后要发动作指令，必须**有一个人独占它**，
#      否则两个进程交错着写，半双工线上就是一团噪声。
#      → 这个进程就是那个人。**别的地方不要直接开 /dev/ttyS2。**
#
# ── 输出格式（一行 key=value，和 tofd / audiod 一个形状）──────────
#   ts=<毫秒> ok=1 id=200 gx= gy= gz=（rad/s）
#            quat_zero=0 qx= qy= qz= qw=（传感器系四元数）
#            gxb= gyb= gzb=（重力方向，传感器系，单位向量）
#   失败时： ts=... ok=0 error=<no-answer | status-0x..>
#
# ── ⚠️ 一条抄来的、理由很硬的规矩 ────────────────────────────────
#   四元数三个 half 全 0 = **SFLP 还没写表** —— 那不是"姿态是原点"。
#   这时候【不更新文件】，保留上次好值：页面上宁可显示"3 秒前的读数"，
#   也不能显示一个**编出来的"直立"**。
#   （参考实现原话：否则下游会收到「明明姿势未知却报直立」这种最坏的谎。）
#
# ── 为什么是"睡-读-写"而不是常驻死循环 ───────────────────────────
#   低功耗是设计准则。页面上每 5 秒才刷新一次，采太快只是白耗电 ——
#   所以默认 **5 Hz**（`BUS_SLEEP=0.2`）。要更快就改这个值。

set -u

DEV="${BUS_DEV:-/dev/ttyS2}"
BAUD="${BUS_BAUD:-1000000}"
ID="${BUS_IMU_ID:-200}"
OUT="${BUS_OUT:-/run/busd/imu.txt}"
# ⭐ 舵机是**同一根总线上的邻居** —— 既然 busd 已经在读这条线，就顺手把它们也读上。
#    ⚠️ 但**不能跟 IMU 一样 5 Hz**：15 台舵机读一轮是 15 次事务，
#    半双工线上这就是在跟别人抢带宽。所以**每 N 个循环扫一次**（默认 0.5 Hz）。
PANEL="${BUS_PANEL:-/run/busd/servo-panel}"
SCAN_EVERY="${BUS_SCAN_EVERY:-10}"
# ⭐ **这台机器现在应该有哪些舵机** —— 是【配置事实】，不是代码事实。
#   默认是这块 HAT 全套 15 个（10-14 左腿 / 20-24 颈头嘴 / 30-34 右腿）。
#   ⚠️ 拆掉的（比如某条腿卸下来维修）**要从这张单子里去掉** ——
#      否则网页会把它报成"故障 · 缺 N 台"，那是**误报**：
#      "不在"和"坏了"是两件事，判据得先有个基准才知道该跟什么比。
#   （在 busd.service 的 Environment= 里改，见那里的注释。）
IDS="${BUS_SERVO_IDS:-10 11 12 13 14 20 21 22 23 24 30 31 32 33 34}"
SLEEP="${BUS_SLEEP:-0.2}"
SP="${BUS_SERVOPROBE:-/usr/local/bin/servoprobe}"

# 原子写：读者永远看不到写了一半的行（同 tofd / audiod）
put() { printf '%s\n' "$1" > "$OUT.tmp" && mv "$OUT.tmp" "$OUT"; }

# 只在【从来没成功过】的时候才写错误行 ——
# ⚠️ 成功过之后再失败，就保留上次好值（ts 会变旧，网页据此显示"数据 N 秒前"）
err() { printf 'ts=%s ok=0 id=%s error=%s\n' "$(date +%s%3N)" "$ID" "$1" > "$OUT.tmp" && mv "$OUT.tmp" "$OUT"; }

ok_once=0
n=0
while :; do
    line="$("$SP" imu "$DEV" "$BAUD" "$ID" 2>/dev/null || true)"

    case "$line" in
        *ok=1*quat_zero=0*)
            put "$line"; ok_once=1 ;;
        *ok=1*quat_zero=1*)
            : ;;                       # ⚠️ SFLP 还没写表 → 保留上次好值，什么都不做
        *)
            if [ "$ok_once" = 0 ]; then
                reason="$(printf '%s' "$line" | sed 's/.*error=//')"
                [ -n "$reason" ] || reason="servoprobe-没有输出"
                err "$reason"
            fi ;;
    esac

    # ── 每 SCAN_EVERY 个循环扫一次舵机（默认 0.5 Hz）──
    n=$((n + 1))
    if [ $((n % SCAN_EVERY)) -eq 0 ]; then
        # ⭐⭐ 现在拿的是**面板契约**（不是原始扫描结果）：
        #    `servoprobe panel` 里既有判据（Rust，有测试）又负责排版成契约，
        #    所以 **webd 那边一行舵机知识都没有** —— 它只会渲染。
        #    ⚠️ 读不到就【保留上一次】—— 一次读不到不代表设备不在（总线上会撞、会超时）。
        out="$("$SP" panel "$DEV" "$BAUD" $IDS 2>/dev/null || true)"
        if [ -n "$out" ]; then
            printf '%s\n' "$out" > "$PANEL.tmp" && mv "$PANEL.tmp" "$PANEL"
        fi
    fi

    sleep "$SLEEP"
done
