#!/bin/bash
# 在【板上】执行。从宿主机这样送过去（凭据从 cache/provision.env 取，不进版本库）：
#
#     . cache/provision.env                       # 里面有明文凭据，gitignore 了
#     scp -q target/aarch64-unknown-linux-gnu/release/webd k@$STATIC_IP:/tmp/webd
#     scp -q webd.service                                 k@$STATIC_IP:/tmp/webd.service
#     ssh k@$STATIC_IP "bash -s -- $USER_NAME:$USER_PASSWORD" < services/webd/deploy.sh
#
# ⚠️ 两条纪律：
#   1. **凭据只作为参数传进来，本脚本里没有任何默认值** ——
#      它是要进版本库的，不能藏密码。
#   2. **本脚本不用 heredoc** —— 它是从 stdin 送进去的，
#      stdin 上的 heredoc 会和脚本文本抢输入。要写文件就先 scp 过去。

set -eu

CRED="${1:-}"
if [ -z "$CRED" ]; then
    echo "❌ 缺凭据。用法：ssh k@<板子> 'bash -s -- user:pass' < services/webd/deploy.sh" >&2
    echo "   凭据请从 cache/provision.env 取（那里 gitignore 了）" >&2
    exit 2
fi

BIN=/tmp/webd
UNIT=/tmp/webd.service
[ -f "$BIN" ]  || { echo "❌ 缺 $BIN（先 scp 过去）" >&2; exit 2; }
[ -f "$UNIT" ] || { echo "❌ 缺 $UNIT（先 scp 过去）" >&2; exit 2; }

echo "==> 1/5  装二进制 → /usr/local/bin/webd"
sudo install -m 755 "$BIN" /usr/local/bin/webd

echo "==> 2/5  建专用用户 webd（进 adm 组，够读 /var/log/syslog）"
if ! id webd >/dev/null 2>&1; then
    sudo useradd --system --no-create-home --shell /usr/sbin/nologin webd
fi
sudo usermod -aG adm webd

echo "==> 3/5  写凭据 → /etc/webd.auth（640 root:adm）"
printf '%s' "$CRED" | sudo tee /etc/webd.auth >/dev/null
sudo chown root:adm /etc/webd.auth
sudo chmod 640 /etc/webd.auth

echo "==> 4/5  装 unit + 起服务"
sudo install -m 644 "$UNIT" /etc/systemd/system/webd.service
sudo systemctl daemon-reload
sudo systemctl enable webd >/dev/null 2>&1
sudo systemctl restart webd
sleep 1

echo "==> 5/5  核验"
printf '  enabled : %s\n' "$(systemctl is-enabled webd 2>&1)"
printf '  active  : %s\n' "$(systemctl is-active webd 2>&1)"
echo
echo "  --- 监听 ---"
ss -tlnp 2>/dev/null | grep -E ':8080' || echo "  ⚠️ 没在听 8080"
echo
echo "  --- 最近日志 ---"
sudo journalctl -u webd -n 8 --no-pager 2>/dev/null | sed 's/^/  /'

rm -f "$BIN" "$UNIT"
