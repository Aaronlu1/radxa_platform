#!/bin/sh
# 引号体检：**双引号里不许有【未转义的反引号】**
#
# ── 为什么要它 ──────────────────────────────────────────────────
#   🧪 这条坑在这个仓库**栽了 9 次**（2026-12-02 ~ 12-04），换了好几个壳：
#      脚本里 / `git commit -m` 里 / 不加引号的 heredoc 里 / 嵌套的工具调用里 / Python 字符串里
#   ⭐ **根因只有一个**：**反引号 = 命令替换** —— 而且在**双引号里照样生效** ✗
#      所以 `echo "跑 `make verify`"` 会**真的去执行** `make verify` ✗
#
# ── 判据（为什么是"双引号里"这一条）──────────────────────────────
#   · **单引号里**：反引号是**字面量** ✓ 安全
#   · **注释里**：整行都是字面量 ✓ 安全
#   · **双引号里**：⚠️ **会被执行** ✗ ← 只有这一种是坑
#   · 双引号外：本来就要执行 ✓ 合法
#   ⇒ 所以只报"**双引号内、且没被反斜杠转义**"的那些 ✓ —— **不误报合法的命令替换** ✓
#      （⭐ 误报的检查器会被无视 —— 这条规矩这仓库栽过）
#
# ⚠️ 它只管**仓库里的文件**。而"我在工具调用里手打的一行"**没有检查兜底** ✗ ——
#    那一半只能靠流程：**引号层数 ≥2 就改走文件**（见 01-准则与工作方式 · 引号五条）。
#
# 用法：  sh tools/check-quotes.sh          # make check 里的一段
#         sh tools/check-quotes.sh -v       # 把命中的行也打出来

exec python3 -I - "$@" <<'PYEOF'
import os
import sys
from pathlib import Path

VERBOSE = "-v" in sys.argv[1:]

# 扫哪些：板上/shell 脚本 + Makefile + systemd unit（unit 里也有 ExecStart 的引号）
EXTS = {".sh", ".service", ".rules", ".conf"}
NAMES = {"Makefile"}

# 跳过：镜像/编译产物/版本库
SKIP_DIRS = {".git", "target", "cache", "node_modules"}


def unescaped_backtick_in_double_quotes(line: str):
    """返回第一个"双引号内、未转义的反引号"的列号（1 起）；没有就 None。

    ⭐ 这是一个**小状态机**（单引号 / 双引号 / 反斜杠转义 / 注释）——
       不能拿正则糊过去：`#` 在引号里不是注释、`'` 在双引号里不是引号。
    """
    in_s, in_d = False, False
    i = 0
    while i < len(line):
        c = line[i]
        if c == "\\" and not in_s:      # 反斜杠：吃掉下一个字符（单引号里它不转义）
            i += 2
            continue
        if in_s:
            if c == "'":
                in_s = False
        elif in_d:
            if c == '"':
                in_d = False
            elif c == "`":
                return i + 1            # ⚠️ 双引号里 + 没转义 = 会被执行 ✗
        else:
            if c == "'":
                in_s = True
            elif c == '"':
                in_d = True
            elif c == "`":
                pass                    # 双引号外：合法的命令替换 ✓
            elif c == "#":
                return None             # 注释：这行到此为止 ✓
        i += 1
    return None


bad = []
n_files = 0
for root, dirs, files in os.walk("."):
    dirs[:] = [d for d in dirs if d not in SKIP_DIRS]
    for f in files:
        p = Path(root) / f
        if p.suffix not in EXTS and p.name not in NAMES:
            continue
        # ⚠️ **跳过自己** —— 这个检查器里要**比较**反引号字符（`c == "`"`），
        #    那不可能是"会被执行"的意思 ✗ 自检是循环的，没意义。
        if p.name == "check-quotes.sh":
            continue
        n_files += 1
        try:
            text = p.read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        for ln, line in enumerate(text.splitlines(), 1):
            col = unescaped_backtick_in_double_quotes(line)
            if col is not None:
                bad.append((p, ln, col, line.strip()))

if bad:
    print(f"  ⛔ {len(bad)} 处：**双引号里的反引号会被当命令执行** ✗")
    for p, ln, col, line in bad:
        print(f"     {p}:{ln}:{col}")
        if VERBOSE:
            print(f"       {line}")
    print("     ⭐ 修法二选一：改成【单引号】✓ ／ 中文里用「」✓")
    print("       （⛔ 不要只加反斜杠 —— 下一个人看不懂那是在躲什么）")
    sys.exit(1)

print(f"  ✅ 干净：扫了 {n_files} 个文件，双引号里没有未转义的反引号")
print(f"     （⚠️ 它只管【仓库里的文件】—— 手打的一行命令没有检查兜底，")
print(f"        那一半靠流程：**引号层数 ≥2 就改走文件**）")
PYEOF
