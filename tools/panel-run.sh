#!/bin/sh
# panel-run.sh —— ⭐ 起（或重启）本机那个**时序面板**（一条命令，⛔ 不用记那串参数）
#
#   sh tools/panel-run.sh            起/重启（前台起，日志进 cache/panel.log）
#   sh tools/panel-run.sh --stop     停掉
#
# ── 为什么要有它 ────────────────────────────────────────────────────
#   🧪 用户 2026-12-06："电脑重启后时序面板确实连接不上了……面板上提示要
#      python3 tools/trace-view.py --host <板子IP>，这个如果可以你放在合适的流程里，
#      不要让我手动操作"
#   ⇒ 板子 IP / 凭据 / 目录 / 端口**都从 `cache/provision.env` 和默认值来**，
#     这条脚本把它们拼好；⭐ 面板起来时**自己会把地址报给板子**（见 trace-view.py），
#     所以 WSL 换了 IP 也不用改任何配置 ✓
#
# ⚠️ 日志写到 **`cache/panel.log`**（⛔ 不写 /tmp）——
#    🧪 /tmp 在 PC 重启后**会被清掉**，上次"抓不到 VCD"就没留下任何证据，查不了。
#    `cache/` 不进版本库 ✓ 而且它就在仓库里，出问题时**一眼看得到**。
#
# ⚠️⚠️ **装上自起服务（`make panel-install`）之后，这条脚本改成去指挥那个服务** ——
#    否则两个入口各起一个进程**抢 8099**：🧪 我自己就这么埋过一颗雷（`make panel` 的先占住端口，
#    服务在后台**反复重启失败** `Address already in use`，而两边看起来都"装好了"✗）。
#    ⭐ 规矩：**同一件东西只准有一个主人**（同 [D-012] 那条"所有权要做成机制"）。
set -eu
cd "$(dirname "$0")/.." || exit 2

UNIT="trace-view.service"
using_service() { systemctl --user is-enabled "$UNIT" >/dev/null 2>&1; }

if [ "${1:-}" = "--stop" ]; then
    if using_service; then
        systemctl --user stop "$UNIT" && echo "  面板停了（服务 $UNIT）"
    fi
    pkill -f 'tools/trace-view\.py' 2>/dev/null && echo "  面板停了（手动那个也清了）" || echo "  （本来就没在跑）"
    exit 0
fi

[ -f cache/provision.env ] || { echo "❌ 读不到 cache/provision.env（板子地址/凭据在里面）" >&2; exit 2; }
# shellcheck disable=SC1091
. cache/provision.env

mkdir -p cache

if using_service; then
    # ⭐ **有服务就走服务**（它才是主人）：先停服务、清掉可能手动起的那一个，再起
    systemctl --user stop "$UNIT" 2>/dev/null || true
    pkill -f 'tools/trace-view\.py' 2>/dev/null || true
    sleep 1
    systemctl --user start "$UNIT"
else
    # 没装服务 ⇒ 手动起（幂等：先清掉旧的，⛔ 不会起两个抢 8099）
    pkill -f 'tools/trace-view\.py' 2>/dev/null && sleep 1 || true
    WS_USER="$USER_NAME" WS_PASS="$USER_PASSWORD" nohup \
        python3 tools/trace-view.py --host "$STATIC_IP" --listen "${PANEL_PORT:-8099}" \
        >> cache/panel.log 2>&1 &
fi
sleep 2

echo "  ── 面板日志（cache/panel.log 最后几行）──"
tail -4 cache/panel.log | sed 's/^/  /'
if [ "$(ss -ltn 2>/dev/null | grep -c ":${PANEL_PORT:-8099}")" = 0 ]; then
    echo "  ⚠️ ${PANEL_PORT:-8099} 上**没人在听** —— 上面日志里应该有原因"
fi
echo "  ⭐ 板子页面上「时序」那一项现在指向的就是它（面板启动时自己报的地址）"
