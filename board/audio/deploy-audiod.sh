#!/bin/sh
# 装 audiod（麦克风电平守护）并启用
#
# 用法：  sh board/audio/deploy-audiod.sh <板子IP> [用户名]

set -eu
IP="${1:-}"
USER="${2:-k}"
HERE="$(cd "$(dirname "$0")" && pwd)"

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }

echo "==> 送上去"
ssh -o BatchMode=yes "$USER@$IP" "mkdir -p /tmp/audiobuild"
scp -q -o BatchMode=yes "$HERE/audiod.sh" "$HERE/audiod.service" \
    "$HERE/aic3104-mixer.sh" "$HERE/aic3104-mixer.service" "$USER@$IP:/tmp/audiobuild/"

echo
echo "==> 装 + 起"
ssh -o BatchMode=yes "$USER@$IP" "bash -s" <<'REMOTE'
set -e
sudo install -m 755 /tmp/audiobuild/audiod.sh /usr/local/bin/audiod.sh
sudo install -m 644 /tmp/audiobuild/audiod.service /etc/systemd/system/audiod.service
# ⭐ mixer 也归这个模块（它是"音频"那一套的一半）——
#    ⚠️ 以前这个脚本**没装它**，于是这块板上 aic3104-mixer 一直是 not-found：
#    声音靠 alsa-restore 存的旧状态活着（能用，但等于没人每次都确认一遍）。
sudo install -m 755 /tmp/audiobuild/aic3104-mixer.sh /usr/local/sbin/aic3104-mixer.sh
sudo install -m 644 /tmp/audiobuild/aic3104-mixer.service /etc/systemd/system/aic3104-mixer.service

# 专用用户，进 audio 组（/dev/snd/* 是 root:audio 0660）
if ! id audiod >/dev/null 2>&1; then
    sudo useradd --system --no-create-home --shell /usr/sbin/nologin audiod
fi
if getent group audio >/dev/null 2>&1; then
    sudo usermod -aG audio audiod
else
    echo "    ⚠️ 没有 audio 组 —— 看看 /dev/snd/ 的属组是什么"
    ls -la /dev/snd/ | head -3 | sed 's/^/      /'
fi

sudo systemctl daemon-reload
sudo systemctl enable audiod >/dev/null 2>&1
sudo systemctl restart audiod
# ⭐ mixer 先跑（它配开关），再让 audiod 采电平 —— 顺序反了会先采到静音状态
sudo systemctl enable aic3104-mixer >/dev/null 2>&1
sudo systemctl restart aic3104-mixer
sleep 6

echo
echo "    --- 状态 ---"
printf '    %-16s enabled: %s  active: %s\n' audiod "$(systemctl is-enabled audiod 2>&1)" "$(systemctl is-active audiod 2>&1)"
printf '    %-16s enabled: %s  active: %s\n' aic3104-mixer "$(systemctl is-enabled aic3104-mixer 2>&1)" "$(systemctl is-active aic3104-mixer 2>&1)"
printf '    %-16s %s\n' "mixer 日志" "$(journalctl -u aic3104-mixer -n 1 --no-pager 2>/dev/null | tail -1)"
echo "    --- /run/audiod/ ---"
ls -la /run/audiod/ 2>&1 | sed 's/^/      /'
echo "    --- level.txt ---"
cat /run/audiod/level.txt 2>/dev/null | sed 's/^/      /' || echo "      ⚠️ 还没写出来"
echo
echo "    --- ⭐ webd 那个用户读得到吗 ---"
sudo -u webd cat /run/audiod/level.txt >/dev/null 2>&1 \
  && echo "      ✅ webd 能读" || echo "      ⚠️ webd 读不到"
echo
echo "    --- audiod 日志（有错的话能看出来）---"
sudo journalctl -u audiod -n 8 --no-pager 2>/dev/null | sed 's/^/      /'
REMOTE

echo
echo "==> 完"
echo "    ⭐ 之后网页上会有电平条：让人拍一下手，它应该跳。"
