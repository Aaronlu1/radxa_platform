#!/bin/sh
# 装 busd（舵机/IMU 总线守护）并启用
#
# 用法：  sh board/busd/deploy-busd.sh <板子IP> [用户名]
#
# ⚠️ 它连 servoprobe 一起装 —— busd 靠它读总线。
#    这样"重来一遍"是一条命令，而不是"我还记得要 scp 哪个二进制"。
#    （servoprobe 得先交叉编译好：cd board/servoprobe && cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.31）

set -eu
IP="${1:-}"
USER="${2:-k}"
HERE="$(cd "$(dirname "$0")" && pwd)"
SP="$HERE/../servoprobe/target/aarch64-unknown-linux-gnu/release/servoprobe"

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }
[ -f "$SP" ] || {
    echo "❌ 缺 servoprobe 的 aarch64 产物：$SP" >&2
    echo "   先：cd board/servoprobe && cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.31" >&2
    exit 2
}

echo "==> 送上去（busd.sh / busd.service / servoprobe）"
ssh -o BatchMode=yes "$USER@$IP" "mkdir -p /tmp/busdbuild"
scp -q -o BatchMode=yes "$HERE/busd.sh" "$HERE/busd.service" "$SP" "$USER@$IP:/tmp/busdbuild/"

echo
echo "==> 装 + 起"
ssh -o BatchMode=yes "$USER@$IP" "bash -s" <<'REMOTE'
set -e
sudo install -m 755 /tmp/busdbuild/busd.sh /usr/local/bin/busd.sh
sudo install -m 755 /tmp/busdbuild/servoprobe /usr/local/bin/servoprobe
sudo install -m 644 /tmp/busdbuild/busd.service /etc/systemd/system/busd.service

# 专用用户 + 进 dialout（/dev/ttyS2 是 root:dialout 0660）
if ! id busd >/dev/null 2>&1; then
    sudo useradd --system --no-create-home --shell /usr/sbin/nologin busd
fi
if getent group dialout >/dev/null 2>&1; then
    sudo usermod -aG dialout busd
else
    echo "    ⚠️ 没有 dialout 组 —— 看看这个设备的属组是什么"
    ls -la /dev/ttyS2 | sed 's/^/      /'
fi

sudo systemctl daemon-reload
sudo systemctl enable busd >/dev/null 2>&1
sudo systemctl restart busd
sleep 4

echo
echo "    --- 状态 ---"
printf '    enabled: %s   active: %s\n' "$(systemctl is-enabled busd 2>&1)" "$(systemctl is-active busd 2>&1)"
echo "    --- /run/busd/ ---"
ls -la /run/busd/ 2>&1 | sed 's/^/      /'
echo "    --- imu.txt ---"
cat /run/busd/imu.txt 2>/dev/null | sed 's/^/      /' || echo "      ⚠️ 还没写出来"
echo
echo "    --- ⭐ webd 那个用户读得到吗 ---"
sudo -u webd cat /run/busd/imu.txt >/dev/null 2>&1 \
  && echo "      ✅ webd 能读" || echo "      ⚠️ webd 读不到（看 RuntimeDirectory 的权限）"
echo
echo "    --- 5 秒后再看一次（ts 应该往前走）---"
sleep 5
cat /run/busd/imu.txt 2>/dev/null | sed 's/^/      /'
echo
echo "    --- busd 日志（有错的话能看出来）---"
sudo journalctl -u busd -n 8 --no-pager 2>/dev/null | sed 's/^/      /'
REMOTE

echo
echo "==> 完"
echo "    ⭐ 之后网页上「IMU · 机身」那块会有实时数据：把机器人转一下，它应该跟着变。"
