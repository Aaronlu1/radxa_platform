#!/bin/bash
# 标定：**曝光/增益 与 画面平均亮度** 的真实关系（在【板上】跑）
#
#   ssh k@<板子> 'bash -s' < board/camera/calib-exposure.sh
#
# ⭐ 为什么要有它：软件 AE 的步进律必须知道"拧一格，亮度变多少"。
#   ⚠️ 而我们发现**增益不是线性的** —— 实测 增益 256→8000（31 倍），
#      亮度只从 20 → 90（4.5 倍）→ 亮 ∝ 增益^0.44 左右。
#      按"线性"去步进，从很暗起步**永远爬不到目标**（AE 卡在中途）。
#   → 所以：**量出来，别猜**。这条脚本就是把这条曲线打出来。
#
# ⚠️ 它【独占摄像头】—— 跑之前先停 camd，跑完再拉起来。
#    （不这么做就会有两个进程抢 ISP 管线，间歇性地把管线搞死 —— 参考实现踩过。）

set -u
DEV="${CAM_DEV:-/dev/video0}"
W=640
H=480
EXP="${CALIB_EXP:-3000}"          # 固定曝光，只扫增益
GAINS="${CALIB_GAINS:-256 512 1024 2048 4096 8192 16384 30000}"

echo "== 固定 exposure=$EXP，扫 gain =="
echo "   gain      实测亮度(抽样均值)"
printf '   %-10s %s\n' "$EXP" "(exposure)"

sudo systemctl stop camd
trap 'sudo systemctl start camd' EXIT

prev=""
for g in $GAINS; do
    v4l2-ctl -d "$DEV" --set-ctrl="exposure=$EXP,gain=$g" >/dev/null 2>&1
    sleep 0.3                     # 给传感器一点时间把新值用上
    if ! timeout 15 v4l2-ctl -d "$DEV" \
            --set-fmt-video="width=$W,height=$H,pixelformat=NV12" \
            --stream-mmap --stream-count=1 --stream-to=/tmp/calib.nv12 2>/dev/null; then
        echo "   $g  抓帧失败"
        continue
    fi
    m=$(dd if=/tmp/calib.nv12 bs="$W" count="$H" 2>/dev/null \
        | od -An -tu1 -v -w1 | awk 'NR%64==1{n++;s+=$1} END{printf "%.1f", s/n}')
    ratio=""
    if [ -n "$prev" ]; then
        ratio=$(awk -v a="$m" -v b="$prev" -v ga="$g" -v gb="${prev_g:-1}" \
                'BEGIN{ if (a<=0 || b<=0) { print ""; exit }
                        printf "  亮度×%.2f  而增益×%.2f  → 指数 α≈%.2f", a/b, ga/gb, log(a/b)/log(ga/gb) }')
    fi
    printf '   %-10s %6s%s\n' "$g" "$m" "$ratio"
    prev="$m"; prev_g="$g"
done

echo
echo "⭐ 怎么读这张表："
echo "   · 如果 α ≈ 1  → 亮度与增益成正比（线性），步进律用 ratio 就行"
echo "   · 如果 α < 1  → 增益被压缩了，步进要**放大**：ratio^(1/α)"
echo "     我们实测是 α≈0.44 → 步进要用 ratio^2.3（否则从很暗起步爬不到目标）"
echo "   · 顺便看：到多少增益之后**再加也不亮了**（那就是这颗传感器的天花板）"
