# 本仓的环境设置（PATH / PyPI 镜像）
#
# 用法（**在仓库根**跑 —— ⛔ 不写死别人的家目录，搬走就废 ✗）：
#   source env.sh
#
# 为什么需要它：
#   ~/.local/bin（uv）和 ~/.cargo/bin（cargo / cargo-zigbuild）只在"**登录 shell**"
#   才被加进 PATH（靠 ~/.profile）。而**脚本 / SSH 命令 / VSCode 任务 / 非登录 shell
#   都读不到 ~/.profile** —— 于是你就撞上 `cargo: command not found`。
#   这个文件把这件事显式化，任何地方 source 一下就有。
#
# 注意：`source`（不是 `sh` 或 `./`）。用 `sh env.sh` 的话，export 只作用于子进程，
#       当前 shell 什么也拿不到 —— 这是新手最常踩的一个坑。

# ── PATH：用户自己装的工具都在这两个目录 ──────────────────────────
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:/usr/local/bin:$PATH"

# ── 交叉编译（S1/S2 用）────────────────────────────────────────
export DUCK_SYSROOT="${DUCK_SYSROOT:-$HOME/.cache/duck-sysroot}"

# ── Python / uv ────────────────────────────────────────────────
# 大包下载别被 uv 默认的 30s HTTP 超时掐断（训练仓的 README 里也写了这条）
export UV_HTTP_TIMEOUT="${UV_HTTP_TIMEOUT:-600}"
# PyPI 国内镜像。用户级配置在 ~/.config/uv/uv.toml（对所有项目生效），
# 这里再显式声明一遍，避免"换个 shell 就忘了配过"。
export UV_DEFAULT_INDEX="${UV_DEFAULT_INDEX:-https://pypi.tuna.tsinghua.edu.cn/simple}"

# ── 自证：把关键工具的版本打出来，一眼就知道环境对不对 ─────────────
echo "env.sh 已加载："
for t in uv cargo rustc zig cargo-zigbuild; do
    if command -v "$t" >/dev/null 2>&1; then
        printf '  %-16s %s\n' "$t" \
            "$(case "$t" in
                 zig) zig version 2>&1 ;;
                 *)   "$t" --version 2>&1 | head -1 ;;
               esac)"
    else
        printf '  %-16s ❌ 不在 PATH\n' "$t"
    fi
done
printf '  %-16s %s\n' "DUCK_SYSROOT" "$DUCK_SYSROOT"
