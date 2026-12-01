#!/bin/sh
# 装 robotd（总线守护）—— **并把总线的主人从 busd 交过来**。
#
# 用法：  sh services/robotd/deploy-robotd.sh <板子IP> [用户名]
#
# ⭐ **这次部署带一次"交班"**：装好之后
#       · 停掉并禁用 busd（它和 robotd 抢同一条线 —— 而这条线**只能有一个主人**）
#       · 启用并起 robotd
#    ⚠️ 所以脚本最后会把**回退命令**打出来，照抄即可切回去。
#
# ⚠️ servoprobe **不用跟着装** —— robotd 直接调 `robot-device`，
#    不再 spawn 子进程（那正是换它的理由之一）。

set -eu
IP="${1:-}"
USER="${2:-k}"
HERE="$(cd "$(dirname "$0")" && pwd)"
# ⚠️ workspace 之后产物在【仓库根】的 target/ 下（各成员不再有自己的 target/）
BIN="$HERE/../../target/aarch64-unknown-linux-gnu/release/robotd"
CONF="$HERE/../../board/machine.conf"

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }
[ -f "$BIN" ] || {
    echo "❌ 缺 robotd 的 aarch64 产物：$BIN" >&2
    echo "   先：在仓库根跑 make build" >&2
    exit 2
}

echo "==> 送上去（robotd / robotd.service）"
ssh -o BatchMode=yes "$USER@$IP" "mkdir -p /tmp/robotdbuild"
scp -q -o BatchMode=yes "$BIN" "$HERE/robotd.service" "$USER@$IP:/tmp/robotdbuild/"

# ⭐ 这台机器装了哪几个舵机在 board/machine.conf 里（**唯一一份说法**）
SERVO_IDS="$(grep '^robotd|' "$CONF" | awk -F'|' '{print $5}' | sed 's/^ROBOTD_SERVO_IDS=//')"
[ -n "$SERVO_IDS" ] || { echo "❌ 从 $CONF 里读不到 ROBOTD_SERVO_IDS" >&2; exit 2; }
echo "    （机器清单说这台装了：$SERVO_IDS）"

echo
echo "==> 装 + 交班"
ssh -o BatchMode=yes "$USER@$IP" "bash -s -- '$SERVO_IDS'" <<'REMOTE'
set -e
SERVO_IDS="$1"
sudo install -m 755 /tmp/robotdbuild/robotd /usr/local/bin/robotd
sudo install -m 644 /tmp/robotdbuild/robotd.service /etc/systemd/system/robotd.service
# ⭐ 机器特有的值走 drop-in（⚠️ 必须带引号：Environment= 按空格切分）
sudo install -d -m 755 /etc/systemd/system/robotd.service.d
printf '[Service]\nEnvironment="ROBOTD_SERVO_IDS=%s"\n' "$SERVO_IDS" \
    | sudo tee /etc/systemd/system/robotd.service.d/machine.conf >/dev/null

# 专用用户 + 进 dialout（/dev/ttyS2 是 root:dialout 0660）
if ! id robotd >/dev/null 2>&1; then
    sudo useradd --system --no-create-home --shell /usr/sbin/nologin robotd
fi
sudo usermod -aG dialout robotd

# 运行目录（/run 是 root:root 755 —— 非 root 创不出文件来）
sudo install -d -m 755 -o robotd -g robotd /run/robotd

sudo systemctl daemon-reload

# ⭐ **交班**：先让老的走，再让新的来 —— 顺序不能反（两个一起就是抢线）
if systemctl list-unit-files busd.service >/dev/null 2>&1; then
    echo "    busd：停掉并禁用（它和 robotd 抢同一条线）"
    sudo systemctl disable --now busd 2>&1 | sed 's/^/      /' || true
fi
sudo systemctl enable robotd >/dev/null 2>&1
sudo systemctl restart robotd
sleep 5

echo
echo "    --- 状态 ---"
printf '    robotd enabled: %s   active: %s\n' "$(systemctl is-enabled robotd 2>&1)" "$(systemctl is-active robotd 2>&1)"
echo "    --- /run/robotd/ ---"
ls -la /run/robotd/ 2>&1 | sed 's/^/      /'
echo "    --- imu.txt ---"
cat /run/robotd/imu.txt 2>/dev/null | sed 's/^/      /' || echo "      ⚠️ 还没写出来"
echo "    --- 舵机面板前几行 ---"
head -5 /run/robotd/servo-panel 2>/dev/null | sed 's/^/      /' || echo "      ⚠️ 还没写出来（要等 SCAN_EVERY 拍）"
echo
echo "    --- ⭐ 谁在碰 /dev/ttyS2 ---"
sudo fuser -v /dev/ttyS2 2>&1 | sed 's/^/      /' || true
echo
echo "    --- 5 秒后再看（ts 应该往前走）---"
sleep 5
cat /run/robotd/imu.txt 2>/dev/null | sed 's/^/      /'
echo
echo "    --- robotd 日志 ---"
sudo journalctl -u robotd -n 10 --no-pager 2>/dev/null | sed 's/^/      /'
REMOTE

echo
echo "==> 完"
echo "    ⭐ 切回去（如果哪里不对）："
echo "         ssh $USER@$IP 'sudo systemctl disable --now robotd && sudo systemctl enable --now busd'"
