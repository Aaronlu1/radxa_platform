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
# ── ⭐⭐ 每一步的**账**都落一处（2026-12-05 加的，见 docs/闭环流程-方案.md §四②④）──
#   每一步都走那个命令的 `--json` 出口（stdout = 一个 JSON 对象），
#   那个对象进 `cache/loop/<时间>-<场景>/<序号>-<名字>.json`，**人看的那份走 stderr 实时打**。
#   跑完再收成 `summary.json` + 追加一行到 `cache/loop/history.jsonl`
#   ⇒ ⭐ **下一个窗口的 AI 不用从字里行间抠结论**（`tail -1` 就是上一圈）。
#   📌 为什么要这么细：这一路撞的假象，一半是"输出是给人看的，机器只能猜"造成的。
#
# ⚠️ 它**不建镜像**（那要 20 分钟）：OTA 用的是**场景包**（`make scenario`，秒级）✓
#    要出卡另跑 `make image S=<场景>`。

set -u
cd "$(dirname "$0")/.." || exit 2
S=${1:-full}
SPEC=${2:-board/specs/$S.spec}
CONF=board/scenarios/$S.conf

TS=$(date +%Y%m%d-%H%M%S)
EVID="cache/loop/$TS-$S"          # ⭐ 证据都落这一处（cache/ 不进版本库 —— 那是本机的账）
mkdir -p "$EVID"

SUM=""
STEP_N=0

