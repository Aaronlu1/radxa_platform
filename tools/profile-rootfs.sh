#!/bin/sh
# 镜像画像 —— 把一个 rootfs 提炼成一份【可 diff 的键值对】
#
# 用法：  sh tools/profile-rootfs.sh <rootfs.ext4> [标签]
#
# ⚠️ 不用 root、不用 mount（用 debugfs 直接读）。
#
# 为什么要做成"画像"而不是"报告"：
#   要比两个镜像，**diff 两份画像**比"人眼看两份报告"准得多 ——
#   人眼会漏，diff 不会。这也是"vendor vs mainline 差在哪"最直接的量法。
#
# ⚠️ debugfs 的坑：`ls` 的输出是 `<inode> <mode> <名字>` **三元组**，不是纯名字。
#    直接 tr ' ' '\n' 会把 inode 号当成名字（踩过）。

set -u
R="${1:-}"
TAG="${2:-$(basename "${R:-.}")}"
[ -f "${R:-}" ] || { echo "用法：sh $0 <rootfs.ext4> [标签]" >&2; exit 2; }

raw()  { debugfs -R "$1" "$R" 2>/dev/null; }

# ⭐ 从 debugfs 的 ls 输出里正确地取出【名字】（每 3 个 token 一个名字）
names() { raw "$1" | awk '{for(i=3;i<=NF;i+=3) printf "%s\n", $i}'; }

# 取文件内容里某个 key= 后面的值（只按【第一个】= 切）
val() { raw "cat $1" | awk -F= -v k="$2" '$1==k{sub(/^[^=]*=/,""); print; exit}'; }

kv() { printf '%-22s %s\n' "$1" "${2:-}"; }

echo "########## $TAG ##########"

# ── 发行版 ──────────────────────────────────────────────────────
kv DISTRO     "$(raw 'cat /etc/os-release' | awk -F= '/^PRETTY_NAME/{gsub(/"/,"",$2);print $2}')"
kv VERSION_ID "$(raw 'cat /etc/os-release' | awk -F= '/^VERSION_ID/{gsub(/"/,"",$2);print $2}')"
kv HOSTNAME   "$(raw 'cat /etc/hostname' | head -1)"

# ── 内核：4 样东西 ──────────────────────────────────────────────
KV="$(names 'ls /lib/modules' | grep -E '^[0-9]' | head -1)"
kv KERNEL_VER    "$KV"

# /boot 用长列表拿大小：字段顺序在（perm links uid gid size date time name）
bl() { raw 'ls -l /boot' | awk -v p="$1" '$NF ~ p {print $(NF-3)}'; }
kv VMLINUZ_SIZE  "$(bl '^vmlinuz-')"
kv DTB_DIR_SIZE  "$(raw 'ls -l /boot' | awk '$NF ~ /^dtb-/ {print $6}')"
kv DTB_COUNT     "$(names 'ls /boot/dtb/rockchip' | grep -c 'dtb$')"
kv FDTFILE       "$(val /boot/armbianEnv.txt fdtfile)"
kv OVERLAY_PREFIX "$(val /boot/armbianEnv.txt overlay_prefix)"
kv EXTRAARGS     "$(val /boot/armbianEnv.txt extraargs)"

# ── Radxa Zero 3 的设备树 ───────────────────────────────────────
kv DTB_RADXA_ZERO3 "$(names 'ls /boot/dtb/rockchip' | grep -i 'radxa-zero3' | sort | tr '\n' ' ')"

# ── 模块总数（modules.dep 每行一个模块）─────────────────────────
MODN="$(raw "cat /lib/modules/$KV/modules.dep" | grep -c ':')"
kv MODULE_COUNT "$MODN"

# ── ⭐ 加速器：mainline 少了什么，全在这几行 ────────────────────
# ⚠️ 只查 modules.dep 会【漏掉编进内核的】—— vendor 内核常把加速器 built-in。
#    所以两个都查：mod= 在模块里，cfg= 在内核配置里（后者才是权威）。
CFG="$(names 'ls /boot' | grep -E '^config-' | head -1)"
cfgg() { raw "cat /boot/$CFG" | awk -F= -v k="$1" '$1==k{print $2; exit}'; }

for pair in \
    "NPU:rknpu:CONFIG_ROCKCHIP_RKNPU" \
    "RGA:rga:CONFIG_VIDEO_ROCKCHIP_RGA" \
    "MPP_SERVICE:mpp_service:CONFIG_ROCKCHIP_MPP_SERVICE" \
    "VDEC:rkvdec:CONFIG_ROCKCHIP_MPP_RKVDEC" \
    "VENC:rkvenc:CONFIG_ROCKCHIP_MPP_RKVENC" \
    "ISP:rkisp:CONFIG_VIDEO_ROCKCHIP_RKISP1" \
    "CIF:rkcif:CONFIG_VIDEO_ROCKCHIP_CIF" \
    "GPU_PANFROST:panfrost:CONFIG_DRM_PANFROST" \
    "GPU_ARM_MALI:mali_kbase:CONFIG_MALI_BIFROST" \
    "AIC8800_WIFI:aic8800:CONFIG_AIC8800" \
    "DMABUF_HEAP:dma_heap:CONFIG_DMABUF_HEAPS"
do
    k=$(echo "$pair" | cut -d: -f1)
    p=$(echo "$pair" | cut -d: -f2)
    c=$(echo "$pair" | cut -d: -f3)
    printf '%-22s mod=%-4s cfg=%s\n' "$k" \
        "$(raw "cat /lib/modules/$KV/modules.dep" | grep -ci "$p")" \
        "$(cfgg "$c" | sed 's/^$/—/')"
done

# ── ⭐ 无线 ──────────────────────────────────────────────────────
kv WIFI_AIC8800 "$(raw "cat /lib/modules/$KV/modules.dep" | grep -ci 'aic8800')"
kv WIFI_BRCM    "$(raw "cat /lib/modules/$KV/modules.dep" | grep -ci 'brcmfmac')"

# ── ⭐ 网络栈用的是哪套 ─────────────────────────────────────────
W="$(names 'ls /etc/systemd/system/multi-user.target.wants')"
kv NET_NETWORKD    "$(echo "$W" | grep -c 'systemd-networkd')"
kv NET_WPA_SUPPL   "$(echo "$W" | grep -c 'wpa_supplicant')"
kv NET_NM_PRESENT  "$(names 'ls /lib/systemd/system' | grep -c '^NetworkManager.service$')"
kv NET_NM_CONNS    "$(names 'ls /etc/NetworkManager' | grep -c 'system-connections')"
kv NET_WPA_CONFS   "$(names 'ls /etc/wpa_supplicant' | grep -c 'conf$')"

# ── 首启 & 服务 ─────────────────────────────────────────────────
kv FIRST_RUN_MARKER "$(names 'ls /root' | grep -c 'not_logged_in_yet')"
kv SVC_COUNT        "$(echo "$W" | grep -c '\.service$')"
kv SERVICES         "$(echo "$W" | grep '\.service$' | sort | tr '\n' ' ')"

# ── 根分区 ──────────────────────────────────────────────────────
kv ROOTFS_UUID "$(raw 'cat /etc/fstab' | awk '/ ext4 /{print $1}')"
kv FSTAB_LINES "$(raw 'cat /etc/fstab' | grep -c 'UUID\|tmpfs')"
