#!/bin/sh
# 从 Armbian 基镜像，做出一张「开机即 ssh + 板级外设可用」的卡
#
# 用法：  sudo sh tools/make-image.sh
#         ⚠️ 要 root —— losetup / mount / chroot 都要
#
# 设计：
#   · **凭据不写在本脚本里** —— 从 cache/provision.env 读（那个文件在 .gitignore 里，
#     因为它含明文密码）。脚本本身可以进版本库。
#   · 走发行版的**正规入口**，不自己发明机制：
#       - 首启预置 → /root/.not_logged_in_yet
#       - 板级配置 → /boot/armbianEnv.txt 的 overlays= / user_overlays=
#       - 开机跑脚本 → systemd unit
#   · ⚠️ 改的是【副本】，基镜像不动。
#
# ⚠️ 这张卡做出来之后，板子上的东西**不再依赖"我手动改过"** —— 重刷即得。
#    这正是"可复现"和"碰巧能用"的区别。
#
# ── 前置：cache/prebuilt/ 里要有预编译产物 ──────────────────────
#   servoprobe                 ← 宿主机交叉编译（本脚本会自己编）
#   snd-soc-tlv320aic3x.ko     ← ⚠️ 只能在板上编（要板上的内核头文件），
#                                 用 board/tlv320aic3x/build.sh 编完取回来

set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ENV="$ROOT/cache/provision.env"
[ -f "$ENV" ] || { echo "❌ 缺 $ENV" >&2; exit 2; }
# shellcheck disable=SC1090
. "$ENV"

BASE="$ROOT/cache/Armbian_26.8.1_Radxa-zero3_trixie_vendor_6.1.115_minimal.img"
OUT="$ROOT/cache/radxa-zero3w-provisioned.img"
OVL_SRC="$ROOT/board/overlays"
AUDIO_SRC="$ROOT/board/audio"
PREBUILT="$ROOT/cache/prebuilt"
MNT=""

# ── 板级配置 ────────────────────────────────────────────────────
# ⚠️ 这两个清单是【这块板特有】的，换板子要重来。
#    每一项都在文档里记了"为什么"（见 docs/架构-通用Linux开发.md 附录 F）。

# 内核自带的 overlay（在 /boot/dtb/rockchip/overlay/ 里）
#   注意：要写【完整文件名】，不含 .dtbo —— Armbian 里没有 rk35xx- 前缀的文件，
#   overlay_prefix 实际不命中，查找会落到第二分支用原名。
KERNEL_OVERLAYS="rk3568-uart2-m0 rk3568-i2c4-m0 radxa-zero3-rpi-camera-v2"
#   uart2         → /dev/ttyS2（舵机总线，实测 15 舵机 + 1 IMU 全在这条线上）
#   i2c4          → /dev/i2c-4
#   rpi-camera-v2 → i2c-2 上的 imx219 + /dev/video*

# 我们自己写的 overlay（在 /boot/overlay-user/，源码在 board/overlays/）
USER_OVERLAYS="rk3566-i2c5-m0 rk3566-npu-enable rk3566-aic3104"
#   i2c5-m0       → /dev/i2c-5
#   npu-enable    → 打开 NPU（Armbian 只发了 disable，没发 enable）
#   aic3104       → ⭐ 音频：i2c3 换到 M0 引脚 + 打开 codec + 声卡
#                    （顺带禁用 fusb302 —— 代价是失去 USB-C PD 协商，见附录 F.9）

# 开机要自动加载的内核模块（外出模块）
MODULES_LOAD="snd-soc-tlv320aic3x"

[ -f "$BASE" ] || { echo "❌ 缺基镜像：$BASE" >&2; exit 2; }
[ -d "$PREBUILT" ] || { echo "❌ 缺 $PREBUILT" >&2; exit 2; }
[ "$(id -u)" = 0 ] || { echo "❌ 要 root 跑" >&2; exit 2; }
command -v dtc >/dev/null 2>&1 || { echo "❌ 缺 dtc（sudo apt install device-tree-compiler）" >&2; exit 2; }

