#!/bin/sh
# tools/apply-scenario.sh —— 把一个**场景包**应用到一台**正在跑**的板子上（**宿主侧**）
#
#   sh tools/apply-scenario.sh <场景名 | 包路径> [板子IP] [--dry-run] [--prune]
#   sh tools/apply-scenario.sh --rollback <备份目录> [板子IP]
#
# ⚠️ **这个脚本只负责"送"和"算"** —— 真正改板子的那份在 `board/ota/apply-scenario.sh`
#    （那是**板上**跑的，所以它住 `board/`，不住 `tools/`）。
#    ⭐ 分开还有一个好处：`board/ota/apply-scenario.sh` 会**装进镜像**，
#       于是**板子自己也能应用场景包**（见 `board/ota/radxa-ota.sh` = 从 URL 拉）。
#
# ── 这是什么（MCU 类比）────────────────────────────────────────────
#   **刷应用区**，不是刷 bootloader：
#     · 不碰内核 / 设备树 / U-Boot / 分区表 —— 那些在场景包的白名单之外，**想碰也碰不到**
#     · 换的是"我们自己的那层"：二进制 + `.ko` + unit + drop-in + 脚本
#     · 换之前**先把旧的存一份**（= 备份区），起不来就**自动退回去**
#   ⭐ 载荷就是 `make scenario` 出的那个包 —— **和组镜像用的是同一个**：
#       组镜像 = 解开到镜像里   ／   apply = 解开到一台正在跑的板子上
#
# ⚠️⚠️ **默认是"真跑"** —— 想先看会发生什么，加 `--dry-run`（它一个字节都不改）。
#     这个仓库有过一次教训：**在人不在机器边上的时候做写测试，弄坏了一台舵机**。
#     所以第一次用，请先 `--dry-run`。
#
# ⭐ `--prune`：**让板子精确等于这个场景**（把别的场景装过的也删掉）。
#    删的范围**由这里算好送过去** —— 见下面 `prunable.list` 那一段。

set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ENVF="$ROOT/cache/provision.env"
SCEN_DIR="$ROOT/cache/scenarios"
REMOTE="$ROOT/board/ota/apply-scenario.sh"     # ⚠️ 板上跑的那份在 board/ 里
RBOARD=/tmp/radxa-apply-scenario.sh
BASE=/var/tmp/radxa-scenario

TARGET=""; DRY=""; PRUNE=""; ROLLBACK=""; JSON="${JSON:-}"
while [ $# -gt 0 ]; do
    case "$1" in
        --dry-run)  DRY="--dry-run" ;;
        --prune)    PRUNE="--prune" ;;
        --json)     JSON=1 ;;
        --rollback) ROLLBACK="${2:-}"; shift ;;
        -*)         echo "未知选项：$1" >&2; exit 2 ;;
        *)          if [ -z "$TARGET" ]; then TARGET="$1"
                    elif [ -z "${IP:-}" ]; then IP="$1"
                    else echo "多余的参数：$1" >&2; exit 2; fi ;;
    esac
    shift
done

# ⭐ `--json`：**stdout 只留一个 JSON 对象**（人看的那份整体走 stderr）。
#    ⚠️ 板子那一侧不拼 JSON —— 它只多印一行 `RS k=v …`，**转义都在这台机器上做**
#       （少一层 ssh 上的引号/转义，同 01-准则与工作方式 那条）。
if [ -n "$JSON" ]; then exec 3>&1 1>&2; fi

[ -f "$ENVF" ] || { echo "❌ 缺 $ENVF" >&2; exit 2; }
# shellcheck disable=SC1090
. "$ENVF"
IP="${IP:-$STATIC_IP}"
U="${USER_NAME:-k}"
[ -n "$IP" ] || { echo "❌ 不知道板子地址（给 IP，或写进 $ENVF）" >&2; exit 2; }
[ -f "$REMOTE" ] || { echo "❌ 缺 $REMOTE" >&2; exit 2; }

ssh_do() { ssh -o BatchMode=yes -o ConnectTimeout=10 "$U@$IP" "$@"; }

# ── 回滚模式 ──────────────────────────────────────────────────────
if [ -n "$ROLLBACK" ]; then
    echo "==> 回滚板子 $IP 到 $ROLLBACK"
    scp -q -o BatchMode=yes "$REMOTE" "$U@$IP:$RBOARD"
    ssh_do "sudo bash $RBOARD --rollback '$ROLLBACK'"
    exit $?
fi

[ -n "$TARGET" ] || {
    echo "用法：sh $0 <场景名 | 包路径> [板子IP] [--dry-run] [--prune]" >&2
    echo "      现有场景包：" >&2
    ls -t "$SCEN_DIR"/*.tar.gz 2>/dev/null | sed 's|.*/|  |' >&2
    exit 2
}

