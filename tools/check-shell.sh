#!/bin/sh
# check-shell.sh —— ⭐ **"Makefile 用哪个解释器跑它"和"它自己声明的 shebang"对得上吗**
#
# ── 为什么要有这一条 ─────────────────────────────────────────────
#   🧪 2026-12-04：`make drift` **根本跑不起来** ——
#      `tools/drift.sh` 头一行是 `#!/bin/bash`（里面用了 `<(...)` 进程替换），
#      而 Makefile 里写的是 `sh tools/drift.sh` → dash 解析到那个 `(` 就报
#      `Syntax error: "(" unexpected`。
#
#   ⚠️ **而且已有的判据抓不到它**：`make check` 的"脚本语法"那一段是
#      **按 shebang 分派**的（声明 bash 就用 `bash -n`）→ 语法检查**是过的**，
#      它检查的是"这个文件作为 bash 合不合法"，**不是**"Makefile 会不会用 bash 跑它"。
#      ⇒ 两件事都合法，**合起来是坏的**。
#
#   ⭐ 这正是 [02-通用机制] 那条"判据自己也会烂"的又一例：
#      **永远报错**（假警报）——这里更彻底：它连跑都跑不起来，
#      而 `make drift` 在焦点页上是被列进"四条机械判据"里的。
#
# ── 判据 ────────────────────────────────────────────────────────
#   把 Makefile 里每个 `sh <路径>.sh` 抠出来，看那个文件头一行是不是 bash：
#     声明 bash + 用 sh 调  → ❌（dash 不认 bash 的语法）
#     声明 sh + 用 bash 调  → 不算错（bash 是 sh 的超集），只提一句
#
# ⚠️ 只管 **Makefile 直接调的**那些 —— 脚本之间互相调（`sh x.sh`）也值得管，
#    但那样要排除注释和文档里的例子，容易误报；先只做**入口**这一层。

set -u
cd "$(dirname "$0")/.." || exit 2

[ -f Makefile ] || { echo "❌ 找不到 Makefile"; exit 2; }

# ⚠️ **注释行要刨掉** —— 🧪 第一版没刨，于是把 Makefile 里一句
#    "这里原来写的是 `sh tools/verify-board.sh $$IP`（本地跑）"的**注释**当成了调用，
#    报了一个不存在的 ❌。**判据自己先得别误报**（不然就变成"狼来了"）。
live=$(grep -v '^[[:space:]]*#' Makefile)

# `sh   tools/xxx.sh`（前面不能是字母/下划线，免得把 `bash` 也 match 进来）
targets=$(printf '%s\n' "$live" \
    | grep -oE '(^|[^A-Za-z_])sh[ 	]+[A-Za-z0-9_./-]+\.sh' \
    | grep -oE '[A-Za-z0-9_./-]+\.sh' | sort -u)

[ -n "$targets" ] || { echo "  （Makefile 里没有 sh 调的脚本）"; exit 0; }

bad=0
warn=0
printf '     Makefile 用 sh 调的脚本，它们的 shebang：\n'
for f in $targets; do
    if [ ! -f "$f" ]; then
        printf '     ❌ %-34s **文件不在**（Makefile 会当场报 not found）\n' "$f"
        bad=1
        continue
    fi
    first=$(head -1 "$f")
    case "$first" in
        *bash*)
            # ⭐ **留着 bash 的 shebang 也行**，但那就必须用 `bash` 调 —— 两种改法任选
            printf '     ❌ %-34s 声明 bash，却用 `sh` 调（dash 不认 `<( )` 这类）\n' "$f"
            bad=1
            ;;
        *sh*)
            printf '     ✅ %-34s %s\n' "$f" "$first"
            ;;
        *)
            printf '     ⚠️ %-34s 头一行不是 shebang：%s\n' "$f" "$first"
            warn=1
            ;;
    esac
done

if [ "$bad" != 0 ]; then
    printf '\n  ⛔ 有对不上的 —— 两种改法（任选一种，**别两边都不动**）：\n'
    printf '     · Makefile 那边改成 `bash <路径>`\n'
    printf '     · 或者把脚本改成纯 POSIX（去掉 `<( )` / 数组 / `[[ ]]`）\n'
    exit 1
fi

[ "$warn" != 0 ] && printf '  ⚠️ 有头一行不认出来的（上面标 ⚠️）—— 看一眼是不是漏了 shebang\n'
printf '     ✅ 都对得上（没有"声明 bash 却用 sh 调"的）\n'
exit 0
