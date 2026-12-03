#!/bin/bash
# 在【板上】执行。从宿主机这样送过去（凭据从 cache/provision.env 取，不进版本库）：
#
#     . cache/provision.env                       # 里面有明文凭据，gitignore 了
#     scp -q target/aarch64-unknown-linux-gnu/release/webd k@$STATIC_IP:/tmp/webd
#     scp -q webd.service                                 k@$STATIC_IP:/tmp/webd.service
#     ssh k@$STATIC_IP "bash -s -- $USER_NAME:$USER_PASSWORD '$ENVV'" < services/webd/deploy.sh
#       ⚠️ 第二个参数是**【这台机器特有】的环境变量**（从 board/machine.conf 读，
#          make deploy-webd 会自动带上）。格式：K=V K2=V2（同 systemd Environment=）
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

ENVV="${2:-}"        # 机器特有的环境变量（见 board/machine.conf 的 webd 那行）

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

echo "==> 4/6  机器特有的值 → systemd drop-in"
# ⭐ 机制和 robotd 那边一模一样：**机器事实走 drop-in，unit 保持可移植**。
# ⚠️⚠️ **两种形状对引号的要求正好相反**（🧪 两次都栽过）：
#   · **多变量**（`A=1 B=2`）→ 必须【逐条】加引号。写成 `Environment="A=1 B=2"` 会被
#     当成**一个**赋值（引号保护里面的空格）→ A 的值变成 `1 B=2` ✗（2026-12-02 实测）
#   · **单变量但值里有空格**（`IDS=20 21 22`）→ 必须**整条**只加一对引号。写成
#     `"IDS=20" "21" "22"` → systemd **只认第一个**，其余当垃圾丢掉 ✗（2026-12-03 真卡抓到）
# ⭐ 一条规则同时满足两种：**含 `=` 的词开始一条新赋值；不含 `=` 的是上一条值的延续。**
# ⛔ 别写成 `printf "$(printf … | sed '…')"` —— dash 解析不了（🧪 `Unterminated quoted string`）。
if [ -n "$ENVV" ] && [ "$ENVV" != "-" ]; then
    sudo install -d -m 755 /etc/systemd/system/webd.service.d
    {
        echo '[Service]'
        printf 'Environment='
        _o=''
        for _kv in $ENVV; do
            case "$_kv" in
                *=*) [ -n "$_o" ] && printf '"%s" ' "$_o"; _o="$_kv" ;;
                *)   _o="$_o $_kv" ;;
            esac
        done
        [ -n "$_o" ] && printf '"%s" ' "$_o"
        echo
    } | sudo tee /etc/systemd/system/webd.service.d/10-machine.conf >/dev/null
# ⚠️ **迁移**：老卡上那份叫 machine.conf（没序号）→ 不删的话它和 10- 会**同时生效**（脏）
sudo rm -f /etc/systemd/system/webd.service.d/machine.conf
    echo "    $ENVV"
else
    echo "    （列是 '-'，这台机器没有特有变量）"
fi

echo "==> 5/6  装 unit + 起服务"
sudo install -m 644 "$UNIT" /etc/systemd/system/webd.service
sudo systemctl daemon-reload
sudo systemctl enable webd >/dev/null 2>&1
sudo systemctl restart webd
sleep 1

echo "==> 6/6  核验"
printf '  enabled : %s\n' "$(systemctl is-enabled webd 2>&1)"
printf '  active  : %s\n' "$(systemctl is-active webd 2>&1)"
echo
echo "  --- 监听 ---"
ss -tlnp 2>/dev/null | grep -E ':8080' || echo "  ⚠️ 没在听 8080"
echo
echo "  --- 最近日志 ---"
sudo journalctl -u webd -n 8 --no-pager 2>/dev/null | sed 's/^/  /'

rm -f "$BIN" "$UNIT"
