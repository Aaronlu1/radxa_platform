#!/bin/bash
# camd —— 摄像头的守护：**唯一碰 /dev/video0 的进程**
#
# ── 它做什么 ────────────────────────────────────────────────────
#   **按需**抓一帧（webd 写请求文件），落成：
#     /run/camd/frame.nv12   原始 NV12（Y 平面 + 交错 UV）
#     /run/camd/status.txt   一行 key=value：分辨率 / 字节数 / Y 平面统计
#   网页那边把 Y 平面画成灰度图（webd 负责转 BMP）—— **不转就看不见**，
#   而"看得见"正是这个平台存在的理由。
#
# ── 为什么是【按需】不是常开 ─────────────────────────────────────
#   低功耗是设计准则。要看一眼才抓一帧；抓一帧 640×480 只要 0.34 秒。
#   常开视频流会把 ISP 那条管线一直点着 —— 在电池供电的机器上没道理。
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
REQ="${CAM_REQ:-/run/webd/cam-req}"
SLEEP="${CAM_SLEEP:-0.5}"
# 和 webd 里那条判据同一个阈值（"画面里有没有结构"）—— 爬曝光阶梯时用它决定停不停
FLAT_VAR="${CAM_FLAT_VAR:-25}"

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

snap() {
    status "state=capturing"

    # ── ⭐⭐ 软件 AE：抓住一帧 → 量平均亮度 → 按【割线法】调增益 → 再来 ──
    #   收敛判据是**平均亮度落在目标附近**（不是"方差够大"——那是"有没有结构"，
    #   是另一回事：一片死黑也有方差，只是很小）。
    #   ⚠️ `pg`/`pm` 是"上一点"，割线法要用它算局部斜率 —— 必须初始化（`set -u` 下引用未定义变量会直接退出）
    local exp gain bytes mean var step=0 alpha=0.5 pg="" pm=""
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
        if ! timeout 15 v4l2-ctl -d "$DEV" \
                --set-fmt-video="width=$W,height=$H,pixelformat=NV12" \
                --stream-mmap --stream-count=1 --stream-to="$OUT.tmp" 2>/dev/null; then
            rm -f "$OUT.tmp"
            status "state=idle ok=0 error=capture-failed steps=$step"
            return
        fi

        # ⭐ 亮度从【同一帧】里量 —— **不为了测光再开一次摄像头**。
        #    参考实现踩过这个坑：并行的第二个 v4l2-ctl 在驱动层抢资源，
        #    **间歇性地把整条 ISP 管线搞死**。
        # 抽样（每 64 个字节取 1 个）：30 万字节全喂 awk 是白费时间。
        read -r mean var < <(dd if="$OUT.tmp" bs="$W" count="$H" 2>/dev/null \
            | od -An -tu1 -v -w1 \
            | awk 'NR % 64 == 1 { n++; s += $1; q += $1 * $1 }
                   END { if (n == 0) { print "0 0"; exit }
                         m = s / n; printf "%.0f %.0f", m, q / n - m * m }')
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
    bytes=$(stat -c %s "$OUT" 2>/dev/null || echo 0)
    status "state=idle ok=1 w=$W h=$H bytes=$bytes mean=$mean var=$var gain=$gain exp=$exp steps=$step"
}

# ⭐ 启动时先把已有的请求号记下来，否则一重启就会把旧请求再执行一遍（同 audiod）
LAST_REQ=""
[ -f "$REQ" ] && LAST_REQ="$(req_ts)"

# ⚠️⚠️ `state=never` **不是 `state=idle`** —— "**还没抓过帧**"和"**抓帧失败**"是两件事。
#    🧪 原来这里写的是 `state=idle ok=0`，而 webd 那边的判据先命中 `ok==false` →
#       页面上显示成「抓帧失败：」（`error` 还是空的，看着像出了个说不清的故障）。
#    ⭐ 开机后 `/run` 是空的、摄像头又**按需**抓帧 —— 所以"没抓过"是**常态**，
#      它对应的状态是「未接入」（`State::Muted`），**不是「故障」**。
status "state=never ok=0 note=还没抓过帧"
while :; do
    cur="$(req_ts)"
    if [ -n "$cur" ] && [ "$cur" != "$LAST_REQ" ]; then
        LAST_REQ="$cur"
        echo "收到请求：抓一帧（请求号 $cur）"
        snap
    fi
    sleep "$SLEEP"
done
