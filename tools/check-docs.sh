#!/bin/sh
# 文档体检：**索引里写的文件，真的存在吗？**
#
#   sh tools/check-docs.sh
#
# ── 为什么要它 ──────────────────────────────────────────────────
#   文档之间靠**相对链接**互相指（README 的索引、CLAUDE.md 的指针、各 doc 的"见 XXX"）。
#   ⚠️ **重命名/搬目录之后，链接会静默失效** —— 点进去 404，而没有任何东西会提醒你。
#   🧪 2026-12-01 那天搬 `board/camd` → `board/camera`、`board/tlv320aic3x` → `board/audio/`，
#      全靠**手工 grep 找引用**；漏一处就没人知道。
#
# ⭐ 这条思路是从 MCU 那套记忆框架借的（`render_claude_md.py --check`）：
#    他们的判据是"**生成物和片段一致吗**"，我们没那层渲染，但有等价的一条 ——
#    "**索引和实物一致吗**"。判据都是**退出码**，不靠人眼。
#
# ⚠️ 它只管**相对路径的文件链接**：http(s) / 锚点 `#xx` / mailto 不查
#    （查外链要联网，而且会因网络时变而误报 —— 那种"判据"没人会信）。

set -u
cd "$(dirname "$0")/.."

bad=0
n_files=0
rm -f /tmp/check-docs-bad          # ⚠️ 先清掉上次跑的残留（下面那个子 shell 往里累加）

# 查哪些文件：所有被 git 跟踪的 .md（git ls-files 会跳过 cache/ 之类）
#
# ⚠️⚠️ **`-c core.quotePath=false` 不能省。**
#    git 默认会把**非 ASCII 路径转义**成 `"cmemory/11-\345\275\223..."`（加引号 + 八进制）——
#    于是 `for md in $(...)` 拿到的是**那串转义文本**，`grep` 打不开它 → **静默跳过**。
#    🧪 2026-12-02 实测：**所有中文文件名的文档一直被跳过**，而脚本照样报"✅ 都指得到实物"。
#    ⚠️ 而且**负向验证也没抓到它** —— 我当时改坏的是 `README.md`（纯 ASCII 名）。
#    ⭐ 又一次：**"✅ 干净"在证明它之前什么都不算** —— 而且**负向验证也要挑对样本**。
for md in $(git -c core.quotePath=false ls-files '*.md' 2>/dev/null); do
    n_files=$((n_files + 1))
    dir=$(dirname "$md")
    # 抽出 markdown 链接的目标：](target)
    # ⚠️ 只取 `](...)` 里的东西；`![...](...)` 图片也一并查（它们也是相对路径）
    grep -o ']([^)]*)' "$md" 2>/dev/null | sed 's/^](//; s/)$//' | while IFS= read -r raw; do
        # 去掉锚点
        target=${raw%%#*}
        [ -n "$target" ] || continue
        case "$target" in
            http://*|https://*|mailto:*|ftp://*) continue ;;
        esac
        # 相对本文件所在目录解析
        if [ "$dir" = "." ]; then p="$target"; else p="$dir/$target"; fi
        # 归一化 ./ 与 a/../b
        while :; do
            p2=$(printf '%s' "$p" | sed 's|^\./||; s|/[^/]*/\.\./|/|')
            [ "$p2" = "$p" ] && break
            p="$p2"
        done
        if [ ! -e "$p" ]; then
            printf '  ❌ %s\n       指向不存在的：%s\n' "$md" "$target"
            # ⚠️ while 在管道里 = 子 shell，改不了外面的 bad；用文件传信号
            echo x >> /tmp/check-docs-bad
        fi
    done
done

# 子 shell 里改不了变量，用临时文件收信号
if [ -s /tmp/check-docs-bad ]; then
    bad=$(wc -l < /tmp/check-docs-bad)
fi
rm -f /tmp/check-docs-bad

echo
if [ "$bad" = 0 ]; then
    printf '  ✅ %s 个文档，链接都指得到实物\n' "$n_files"
else
    printf '  ⚠️ 有 %s 处链接指向不存在的文件 —— 多半是**改了名字/搬了目录**忘了跟\n' "$bad"
    exit 1
fi
