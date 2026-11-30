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

put()    { printf '%s\n' "$1" > "$2.tmp" && mv "$2.tmp" "$2"; }
status() { put "ts=$(date +%s%3N) $1" "$STATUS"; }
req_ts() { sed -n 's/^ts=\([0-9]*\).*/\1/p' "$REQ" 2>/dev/null | head -1; }

snap() {
    status "state=capturing"

    # ── ⭐ 曝光阶梯：这台机器上【没有跑 3A（rkaiq）】──────────────────
    #   所以 auto 曝光是不存在的，`gain` 默认停在最小值（256 = 1 倍），
    #   实测抓出来是 **mean 16 / var 0.3 = 一片死黑**（"抓帧成功"但什么也看不见）。
    #   → 于是自己爬一个小阶梯：**取第一档"有结构"的**（var ≥ 阈值），
    #     都不行就取最好的一档。代价是最多多抓 2 次（一次 0.34 秒）。
    #   ⚠️ 正规做法是跑 rkaiq 做 3A —— 那是另一件工程，先记着。
    #   格式：gain:exposure（gain 256 = 1 倍；exposure 单位是行）
    local ladder="256:1575 8000:4000 30000:4095"
    local best_var=-1 best_step="" best_mean=0 tries=0
    local g e bytes mean var

    for step in $ladder; do
        g="${step%%:*}"; e="${step##*:}"
        tries=$((tries + 1))
        v4l2-ctl -d "$DEV" --set-ctrl="gain=$g,exposure=$e" >/dev/null 2>&1 || true

        if ! timeout 15 v4l2-ctl -d "$DEV" \
                --set-fmt-video="width=$W,height=$H,pixelformat=NV12" \
                --stream-mmap --stream-count=1 --stream-to="$OUT.tmp" 2>/dev/null; then
            rm -f "$OUT.tmp"
            status "state=idle ok=0 error=capture-failed tries=$tries"
            return
        fi

        # Y 平面统计：**抽样**（每 64 个字节取 1 个）——
        # 30 万个字节全喂给 awk 是白费时间，抽样足够判断"有没有结构"。
        read -r mean var < <(dd if="$OUT.tmp" bs="$W" count="$H" 2>/dev/null \
            | od -An -tu1 -v -w1 \
            | awk 'NR % 64 == 1 { n++; s += $1; q += $1 * $1 }
                   END { if (n == 0) { print "0 0"; exit }
                         m = s / n; printf "%.0f %.0f", m, q / n - m * m }')
        mean="${mean:-0}"; var="${var:-0}"

        # 这一档更好就留着（比"第一个够格的"更稳：万一第一档就够格，就用它）
        if [ "$(awk -v a="$var" -v b="$best_var" 'BEGIN{print (a>b)?1:0}')" = 1 ]; then
            best_var="$var"; best_mean="$mean"; best_step="$step"
            mv "$OUT.tmp" "$OUT"
        else
            rm -f "$OUT.tmp"
        fi
        # 够格就别再爬了
        if [ "$(awk -v v="$var" -v t="$FLAT_VAR" 'BEGIN{print (v>=t)?1:0}')" = 1 ]; then
            break
        fi
    done

    bytes=$(stat -c %s "$OUT" 2>/dev/null || echo 0)
    status "state=idle ok=1 w=$W h=$H bytes=$bytes mean=$best_mean var=$best_var gain=${best_step%%:*} exp=${best_step##*:} tries=$tries"
}

# ⭐ 启动时先把已有的请求号记下来，否则一重启就会把旧请求再执行一遍（同 audiod）
LAST_REQ=""
[ -f "$REQ" ] && LAST_REQ="$(req_ts)"

status "state=idle ok=0 note=还没抓过帧"
while :; do
    cur="$(req_ts)"
    if [ -n "$cur" ] && [ "$cur" != "$LAST_REQ" ]; then
        LAST_REQ="$cur"
        echo "收到请求：抓一帧（请求号 $cur）"
        snap
    fi
    sleep "$SLEEP"
done
