#!/bin/sh
# tools/apply-scenario.sh —— 把一个**场景包**应用到一台**正在跑**的板子上
#
#   sh tools/apply-scenario.sh <场景名 | 包路径> [板子IP] [--dry-run]
#   sh tools/apply-scenario.sh --rollback <备份目录> [板子IP]
#
# ── 这是什么（MCU 类比）────────────────────────────────────────────
#   **刷应用区**，不是刷 bootloader：
#     · 不碰内核 / 设备树 / U-Boot / 分区表 —— 那些在场景包的白名单之外，**想碰也碰不到**
#     · 换的是"我们自己的那层"：二进制 + `.ko` + unit + drop-in + 脚本
#     · 换之前**先把旧的存一份**（= 备份区），起不来就**自动退回去**
#   ⭐ 载荷就是 `make scenario` 出的那个包 —— **和组镜像用的是同一个**：
#       组镜像 = 解开到镜像里   ／   apply = 解开到一台正在跑的板子上
#
# ── 为什么先备份、先停服务、还有健康检查 ───────────────────────────
#   · **解包不是原子的**（几十个文件，中间任何一刻都是"一半新一半旧"）→
#     先 `stop` 那几个服务 = 那段时间里**没人在读这些文件**。
#   · **改坏了要能退**：板子上有备份，SCP 断了、电脑崩了也还能回滚。
#   · **起不来就自动回滚**：健康检查不过 → 自动 `--rollback`。
#     🔁 MCU 类比：A/B 双区 + "新固件没喂狗就回滚"。
#
# ⚠️⚠️ **默认是"真跑"** —— 想先看会发生什么，加 `--dry-run`（它一个字节都不改）。
#     这个仓库有过一次教训：**在人不在机器边上的时候做写测试，弄坏了一台舵机**。
#     所以第一次用，请先 `--dry-run`。
#
# ── 判据 ──────────────────────────────────────────────────────────
#   · 包**必须**通过白名单（只许碰我们那层）—— 越界直接拒绝，不解开
#   · 解开后**必须**对得上包里的 SHA256SUMS
#   · 换文件前后**目录/软链一个都不许变**（🧪 镜像那边踩过：一个 `lib/` 条目能干掉 usrmerge）

set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ENVF="$ROOT/cache/provision.env"
SCEN_DIR="$ROOT/cache/scenarios"
REMOTE="$ROOT/tools/apply-scenario-remote.sh"

TARGET=""; DRY=""; ROLLBACK=""
while [ $# -gt 0 ]; do
    case "$1" in
        --dry-run)  DRY="--dry-run" ;;
        --rollback) ROLLBACK="${2:-}"; shift ;;
        -*)         echo "未知选项：$1" >&2; exit 2 ;;
        *)          if [ -z "$TARGET" ]; then TARGET="$1"
                    elif [ -z "${IP:-}" ]; then IP="$1"
                    else echo "多余的参数：$1" >&2; exit 2; fi ;;
    esac
    shift
done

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
    scp -q -o BatchMode=yes "$REMOTE" "$U@$IP:/tmp/apply-scenario-remote.sh"
    ssh_do "sudo bash /tmp/apply-scenario-remote.sh --rollback '$ROLLBACK'"
    exit $?
fi

[ -n "$TARGET" ] || {
    echo "用法：sh $0 <场景名 | 包路径> [板子IP] [--dry-run]" >&2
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
echo

# ── 送到板上，然后在板上跑 ────────────────────────────────────────
scp -q -o BatchMode=yes "$PKG" "$U@$IP:/tmp/radxa-scenario.tar.gz" || { echo "❌ 送包失败" >&2; exit 1; }
scp -q -o BatchMode=yes "$REMOTE" "$U@$IP:/tmp/apply-scenario-remote.sh" || { echo "❌ 送脚本失败" >&2; exit 1; }

# ⚠️ 板子上的 sha256 必须和这边一致（传输坏掉是真实存在的：SD 卡、网络都可能）
GOT="$(ssh_do "sha256sum /tmp/radxa-scenario.tar.gz | cut -d' ' -f1")"
[ "$GOT" = "$SUM" ] || { echo "❌ 送到板上的包 sha256 对不上（传输坏了）" >&2; echo "   本地 $SUM" >&2; echo "   板上 $GOT" >&2; exit 1; }
echo "✅ 包已送到板上，sha256 一致"

ssh_do "sudo bash /tmp/apply-scenario-remote.sh /tmp/radxa-scenario.tar.gz $DRY"
