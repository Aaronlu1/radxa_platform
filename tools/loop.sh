#!/bin/sh
# loop.sh —— ⭐⭐ **闭环的入口**（需求 → 改代码 → OTA → 真机 → 时序判据 → 汇总）
#
#   sh tools/loop.sh [场景] [判据文件]
#     sh tools/loop.sh full                    # 用 board/specs/full.spec
#     sh tools/loop.sh full board/specs/x.spec
#
# ── 为什么要有它（不是"把命令抄一遍"）──────────────────────────────
#   ⚠️ 这几步**本来就都会跑**，问题是它们**散在五处**：
#     谁先谁后、哪个失败了该不该继续 —— 每次都得**重新想一遍**。
#     ⭐ 而这个环路**要能被 AI 跑**：AI 最容易漏的就是"**少跑了一步**"
#        （它不会报错，只会给你一个**看着像通过**的结论 ✗）。
#   ⇒ 所以做成**一条命令**：**第一个失败就停**，退出码 = 那一步的退出码 ✓
#
# ⭐ 每一步的**原输出照样全打出来**（人要看），末尾再给一个汇总：
#     哪几步过了 · 谁挂了 · 挂在退出码几
#   ⛔ **不是**把输出藏起来只给个结论 —— 那会让人没法查。
#
# ⚠️ 它**不建镜像**（那要 20 分钟）：OTA 用的是**场景包**（`make scenario`，秒级）✓
#    要出卡另跑 `make image S=<场景>`。

set -u
cd "$(dirname "$0")/.." || exit 2
S=${1:-full}
SPEC=${2:-board/specs/$S.spec}

SUM=""
RC=0
step() {            # step <名字> <命令…>
    _name=$1; shift
    printf '\n\033[1m──── %s ────\033[0m\n' "$_name"
    if "$@"; then
        SUM="$SUM  ✅ $_name\n"
    else
        _rc=$?
        SUM="$SUM  ❌ $_name（退出码 $_rc）\n"
        printf '\n\033[1m⛔ 停在这一步：%s（退出码 %s）\033[0m\n' "$_name" "$_rc"
        report
        exit "$_rc"
    fi
}
report() {
    printf '\n\033[1m════ 这一圈跑了什么 ════\033[0m\n'
    printf "$SUM"
    printf '  场景 %s · 判据 %s\n' "$S" "$SPEC"
}

# ── ① 静态判据（代码对不对）────────────────────────────────────────
step "① 静态判据 make check" make check

# ── ② 出包（场景包 = OTA 的载荷）──────────────────────────────────
step "② 出包 make scenario S=$S" make scenario S="$S"

# ── ③ OTA **先干跑**（⭐ 一个字节都不改，先看清要动什么）────────────
step "③ OTA 干跑（不改任何东西）" make apply S="$S" DRY=1

# ── ④ OTA 真装（**主路径**）────────────────────────────────────────
#    ⚠️ 它会**停服务/换文件/起服务** —— 那几秒板子上的东西是断的
step "④ OTA 真装 make apply S=$S" make apply S="$S"

# ── ⑤ 真机验证（板上 13 条判据）────────────────────────────────────
step "⑤ 真机验证 make verify" make verify

# ── ⑥ ⭐ 时序判据（VCD：录一段 → 取回 → 解 → 判）────────────────────
#    ⚠️ 判据文件**必须存在**（⛔ 没判据就别假装验过了 —— 那正是这个环路要防的）
if [ ! -f "$SPEC" ]; then
    SUM="$SUM  ⛔ ⑥ 时序判据：**没有 $SPEC** —— 没判据 = 这一跳是空的\n"
    printf '\n\033[1m⛔ 没有判据文件 %s\033[0m\n' "$SPEC"
    printf '   ⭐ 需求变了就得同时写一条判据（见 board/specs/README.md）\n'
    report
    exit 2
fi
step "⑥ 时序判据（录 5 秒 → 取回 → 解 → 判）" \
    sh tools/loop-trace.sh "$S" "$SPEC"

report
printf '\n\033[1m✅ 这一圈全过\033[0m\n'
exit 0
