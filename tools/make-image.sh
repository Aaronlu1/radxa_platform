#!/bin/sh
# 从 Armbian 基镜像，做出一张「开机即 ssh」的卡
#
# 用法：  sudo sh tools/make-image.sh
#         ⚠️ 要 root —— losetup / mount / chroot 都要
#
# 设计：
#   · **凭据不写在本脚本里** —— 从 cache/provision.env 读（那个文件在 .gitignore 里，
#     因为它含明文密码）。脚本本身可以进版本库。
#   · 只做「首启预置」这一件事 —— 走 Armbian 的正规入口 /root/.not_logged_in_yet，
#     不自己发明机制。
#   · ⚠️ 改的是【副本】，基镜像不动。

set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ENV="$ROOT/cache/provision.env"
[ -f "$ENV" ] || { echo "❌ 缺 $ENV" >&2; exit 2; }
# shellcheck disable=SC1090
. "$ENV"

BASE="$ROOT/cache/Armbian_26.8.1_Radxa-zero3_trixie_vendor_6.1.115_minimal.img"
OUT="$ROOT/cache/radxa-zero3w-provisioned.img"
MNT=""

[ -f "$BASE" ] || { echo "❌ 缺基镜像：$BASE" >&2; exit 2; }
[ "$(id -u)" = 0 ] || { echo "❌ 要 root 跑" >&2; exit 2; }

cleanup() {
    [ -n "$MNT" ] && { umount -R "$MNT" 2>/dev/null || true; rmdir "$MNT" 2>/dev/null || true; }
    [ -n "${LOOP:-}" ] && losetup -d "$LOOP" 2>/dev/null || true
}
trap cleanup EXIT

echo "==> 1/6  复制基镜像（基镜像不动）"
cp --reflink=auto "$BASE" "$OUT"

echo "==> 2/6  挂载"
LOOP="$(losetup -Pf --show "$OUT")"
MNT="$(mktemp -d)"
mount "${LOOP}p1" "$MNT"
echo "    $LOOP -> $MNT"

echo "==> 3/6  写首启预置 /root/.not_logged_in_yet"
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

echo "==> 4/6  放公钥（两处：root，以及 /etc/skel —— 新用户的家目录模板）"
PUB="$(cat "$SSH_PUBKEY_FILE")"
for d in "$MNT/root" "$MNT/etc/skel"; do
    install -d -m 700 "$d/.ssh"
    printf '%s\n' "$PUB" > "$d/.ssh/authorized_keys"
    chmod 600 "$d/.ssh/authorized_keys"
done
echo "    ${PUB%% *} ... $(printf '%s' "$PUB" | awk '{print $NF}')"

echo "==> 5/6  写 provisioning.sh（首次登录成功后以 root 跑一次）"
cat > "$MNT/root/provisioning.sh" <<EOF
#!/bin/bash
# 首次登录成功后自动执行一次
set -e
hostnamectl set-hostname "$HOSTNAME"
echo "provisioning done: \$(date -Is) host=\$(hostname)" > /root/.provisioned
EOF
chmod 755 "$MNT/root/provisioning.sh"

echo "==> 6/6  卸载 + fsck + 校验"
umount -R "$MNT"; rmdir "$MNT"; MNT=""
# ⚠️ fsck 要对【分区】跑，不能对整个镜像跑（那前面是分区表，不是 ext4）
e2fsck -fy "${LOOP}p1" >/dev/null 2>&1 || true
losetup -d "$LOOP"; LOOP=""

echo
echo "✅ 产物：$OUT"
ls -la "$OUT"
echo
echo "   校验：$(sha256sum "$OUT" | cut -d' ' -f1)"