finish() {   # finish <退出码>
    _rc=$1
    python3 tools/loop-summary.py "$EVID" "$S" "$SPEC" "$_rc" || true
    printf '\n\033[1m════ 这一圈跑了什么 ════\033[0m\n'
    printf "$SUM"
    printf '  场景 %s · 判据 %s\n' "$S" "$SPEC"
    printf '  📁 证据：%s/\n' "$EVID"
    if [ "$_rc" = 0 ]; then
        printf '\n\033[1m✅ 这一圈全过\033[0m\n'
    else
        printf '\n\033[1m⛔ 这一圈没过（退出码 %s）\033[0m\n' "$_rc"
    fi
    # ⭐ 只留最近 20 圈（证据是**本机的**，别把它攒成垃圾堆）
    ls -1dt cache/loop/*/ 2>/dev/null | tail -n +21 | xargs -r rm -rf
    exit "$_rc"
}

# ⭐ step <名字> <json|txt> <命令…>
#    · stdout 收进证据目录（`--json` 那几个出口 ✓）
#    · stderr **照旧实时打出来**（⭐ JSON 那几步的人话都走 stderr ⇒ 你照样看着它走）
#    · `txt` 那种（给人看的报告，如 `make check`）**跑完立刻打出来** —— 不留证据就没得查，
#      而它没有 JSON 出口（⛔ 不假装有）
#    · 退出码写进 `<序号>-<名字>.rc`（汇总时要用），**第一个非 0 就停**
step() {
    _name=$1; _kind=$2; shift 2
    STEP_N=$((STEP_N + 1))
    _n=$(printf '%02d' "$STEP_N")
    printf '\n\033[1m──── %s ────\033[0m\n' "$_name"
    _rc=0
    "$@" >"$EVID/$_n-$_name.$_kind" || _rc=$?
    printf '%s\n' "$_rc" > "$EVID/$_n-$_name.rc"
    if [ "$_kind" = txt ]; then cat "$EVID/$_n-$_name.txt"; fi
    if [ "$_rc" = 0 ]; then
        SUM="$SUM  ✅ $_name\n"
    else
        SUM="$SUM  ❌ $_name（退出码 $_rc）\n"
        printf '\n\033[1m⛔ 停在这一步：%s（退出码 %s）\033[0m\n' "$_name" "$_rc"
        finish "$_rc"
    fi
}

# ── ① 静态判据（代码对不对）────────────────────────────────────────
#    ⚠️ `make check` **没有** `--json`（它是九段给人看的体检）⇒ 存成 `.txt`
step "check" txt make check

# ── ② 出包（场景包 = OTA 的载荷）──────────────────────────────────
step "scenario" json make scenario S="$S" JSON=1

# ── ③ OTA **先干跑**（⭐ 一个字节都不改，先看清要动什么）────────────
step "apply-dry" json make apply S="$S" DRY=1 JSON=1

# ── ④ OTA 真装（**主路径**）────────────────────────────────────────
#    ⚠️ 它会**停服务/换文件/起服务** —— 那几秒板子上的东西是断的
step "apply" json make apply S="$S" JSON=1

# ── ⑤ 真机验证（板上：这张卡 + 硬件事实）──────────────────────────
step "verify" json make verify JSON=1

# ── ⑥ ⭐ 时序判据（VCD：录一段 → 取回 → 解 → 判）────────────────────
#    ⚠️ 判据文件**必须存在**（⛔ 没判据就别假装验过了 —— 那正是这个环路要防的）
if [ ! -f "$SPEC" ]; then
    SUM="$SUM  ⛔ trace：**没有 $SPEC** —— 没判据 = 这一跳是空的\n"
    printf '\n\033[1m⛔ 没有判据文件 %s\033[0m\n' "$SPEC"
    printf '   ⭐ 需求变了就得同时写一条判据（见 board/specs/README.md）\n'
    finish 2
fi
# ⚠️ `env JSON=1 …`（⛔ 不用 `JSON=1 step …`：那种写法变量会不会传到函数里的子进程，
#    各家 sh 不一样 —— 不赌这个）
step "trace" json env JSON=1 sh tools/loop-trace.sh "$S" "$SPEC" 5 "$EVID"

# ── ⑦ 日志（⭐ **我们自己的服务打在 journald**，不在网页那个 syslog）──
#    ⚠️ 这一步存在的理由：**换了东西之后，服务有没有在抱怨** —— 那是"过没过"之外的
#       第一手证据。🧪 而 `/run/log/syslog`（网页那个源）里**没有** robotd/webd
#       ⇒ 必须走 `--src journal`，否则会**静默 0 行**、看着像"没有错误" ✗
#    ⚠️ 判据只是"**拉得到**"（拉不到 = ssh/板子的问题，那要停）；
#       某个服务 0 行 ⇒ 只是 ⚠️ 标出来，不算失败（它可能真没说过话）。
printf '\n\033[1m──── 07-logs（journal · 我们自己的服务）────\033[0m\n'
SVCS=$(sed -n 's/^services *= *//p' "$CONF" 2>/dev/null | head -1)
[ -n "$SVCS" ] || { echo "⚠️ 读不出 $CONF 的 services —— 跳过日志那一步" >&2; SVCS=""; }
LOG_LINES=0; LOG_FAIL=""
STEP_N=$((STEP_N + 1))
_n=$(printf '%02d' "$STEP_N")
# ⭐ 顺手留一份**给人看的小结**（`07-logs.txt`）—— 否则这一步只有 `.rc`，
#   汇总里会看不见它（`loop-summary.py` 是按 `.json`/`.txt` 认步骤的）
{ printf '# 第 ⑦ 步：各服务的日志行数（%s）\n' "$(date '+%F %T')"
  printf '# ⭐ 源是 **journal**（我们自己的服务打这儿；网页那个 syslog 里没有它们）\n'
  printf '# 明细：同目录下 log-<服务>.txt\n\n'; } > "$EVID/$_n-logs.txt"
for svc in $SVCS; do
    if python3 tools/log-pull.py --src journal -u "$svc" --out "$EVID/log-$svc.txt" \
        2>"$EVID/log-$svc.err"; then
        n=$(wc -l < "$EVID/log-$svc.txt")
        LOG_LINES=$((LOG_LINES + n))
        if [ "$n" = 0 ]; then
            printf '    ⚠️ %-12s 0 行（它没说过话？）\n' "$svc"
            printf '  %-12s 0 行  ⚠️ 它没说过话\n' "$svc" >> "$EVID/$_n-logs.txt"
        else
            printf '    %-12s %s 行\n' "$svc" "$n"
            printf '  %-12s %s 行\n' "$svc" "$n" >> "$EVID/$_n-logs.txt"
        fi
    else
        LOG_FAIL="$LOG_FAIL $svc"
        printf '    ❌ %-12s 拉不到（看 %s/log-%s.err）\n' "$svc" "$EVID" "$svc"
        printf '  %-12s ❌ 拉不到（见 log-%s.err）\n' "$svc" "$svc" >> "$EVID/$_n-logs.txt"
    fi
done
printf '%s\n' 0 > "$EVID/$_n-logs.rc"
if [ -n "$LOG_FAIL" ]; then
    SUM="$SUM  ❌ logs（拉不到：$LOG_FAIL）\n"
    printf '\n\033[1m⛔ 日志都拉不到（板子/ssh 断了？）—— 停\033[0m\n'
    finish 1
fi
SUM="$SUM  ✅ logs（$LOG_LINES 行，都在 $EVID/ 里）\n"

# ── ⑧ ⭐ **资源基线**（CPU / 内存 / 唤醒 / 中断 / **SD 写** / 温度 / 频率）──────
#    ⚠️ **它不判"过不过"**（那是判据的事）—— 它**记一份基线**，让"这一圈的开销是多少"有数可查。
#       ⭐ 这正是"逐模块搭场景"要的东西（见 docs/场景搭建-原则.md 的 P1）：
#       每圈都留一份 ⇒ 换模块/换场景时**两个数一减**就是那个模块自己的账 ✓
#    ⚠️ 功耗（mA）那一栏**留空**（要 PPK 硬件，用户手里暂时没有）
#    ⚠️⚠️ **这里绝不能传 `--settle=N`（固定睡眠）** —— 🧪 2026-12-06 试过：闭环里传了 15 秒，
#       结果落下来的 SD 写是 **165.6 KB/s**（那 15 秒盖不住 `commit=120` 的回写窗口 ✗）。
#       ⇒ **用默认的"等盘静下来"那个事件**（`sync` + 轮询到不写为止，超时只兜底）✓
#       ⭐ 这正是用户那条原则的用武之地：**闭环恰好是"刚 OTA 完"那个场景**
step "resource" json env JSON=1 sh tools/resource-baseline.sh --secs=5

finish 0
