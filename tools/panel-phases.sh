#!/bin/sh
# panel-phases.sh —— 把面板那行状态**三个阶段**端到端核一遍（⚠️ **要板子在网**）
#
#   sh tools/panel-phases.sh                                 # 自己起一个面板（用当前代码）+ 核三个阶段
#   PANEL_URL=http://1.2.3.4:8099 sh tools/panel-phases.sh   # 核一个已经在跑的面板
#
# ── ⭐ 它是谁的判据 ────────────────────────────────────────────────
#   用户 2026-12-05 报："点击开始后，**只知道开始抓了，不知道啥时候结束**"。
#   ⇒ 那行改成 **翻成人话 + 录着时每秒自己刷**（`tools/trace-view.py`）。
#     · `tools/test-trace-view.py` —— **宿主机**上把板子换成假的，核那六个分支
#     · 本脚本 —— 核**真链路**：面板 → WS → robotd → 回来那行字真的这么显示
#   ⭐ 两条都不能少：脱机那条管"分支穷不穷举"，这条管"真板上是不是这样"。
#
# ── 退出码（⭐ 和 core 那套一个规矩）────────────────────────────────
#   0 = 三个阶段都对 · 1 = 有阶段不对 · 2 = 环境缺东西（读不到 provision.env）
#   3 = **板子不在网 ⇒ 没测**（⛔ 不是"通过" —— "没测"和"通过"是两件事）
#
# ⚠️ 它默认会 `pkill` 已在跑的面板，再用**当前代码**起一个（要核的就是这份代码）
# ⚠️ 第 ④ 步会**真的弹一个资源管理器窗口** —— 那是「打开目录」在干活，预期如此

set -u
cd "$(dirname "$0")/.." || exit 2

PORT=${PANEL_PORT:-8099}
# ⭐ 默认和面板自己那个默认**同一个**（仓库里的 `cache/trace_demo/`）——
#    ⛔ 不用 `~/traces`：那在 VS Code 窗口的文件夹之外，打开会**另开窗口 + trust 提示**
PANEL_DIR=${PANEL_DIR:-$PWD/cache/trace_demo}

[ -f cache/provision.env ] || { echo "❌ 读不到 cache/provision.env（板子地址与凭据在里面）" >&2; exit 2; }
. cache/provision.env

if [ -z "${PANEL_URL:-}" ]; then
    # ⭐ 绑哪张网卡：和 trace-view 的 --bind auto 同一套算法（Windows 侧要能开）
    IP=$(python3 -c 'import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.connect(("8.8.8.8", 80)); print(s.getsockname()[0]); s.close()')
    PANEL_URL="http://$IP:$PORT"
    printf '  重启面板（用当前代码）… '
    pkill -f 'tools/trace-view\.py' 2>/dev/null || true
    sleep 1
    WS_USER="$USER_NAME" WS_PASS="$USER_PASSWORD" \
        nohup python3 tools/trace-view.py --host "$STATIC_IP" --listen "$PORT" \
        --dir "$PANEL_DIR" > /tmp/panel.log 2>&1 &
    sleep 2
    echo "→ $PANEL_URL   （板子 $STATIC_IP · 目录 $PANEL_DIR）"
fi

# 把页面里那行状态抠出来（⛔ 不去解释它 —— 只报它**实际**是什么）
phase() {
    curl -s -m 8 "$PANEL_URL/" | python3 -c '
import sys, re, html
s = sys.stdin.read()
m = re.search(r"<p class=\"phase ([a-z]*)\">.*?</span>(.*?)</p>", s, re.S)
print("  那行说：" + (html.unescape(m.group(2)).strip() if m else "（没抠到 —— 页面里没有那行）"))
print("  自己刷：" + ("有（1 秒）" if "http-equiv" in s else "无"))
'
}

FAIL=0
expect() {   # expect <阶段名> <输出> <该出现的字…>
    _name=$1; _out=$2; shift 2
    for want in "$@"; do
        case "$_out" in
            *"$want"*) ;;
            *) echo "  ❌ $_name：那行里没有「$want」"; FAIL=1 ;;
        esac
    done
}