# ── 找包：给场景名就用**最新**的那份；给路径就用那个 ────────────────
case "$TARGET" in
    */*|*.tar.gz) PKG="$TARGET" ;;
    *)            PKG="$(ls -t "$SCEN_DIR/$TARGET-"*.tar.gz 2>/dev/null | head -1)" ;;
esac
[ -n "$PKG" ] && [ -f "$PKG" ] || { echo "❌ 找不到场景包：$TARGET" >&2; exit 2; }
PKG="$(cd "$(dirname "$PKG")" && pwd)/$(basename "$PKG")"   # 绝对路径（scp 要用）

SUM="$(sha256sum "$PKG" | cut -d' ' -f1)"
echo "==> 包：$(basename "$PKG")"
echo "    sha256 $SUM"
echo "    目标：$U@$IP$( [ -n "$DRY" ] && echo '   ⚠️ --dry-run：只报告，不改任何东西' )"

# ── `--prune` 要用的"可删集合"：**所有已知场景包的并集** ─────────────
#    ⭐ 为什么在这儿算、不在板上算：板子上**没有**那些包（只有装上去的那一份）。
#      而"哪些路径**可能**是我们装的"这件事，宿主机最清楚。
#    ⭐ 这也让它**天然安全**：集合里全是"某个场景真装过的路径"，
#      所以基础镜像自带的文件（`ssh.service` 之类）**永远不在里面**。
if [ -n "$PRUNE" ]; then
    PLIST="$(mktemp)"
    for p in "$SCEN_DIR"/*.tar.gz; do
        [ -e "$p" ] || continue
        tar -tzf "$p" | sed 's|^\./||' | grep -v '/$'
    done | sort -u > "$PLIST"
    echo "    --prune：可删集合 $(grep -c . "$PLIST" || true) 个路径（来自 $(ls "$SCEN_DIR"/*.tar.gz 2>/dev/null | wc -l) 个已知场景包）"
fi
echo

# ── 送到板上，然后在板上跑 ────────────────────────────────────────
scp -q -o BatchMode=yes "$PKG" "$U@$IP:/tmp/radxa-scenario.tar.gz" || { echo "❌ 送包失败" >&2; exit 1; }
scp -q -o BatchMode=yes "$REMOTE" "$U@$IP:$RBOARD" || { echo "❌ 送脚本失败" >&2; exit 1; }
if [ -n "$PRUNE" ]; then
    # ⚠️ `$BASE` 是 **root 的目录**，普通用户 scp 不进去 →
    #    先送到 /tmp（谁都能写），再 `sudo install` 搬过去。
    scp -q -o BatchMode=yes "$PLIST" "$U@$IP:/tmp/radxa-prunable.list" \
        || { echo "❌ 送可删集合失败" >&2; exit 1; }
    ssh_do "sudo mkdir -p $BASE && sudo install -m 644 /tmp/radxa-prunable.list $BASE/prunable.list" \
        || { echo "❌ 可删集合没搬到位" >&2; exit 1; }
    rm -f "$PLIST"
fi

# ⚠️ 板子上的 sha256 必须和这边一致（传输坏掉是真实存在的：SD 卡、网络都可能）
GOT="$(ssh_do "sha256sum /tmp/radxa-scenario.tar.gz | cut -d' ' -f1")"
# ⚠️⚠️ **只说知道的事实**：这里是「**两边算出来的 sha256 不一样**」✓
#    ⛔ 原来写「（传输坏了）」—— 那是**猜原因** ✗，而且**我们一次都没见过传输损坏** ✗
#       （按日志准则 2：说「可能」必须基于**观察到的行为**；没观察过就别提）
[ "$GOT" = "$SUM" ] || {
    echo "❌ 送到板上的包 sha256 对不上" >&2
    echo "   本地算的：$SUM" >&2
    echo "   板上算的：$GOT" >&2
    echo "   （本脚本不知道为什么会不一样 —— 只报告这个事实）" >&2
    exit 1
}
echo "✅ 包已送到板上，sha256 一致"

# shellcheck disable=SC2086
if [ -n "$JSON" ]; then
    # ⚠️ 要**抓下来**才能把末尾那行 `RS …` 挑出来（人看的那份照样打出去）
    rc=0
    OUT="$(ssh_do "sudo bash $RBOARD /tmp/radxa-scenario.tar.gz $DRY $PRUNE --json" 2>&1)" || rc=$?
    printf '%s\n' "$OUT" | grep -v '^RS ' || true
    LINE="$(printf '%s\n' "$OUT" | sed -n 's/^RS //p' | tail -1)"
    [ -n "$LINE" ] || LINE="ok=no scenario=? (板子那侧没吐账 —— 它半路挂了？)"
    # ⭐ 转成 JSON：`yes/no` → 布尔，纯数字 → 数字（别的留字符串）
    printf '%s' "$LINE" | python3 -c '
import json, sys
kv = dict(p.split("=", 1) for p in sys.stdin.read().split() if "=" in p)
def coerce(v):
    if v in ("yes", "no"):   return v == "yes"
    if v.isdigit():          return int(v)
    return v
out = {k: coerce(v) for k, v in kv.items()}
out["exit_rc"] = int(sys.argv[1])
if int(sys.argv[1]) != 0:
    out["ok"] = False
print(json.dumps(out, ensure_ascii=False))
' "$rc" >&3
    [ "$rc" = 0 ] || { echo "❌ 板上那步退出码 $rc（JSON 里 ok=false）" >&2; exit "$rc"; }
else
    ssh_do "sudo bash $RBOARD /tmp/radxa-scenario.tar.gz $DRY $PRUNE"
fi