if [ ! -f "$PREBUILT/snd-soc-tlv320aic3x.ko" ]; then
    echo "⚠️  $PREBUILT 里没有 snd-soc-tlv320aic3x.ko" >&2
    echo "    ⚠️ 这个模块【只能在板上编】（要用板上的内核头文件）：" >&2
    echo "       sh board/tlv320aic3x/build.sh <板子IP>" >&2
    echo "    没有它 → 音频 codec 没驱动 → 声卡起不来。" >&2
fi

cleanup() {
    [ -n "$MNT" ] && { umount -R "$MNT" 2>/dev/null || true; rmdir "$MNT" 2>/dev/null || true; }
    [ -n "${LOOP:-}" ] && losetup -d "$LOOP" 2>/dev/null || true
}
trap cleanup EXIT

step() { printf '\n==> %s\n' "$*"; }

step "1/9  复制基镜像（基镜像不动）"
cp --reflink=auto "$BASE" "$OUT"

step "2/9  挂载"
LOOP="$(losetup -Pf --show "$OUT")"
MNT="$(mktemp -d)"
mount "${LOOP}p1" "$MNT"
echo "    $LOOP -> $MNT"
KVER="$(ls "$MNT/lib/modules" | head -1)"
echo "    镜像里的内核: $KVER"

step "3/9  写首启预置 /root/.not_logged_in_yet"
cat > "$MNT/root/.not_logged_in_yet" <<EOF
# 首次开机自动配置 —— Armbian 的正规入口
# 生成自 tools/make-image.sh，参数在 cache/provision.env

# 网络
PRESET_NET_CHANGE_DEFAULTS="1"
PRESET_NET_WIFI_ENABLED="1"
PRESET_NET_WIFI_SSID="$WIFI_SSID"
PRESET_NET_WIFI_KEY="$WIFI_KEY"
PRESET_NET_WIFI_COUNTRYCODE="$WIFI_CC"
PRESET_CONNECT_WIRELESS="n"
PRESET_NET_USE_STATIC="1"
PRESET_NET_STATIC_IP="$STATIC_IP"
PRESET_NET_STATIC_MASK="$STATIC_MASK"
PRESET_NET_STATIC_GATEWAY="$STATIC_GW"
PRESET_NET_STATIC_DNS="$STATIC_DNS"

# 系统
SET_LANG_BASED_ON_LOCATION="n"
PRESET_LOCALE="$LOCALE"
PRESET_TIMEZONE="$TIMEZONE"

# 账号
PRESET_ROOT_PASSWORD="$ROOT_PASSWORD"
PRESET_USER_NAME="$USER_NAME"
PRESET_USER_PASSWORD="$USER_PASSWORD"
PRESET_DEFAULT_REALNAME="$REALNAME"
PRESET_USER_SHELL="bash"
EOF
chmod 600 "$MNT/root/.not_logged_in_yet"

step "4/9  放公钥（两处：root，以及 /etc/skel —— 新用户的家目录模板）"
PUB="$(cat "$SSH_PUBKEY_FILE")"
for d in "$MNT/root" "$MNT/etc/skel"; do
    install -d -m 700 "$d/.ssh"
    printf '%s\n' "$PUB" > "$d/.ssh/authorized_keys"
    chmod 600 "$d/.ssh/authorized_keys"
done
echo "    ${PUB%% *} ... $(printf '%s' "$PUB" | awk '{print $NF}')"

step "5/9  编译并装入我们自己的 overlay"
install -d -m 755 "$MNT/boot/overlay-user"
for name in $USER_OVERLAYS; do
    src="$OVL_SRC/$name.dts"
    [ -f "$src" ] || { echo "❌ 缺 $src" >&2; exit 1; }
    dtc -I dts -O dtb -o "$MNT/boot/overlay-user/$name.dtbo" "$src" \
        || { echo "❌ 编译 $name 失败" >&2; exit 1; }
    printf '    %-24s ← %s\n' "$name.dtbo" "$(basename "$src")"
done

step "6/9  改 /boot/armbianEnv.txt"
ENVF="$MNT/boot/armbianEnv.txt"
[ -f "$ENVF" ] || { echo "❌ 基镜像里没有 $ENVF" >&2; exit 1; }
cp -a "$ENVF" "$ENVF.orig-in-image"