echo
echo "── ① 先看板子现在是什么状态 ──"
OUT=$(phase); echo "$OUT"
case "$OUT" in
    *'板子在吗'*)
        echo
        echo "  ⚠️ 这会儿问不到板子 ⇒ **没测**（⛔ 这不叫通过）—— 等链路回来重跑这条命令"
        exit 3 ;;
    *'还没开始'*|*'正在录'*|*'录完了'*)
        # ⭐ 三种都是**合法**的起始态：空着 / 上一条还在录 / 留着上一段的录像。
        #   ⛔ 别把"留着上一段"当失败 —— 那不是面板的问题（🧪 第一次跑就栽在这儿）
        case "$OUT" in
            *'正在录'*) echo "  ⚠️ 板子上还留着上一段录制（先按「■ 停止」再核）" ;;
            *'录完了'*) echo "  ℹ️ 板子上留着上一段的录像（正常 —— 板子不会自己清）" ;;
        esac ;;
    *)
        echo "  ❌ ① 那行既不是三种状态之一，也问不到板子 —— 面板本身有问题"; FAIL=1 ;;
esac

echo
echo "── ② ▶ 开始（3 秒）→ 立刻看（该在录、带进度、每秒自己刷）──"
curl -s -o /dev/null -m 8 "$PANEL_URL/go?op=start&timeout=3"
sleep 1
OUT=$(phase); echo "$OUT"
expect "② 正在录" "$OUT" "正在录" "已记"
case "$OUT" in
    *'自己刷：有'*) ;;
    *) echo "  ❌ ② 录着的时候**没有**自动刷新"; FAIL=1 ;;
esac

echo
echo "── ③ 等 4 秒（⏰ 它自己会停）→ 再看（该是「录完了」）──"
sleep 4
OUT=$(phase); echo "$OUT"
expect "③ 录完了" "$OUT" "录完了" "超时自停" "取回"
case "$OUT" in
    *'自己刷：无'*) ;;
    *) echo "  ❌ ③ 录完了**还在**每秒刷（白连板子）"; FAIL=1 ;;
esac

echo
echo "── ④ 「打开目录」喂给 Windows 的是转好的路径吗 ──"
curl -s -o /dev/null -m 8 "$PANEL_URL/go?op=open&dir=$PANEL_DIR"
sleep 1
# ⚠️ 那行日志在**页面**底部那块里（`<pre>`），⛔ 不在 /tmp/panel.log ——
#    那个文件只有启动那两行（🧪 第一版读错文件，永远读到空 ⇒ 永远 ❌）
LINE=$(curl -s -m 8 "$PANEL_URL/" | python3 -c '
import sys, re, html
s = sys.stdin.read()
m = re.search(r"<pre>(.*?)</pre>", s, re.S)
ls = [l for l in html.unescape(m.group(1)).splitlines() if "打开目录" in l] if m else []
print(ls[-1].strip() if ls else "")')
# ⚠️ **用 printf 不用 echo**：这行里全是反斜杠，而 `echo` 会把 `\t` `\n` 当成转义
#    （🧪 第一版打成 `\home\k<TAB>races` —— 路径本身没错，是**显示**被吃了）
printf '  %s\n' "${LINE:-（页面日志里没有「打开目录」那行）}"
case "$LINE" in
    *'wsl$'*|*'wsl.localhost'*) ;;
    *) echo "  ❌ 那行里没有 Windows 认得的路径（wsl$ 那种）—— explorer 会默默开错目录"; FAIL=1 ;;
esac

echo
if [ "$FAIL" = 0 ]; then
    echo "  ✅ 三个阶段 + 打开目录全对（真链路：面板 → WS → robotd → 回来）"
    echo "     接着照 docs/闭环流程-方案.md 第五节 在**浏览器里**点一遍（那步是给人看的）"
    exit 0
fi
echo "  ❌ 有阶段不对（上面每一条 ❌ 就是差在哪）"
exit 1
