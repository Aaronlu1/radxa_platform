#!/bin/bash
# radxa-ota —— **板子自己去远端拉一个场景包并应用**（不需要宿主机推）
#
# 用法（板上）：
#   radxa-ota <清单URL> [--check] [--sha <期望的sha256>] [--yes]
#   radxa-ota --rollback <备份目录>
#
#   --check   只看"远端是不是比板上新"，**不下载、不应用**
#   --sha     从**另一条路**拿到期望的 sha256（见下面"安全"那节）
#   --yes     就算版本一样也照装（默认一样就不动）
#
# ── 清单长什么样 ──────────────────────────────────────────────────
#   远端只需要**一个静态目录**（nginx / `python3 -m http.server` / 局域网共享都行）：
#     <场景>-latest.env         ← 清单（`make scenario` 顺手生成）
#     <场景>-<版本>-<commit>.tar.gz         + .sha256
#   清单里就四行：
#     scenario=servo-bus
#     version=0.1.0
#     commit=<7位>
#     file=servo-bus-0.1.0-<7位>.tar.gz
#     sha256=<64位>
#
# ── ⚠️ 安全（**如实说清，别当成"验过了"**）────────────────────────
#   清单和包**来自同一个源** → 那个 sha256 **只防传输损坏，不防恶意替换**：
#   谁能在中间改包，就能同时改清单里的 sha256。
#   ⭐ 要真正防替换，用 `--sha <期望值>` —— 把哈希**从另一条路**带过来
#      （构建日志、U 盘、你手上的终端），那条路上的东西没被人动过。
#   ⚠️ 所以：**局域网内可信**可以直接用；**过公网**请带 `--sha`，或者上签名。
#   （对应 [12-安全检查表](../../cmemory/12-安全检查表.md) 那条"暴露面"）
#
# ── 为什么不做"定时自动检查" ──────────────────────────────────────
#   ⭐ **低功耗是设计准则**（见 [01-准则与工作方式](../../cmemory/01-准则与工作方式.md)）：
#      板子是电池供电的，**定时去拉一个 URL = 定时唤醒 WiFi**。
#      所以这里是**手动/被触发**的。真要自动，也应该是"你那边发个信号"而不是"板子轮询"。

set -eu

APPLIER=/usr/local/sbin/apply-scenario
die() { printf '❌ %s\n' "$*" >&2; exit 1; }
say() { printf '    %s\n' "$*"; }

# ── 回滚：原样转给 applier ────────────────────────────────────────
if [ "${1:-}" = "--rollback" ]; then
    [ -x "$APPLIER" ] || die "板上没有 $APPLIER（这张卡不是场景版镜像出的？）"
    exec "$APPLIER" --rollback "${2:-}"
fi

LIST_URL="${1:-}"; shift || true
CHECK=0; YES=0; WANT_SHA=""
while [ $# -gt 0 ]; do
    case "$1" in
        --check) CHECK=1 ;;
        --yes)   YES=1 ;;
        --sha)   WANT_SHA="${2:-}"; shift ;;
        *)       die "不认识的参数：$1" ;;
    esac
    shift
done
[ -n "$LIST_URL" ] || die "用法：radxa-ota <清单URL> [--check] [--sha <期望sha256>] [--yes]"
[ -x "$APPLIER" ] || die "板上没有 $APPLIER —— 这张卡装不下 OTA（要场景版镜像）"
command -v curl >/dev/null 2>&1 || die "板上没有 curl"

BASE_URL="${LIST_URL%/*}"
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT

# ── 1) 取清单（⚠️ **绝不 source 它** —— 那是网络来的代码）──────────
echo "==> 1) 取清单"
curl -fsSL --max-time 60 "$LIST_URL" -o "$TMP/latest.env" || die "取不到清单：$LIST_URL"
val() { sed -n "s/^$1=//p" "$TMP/latest.env" | head -1; }   # ⭐ 只解析，不执行
R_SCEN="$(val scenario)"; R_VER="$(val version)"; R_COMMIT="$(val commit)"
R_FILE="$(val file)";     R_SHA="$(val sha256)"
for v in R_SCEN R_VER R_COMMIT R_FILE R_SHA; do
    eval "x=\${$v}"; [ -n "$x" ] || die "清单里缺 $v（格式不对？）"
done
say "远端：$R_SCEN $R_VER · $R_COMMIT"

# ── 2) 和板上比一比 ──────────────────────────────────────────────
L_SCEN="$(sed -n 's/^scenario=//p' /etc/radxa-platform/scenario 2>/dev/null | head -1)"
L_COMMIT="$(sed -n 's/^commit=//p'   /etc/radxa-platform/scenario 2>/dev/null | head -1)"
say "板上：${L_SCEN:-（没有场景记录）} ${L_COMMIT:-}"

if [ "$R_SCEN" = "$L_SCEN" ] && [ "$R_COMMIT" = "$L_COMMIT" ] && [ "$YES" != 1 ]; then
    echo "✅ 已经是最新的（$R_SCEN $R_COMMIT）—— 什么都不做"
    exit 0
fi
if [ "$CHECK" = 1 ]; then
    echo "⭐ 有更新：${L_SCEN:-无} ${L_COMMIT:-} → $R_SCEN $R_COMMIT"
    echo "   （--check 到此为止；去掉它才会真装）"
    exit 0
fi

# ── 3) 下包 + 核哈希 ─────────────────────────────────────────────
echo "==> 2) 下载包"
curl -fsSL --max-time 300 "$BASE_URL/$R_FILE" -o "$TMP/pkg.tar.gz" || die "下载失败：$BASE_URL/$R_FILE"
GOT="$(sha256sum "$TMP/pkg.tar.gz" | cut -d' ' -f1)"
if [ -n "$WANT_SHA" ]; then
    # ⭐ 期望值来自**另一条路**（你给的），这条最硬
    [ "$GOT" = "$WANT_SHA" ] || die "sha256 对不上！下载到 $GOT，你给的是 $WANT_SHA —— **拒绝安装**"
    say "sha256 和你给的期望值一致：$GOT"
else
    [ "$GOT" = "$R_SHA" ] || die "sha256 和清单不符（传输坏了，或被人换过）"
    say "sha256 和清单一致：$GOT"
    say "⚠️ 但清单和包同源 —— 这只防传输损坏，不防恶意替换（要防请用 --sha）"
fi

# ── 4) 交给 applier（白名单 + 预检 + 备份 + 健康检查 + 自动回滚都在那边）──
echo "==> 3) 应用（管事的在 $APPLIER：白名单 · 预检 · 备份 · 健康检查 · 自动回滚）"
"$APPLIER" "$TMP/pkg.tar.gz"
