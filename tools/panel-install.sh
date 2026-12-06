#!/bin/sh
# panel-install.sh —— ⭐ 把面板装成「**WSL 一起来就自动起**」的用户级服务（一次性）
#
#   sh tools/panel-install.sh            装上并**立刻起**
#   sh tools/panel-install.sh --uninstall 卸掉（变回"要手敲 make panel"）
#
# ⚠️ 只动**你用户自己**的东西（`~/.config/systemd/user/` + 一个 linger 标志位）：
#    ⛔ 不碰系统单元、⛔ 不要 root（linger 那一步可能要，脚本会如实说）
set -eu
cd "$(dirname "$0")/.." || exit 2
REPO="$(pwd)"
UNIT_DIR="$HOME/.config/systemd/user"
NAME=trace-view.service

if [ "${1:-}" = "--uninstall" ]; then
    systemctl --user disable --now "$NAME" 2>/dev/null || true
    rm -f "$UNIT_DIR/$NAME"
    systemctl --user daemon-reload 2>/dev/null || true
    echo "  ✅ 卸了 —— 以后要手动起：make panel"
    exit 0
fi

command -v systemctl >/dev/null || { echo "❌ 没有 systemctl（这台不是 systemd 的 WSL？）" >&2; exit 2; }
systemctl --user is-system-running >/dev/null 2>&1 || {
    echo "⚠️ 用户级 systemd 管理器没在跑（见 /etc/wsl.conf 的 systemd=true）—— 装不了自起" >&2
    echo "   退回手动：make panel" >&2
    exit 2
}

mkdir -p "$UNIT_DIR"
# ⚠️⚠️ **先把手动起的那一个清掉** —— 否则它占着 8099，服务起来就
#    `Address already in use`、在后台**反复重启失败**，而两边看起来都"装好了" ✗
#    （🧪 我自己埋过一次：`make panel` 先占住端口、服务在那头空转）
pkill -f 'tools/trace-view\.py' 2>/dev/null && sleep 1 || true

# ⚠️ 把仓库路径填进去（模板里是 `@REPO@`）—— 这样仓库搬到哪儿都对
sed "s|@REPO@|$REPO|g" tools/trace-view.service > "$UNIT_DIR/$NAME"
systemctl --user daemon-reload
systemctl --user enable --now "$NAME"

# ⚠️⚠️ **linger**：不开的话，**没有登录会话时用户管理器不跑** ——
#    表现是"你开着终端它才起"（PC 重启后、还没开终端时，板子那页就是连不上）
if loginctl show-user "$USER" -p Linger 2>/dev/null | grep -q 'Linger=yes'; then
    echo "  ✅ linger 已经开着（WSL 一起来它就起，不用你登录）"
elif loginctl enable-linger "$USER" 2>/dev/null; then
    echo "  ✅ linger 开好了"
else
    echo "  ⚠️ 开不了 linger（可能要权限）—— 那样它**只在你登录后**才起。想彻底自起就跑一次："
    echo "       sudo loginctl enable-linger $USER"
fi

echo
echo "  ── 它现在的状态 ──"
systemctl --user status "$NAME" --no-pager 2>&1 | head -6 | sed 's/^/  /'
echo
echo "  ⭐ 板子页面上「时序」那一项指的就是它（面板起来时会自己把地址报给板子）"
echo "  日志：cache/panel.log（也在 journal 里：journalctl --user -u $NAME）"