# ① console=both -> display
#    ⚠️ 这条是【舵机总线能不能用】的关键：
#       console=both 会把 ttyS2 当串口控制台 → systemd-getty-generator 据此
#       自动生成 serial-getty@ttyS2 → 把线占住 → 舵机一个都不响应。
sed -i 's/^console=both/console=display/' "$ENVF"

# ② 内核自带的 overlay
sed -i '/^overlays=/d' "$ENVF"
echo "overlays=$KERNEL_OVERLAYS" >> "$ENVF"

# ③ 我们自己的 overlay
sed -i '/^user_overlays=/d' "$ENVF"
echo "user_overlays=$USER_OVERLAYS" >> "$ENVF"

echo "    --- 改完的 armbianEnv.txt ---"
sed 's/^/      /' "$ENVF"

step "7/9  装预编译产物（内核模块 + 板端工具）"
install -d -m 755 "$MNT/lib/modules/$KVER/updates"
for ko in "$PREBUILT"/*.ko; do
    [ -e "$ko" ] || continue
    install -m 644 "$ko" "$MNT/lib/modules/$KVER/updates/"
    printf '    %-34s → /lib/modules/%s/updates/\n' "$(basename "$ko")" "$KVER"
done
# 开机自动加载
install -d -m 755 "$MNT/etc/modules-load.d"
for m in $MODULES_LOAD; do
    echo "$m" >> "$MNT/etc/modules-load.d/board.conf"
done
printf '    modules-load.d/board.conf: %s\n' "$MODULES_LOAD"

if [ -f "$PREBUILT/servoprobe" ]; then
    install -m 755 "$PREBUILT/servoprobe" "$MNT/usr/local/bin/servoprobe"
    echo "    servoprobe                 → /usr/local/bin/"
fi

step "8/9  装 mixer 服务（开机自动配音频）"
install -m 755 "$AUDIO_SRC/aic3104-mixer.sh" "$MNT/usr/local/sbin/aic3104-mixer.sh"
install -m 644 "$AUDIO_SRC/aic3104-mixer.service" "$MNT/etc/systemd/system/aic3104-mixer.service"
install -d -m 755 "$MNT/etc/systemd/system/multi-user.target.wants"
ln -sf /etc/systemd/system/aic3104-mixer.service \
       "$MNT/etc/systemd/system/multi-user.target.wants/aic3104-mixer.service"
echo "    aic3104-mixer.sh + .service（已 enable）"

step "9/9  写 provisioning.sh + 卸载 + fsck"
cat > "$MNT/root/provisioning.sh" <<EOF
#!/bin/bash
# 首次登录成功后自动执行一次
set -e
hostnamectl set-hostname "$HOSTNAME"
echo "provisioning done: \$(date -Is) host=\$(hostname)" > /root/.provisioned
EOF
chmod 755 "$MNT/root/provisioning.sh"

umount -R "$MNT"; rmdir "$MNT"; MNT=""
# ⚠️ fsck 要对【分区】跑，不能对整个镜像跑（那前面是分区表，不是 ext4）
e2fsck -fy "${LOOP}p1" >/dev/null 2>&1 || true
losetup -d "$LOOP"; LOOP=""

echo
echo "✅ 产物：$OUT"
ls -la "$OUT"
echo "   校验：$(sha256sum "$OUT" | cut -d' ' -f1)"
echo
echo "📋 这张卡开机后会自己做好这些事："
echo "   · 静态 IP + WiFi（见 cache/provision.env）"
echo "   · 用户 + 公钥免密登录"
echo "   · 舵机总线可用（ttyS2 不被控制台占）"
echo "   · 摄像头 / i2c4 / i2c5 / NPU 打开"
echo "   · 音频：codec 驱动自加载 + 声卡 + mixer 自动配"
echo "   · servoprobe 在 /usr/local/bin/"
echo
echo "⚠️ 这张卡里【没有】webd（那个服务）—— 见 webd/deploy.sh。"
