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
#   · ⚠️ 改的是【副本】，基镜像不动。
#
# ⚠️ 这张卡做出来之后，板子上的东西**不再依赖"我手动改过"** —— 重刷即得。
#    这正是"可复现"和"碰巧能用"的区别。

set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ENV="$ROOT/cache/provision.env"
[ -f "$ENV" ] || { echo "❌ 缺 $ENV" >&2; exit 2; }
# shellcheck disable=SC1090
. "$ENV"

BASE="$ROOT/cache/Armbian_26.8.1_Radxa-zero3_trixie_vendor_6.1.115_minimal.img"
OUT="$ROOT/cache/radxa-zero3w-provisioned.img"
OVL_SRC="$ROOT/board/overlays"
MNT=""

# ── 板级配置 ────────────────────────────────────────────────────
# ⚠️ 这两个清单是【这块板特有】的，换板子要重来。
#    每一项都在文档里记了"为什么"（见 docs/架构-通用Linux开发.md 附录 F）。

# 内核自带的 overlay（在 /boot/dtb/rockchip/overlay/ 里）
#   注意：要写【完整文件名】，不含 .dtbo —— 因为 Armbian 里没有 rk35xx- 前缀的文件，
#   overlay_prefix 实际不命中，查找会落到第二分支用原名。
KERNEL_OVERLAYS="rk3568-uart2-m0 rk3568-i2c4-m0 radxa-zero3-rpi-camera-v2"
#   uart2         → /dev/ttyS2（舵机总线，实测 15 舵机 + 1 IMU 全在这条线上）
#   i2c4          → /dev/i2c-4（⚠️ 开了，但上面什么都沒接）
#   rpi-camera-v2 → i2c-2 上的 imx219 + /dev/video*

# 我们自己写的 overlay（在 /boot/overlay-user/ 里，源码在 board/overlays/）
USER_OVERLAYS="rk3566-i2c5-m0 rk3566-npu-enable"
#   i2c5-m0       → /dev/i2c-5（Armbian 没有这条总线的 overlay；⚠️ 上面也没设备）
#   npu-enable    → 打开 NPU（Armbian 只发了 disable，没发 enable）

[ -f "$BASE" ] || { echo "❌ 缺基镜像：$BASE" >&2; exit 2; }
[ "$(id -u)" = 0 ] || { echo "❌ 要 root 跑" >&2; exit 2; }
command -v dtc >/dev/null 2>&1 || { echo "❌ 缺 dtc（sudo apt install device-tree-compiler）" >&2; exit 2; }

cleanup() {
    [ -n "$MNT" ] && { umount -R "$MNT" 2>/dev/null || true; rmdir "$MNT" 2>/dev/null || true; }
    [ -n "${LOOP:-}" ] && losetup -d "$LOOP" 2>/dev/null || true
}
trap cleanup EXIT

echo "==> 1/7  复制基镜像（基镜像不动）"
cp --reflink=auto "$BASE" "$OUT"

echo "==> 2/7  挂载"
LOOP="$(losetup -Pf --show "$OUT")"
MNT="$(mktemp -d)"
mount "${LOOP}p1" "$MNT"
echo "    $LOOP -> $MNT"

echo "==> 3/7  写首启预置 /root/.not_logged_in_yet"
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

echo "==> 4/7  放公钥（两处：root，以及 /etc/skel —— 新用户的家目录模板）"
PUB="$(cat "$SSH_PUBKEY_FILE")"
for d in "$MNT/root" "$MNT/etc/skel"; do
    install -d -m 700 "$d/.ssh"
    printf '%s\n' "$PUB" > "$d/.ssh/authorized_keys"
    chmod 600 "$d/.ssh/authorized_keys"
done
echo "    ${PUB%% *} ... $(printf '%s' "$PUB" | awk '{print $NF}')"

echo "==> 5/7  板级配置：编译并装入我们自己的 overlay"
install -d -m 755 "$MNT/boot/overlay-user"
for name in $USER_OVERLAYS; do
    src="$OVL_SRC/$name.dts"
    [ -f "$src" ] || { echo "❌ 缺 $src" >&2; exit 1; }
    dtc -I dts -O dtb -o "$MNT/boot/overlay-user/$name.dtbo" "$src" \
        || { echo "❌ 编译 $name 失败" >&2; exit 1; }
    printf '    %-24s ← %s\n' "$name.dtbo" "$(basename "$src")"
done

echo "==> 6/7  板级配置：改 /boot/armbianEnv.txt"
ENVF="$MNT/boot/armbianEnv.txt"
[ -f "$ENVF" ] || { echo "❌ 基镜像里没有 $ENVF" >&2; exit 1; }
cp -a "$ENVF" "$ENVF.orig-in-image"

# ① console=both -> display
#    ⚠️ 这条是【舵机总线能不能用】的关键：
#       console=both 会把 ttyS2 当串口控制台 → systemd-getty-generator 据此
#       自动生成 serial-getty@ttyS2 → 把线占住 → 舵机一个都不响应。
#    （注意：基镜像里【没有】serial-getty@ttyS2 这个单元，它是运行时生成的，
#      所以改这一行就够了，不用去动 systemd。）
sed -i 's/^console=both/console=display/' "$ENVF"

# ② 内核自带的 overlay
sed -i '/^overlays=/d' "$ENVF"
echo "overlays=$KERNEL_OVERLAYS" >> "$ENVF"

# ③ 我们自己的 overlay
sed -i '/^user_overlays=/d' "$ENVF"
echo "user_overlays=$USER_OVERLAYS" >> "$ENVF"

echo "    --- 改完的 armbianEnv.txt ---"
sed 's/^/      /' "$ENVF"

echo "==> 7/7  写 provisioning.sh + 卸载 + fsck"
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
echo "⚠️ 别忘了：这张卡里【没有】你的应用（webd / servoprobe 之类）——"
echo "   那些是部署上去的，见各自的 deploy.sh。"
