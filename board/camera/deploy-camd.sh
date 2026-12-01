#!/bin/sh
# 装 camd（摄像头守护）并启用
#
# 用法：  sh board/camera/deploy-camd.sh <板子IP> [用户名]

set -eu
IP="${1:-}"
USER="${2:-k}"
HERE="$(cd "$(dirname "$0")" && pwd)"

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }

echo "==> 送上去"
ssh -o BatchMode=yes "$USER@$IP" "mkdir -p /tmp/camdbuild"
scp -q -o BatchMode=yes "$HERE/camd.sh" "$HERE/camd.service" "$USER@$IP:/tmp/camdbuild/"

echo
echo "==> 装 + 起"
ssh -o BatchMode=yes "$USER@$IP" "bash -s" <<'REMOTE'
set -e
sudo install -m 755 /tmp/camdbuild/camd.sh /usr/local/bin/camd.sh
sudo install -m 644 /tmp/camdbuild/camd.service /etc/systemd/system/camd.service

# 专用用户 + 进 video 组（/dev/video* 是 root:video 0660）
if ! id camd >/dev/null 2>&1; then
    sudo useradd --system --no-create-home --shell /usr/sbin/nologin camd
fi
if getent group video >/dev/null 2>&1; then
    sudo usermod -aG video camd
else
    echo "    ⚠️ 没有 video 组 —— 看看设备的属组是什么"
    ls -la /dev/video0 | sed 's/^/      /'
fi

sudo systemctl daemon-reload
sudo systemctl enable camd >/dev/null 2>&1
sudo systemctl restart camd
sleep 2

echo
echo "    --- 状态 ---"
printf '    enabled: %s   active: %s\n' "$(systemctl is-enabled camd 2>&1)" "$(systemctl is-active camd 2>&1)"
echo "    --- 设备认了吗 ---"
for d in /sys/class/video4linux/*; do
    [ -e "$d/name" ] && printf '      %s: %s\n' "$(basename "$d")" "$(cat "$d/name")"
done | grep -E "imx219|mainpath|selfpath" || true
echo "    --- 抓一帧试试（直接调 camd 内部那步，不用等网页）---"
printf 'ts=%s cmd=snap\n' "$(date +%s%3N)" | sudo tee /run/webd/cam-req >/dev/null 2>&1 || true
sleep 4
cat /run/camd/status.txt 2>/dev/null | sed 's/^/      /' || echo "      ⚠️ 还没写出来"
ls -l /run/camd/ 2>&1 | sed 's/^/      /'
echo
echo "    --- ⭐ webd 那个用户读得到吗 ---"
sudo -u webd cat /run/camd/status.txt >/dev/null 2>&1 \
  && echo "      ✅ webd 能读" || echo "      ⚠️ webd 读不到"
echo
echo "    --- camd 日志 ---"
sudo journalctl -u camd -n 6 --no-pager 2>/dev/null | sed 's/^/      /'
REMOTE

echo
echo "==> 完"
echo "    ⭐ 之后网页上「摄像头」那块会有图和'抓帧'按钮。"
