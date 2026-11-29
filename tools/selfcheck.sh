#!/bin/sh
# 工具链自检 —— S1 的起点
#
# 用法：
#   sh ~/radxa_platform/p1-base/selfcheck.sh
#   sh ~/radxa_platform/p1-base/selfcheck.sh > ~/radxa_platform/p1-base/selfcheck-$(date +%F).txt
#
# 设计原则：**每一项都告诉你"它为什么在这里"**，而不是只打一个 ✅。
# 因为你要的不是"装齐了"，是"知道每一环存在的理由"。

set -u
PATH="$HOME/.local/bin:$HOME/.cargo/bin:/usr/local/bin:$PATH"
export PATH

FAIL=0

hdr() { printf '\n=== %s\n' "$*"; }

# 检查一个命令；$2 是"它为什么需要存在"
tool() {
    name="$1"; why="$2"; shift 2
    if p=$(command -v "$name" 2>/dev/null); then
        printf '  ✅ %-22s %s\n       └ %s\n' "$name" "$p" "$why"
    else
        printf '  ❌ %-22s 缺\n       └ %s\n' "$name" "$why"
        FAIL=1
    fi
}

hdr "1. 交叉编译链 —— 每一个为什么在这里"
tool rustc            "把 Rust 编成机器码"
tool cargo            "Rust 的构建工具"
tool rustup           "管工具链和 target"
tool zig              "提供**链接期**的 C 工具链（crt + libc），不必装整套交叉 gcc"
tool cargo-zigbuild   "让 cargo 用 zig 去链接。⚠️ 不能降到 0.20.x（会挂 --fix-cortex-a53-843419）"
tool qemu-aarch64-static "在 x86_64 上**执行** aarch64 程序；chroot 进镜像也靠它"

hdr "2. 工具版本"
printf '  rustc            %s\n' "$(rustc --version 2>&1)"
printf '  cargo            %s\n' "$(cargo --version 2>&1)"
printf '  zig              %s\n' "$(zig version 2>&1)"     # 注意：zig 是 `zig version`，没有 --
printf '  cargo-zigbuild   %s\n' "$(cargo-zigbuild --version 2>&1)"
printf '  qemu-aarch64     %s\n' "$(qemu-aarch64-static --version 2>&1 | head -1)"
printf '  uv               %s\n' "$(uv --version 2>&1 | head -1)"

hdr "3. 目标架构（target）"
if rustup target list --installed 2>/dev/null | grep -qx aarch64-unknown-linux-gnu; then
    echo "  ✅ aarch64-unknown-linux-gnu 已安装"
else
    echo "  ❌ 缺 aarch64-unknown-linux-gnu  →  rustup target add aarch64-unknown-linux-gnu"
    FAIL=1
fi

hdr "4. aarch64 sysroot（它为什么必须和板子上的发行版一致？）"
S="${DUCK_SYSROOT:-$HOME/.cache/duck-sysroot}"
if [ -d "$S" ]; then
    echo "  ✅ $S   $(du -sh "$S" 2>/dev/null | cut -f1)"
    n=$(find "$S" -name '*.deb' 2>/dev/null | wc -l)
    echo "     .deb 文件数: $n   （0 = 已被解开，这是正常的）"
else
    echo "  ❌ $S 不存在  →  cd ~/microduck && sh scripts/cross-sysroot.sh"
    FAIL=1
fi

hdr "5. binfmt（让内核认识 aarch64 二进制）"
if [ -e /proc/sys/fs/binfmt_misc/qemu-aarch64 ]; then
    echo "  ✅ 已注册"
else
    echo "  ❌ 未注册  →  sudo apt install qemu-user-static binfmt-support"
    FAIL=1
fi

hdr "6. 宿主机与目标对照（这是 S1 的核心矛盾）"
printf '  本机架构      %s\n' "$(uname -m)"
printf '  本机 glibc    %s\n' "$(ldd --version 2>/dev/null | head -1)"
printf '  目标架构      aarch64（ARM）  ← 指令集不同，所以机器码互不认识\n'
printf '  目标 glibc    Debian 13 trixie = 2.41  ← 链接目标不能高于它\n'

hdr "7. Python 环境（S3 仿真用）"
printf '  系统 python3  %s\n' "$(python3 --version 2>&1)"
printf '  pip           %s\n' "$(python3 -m pip --version 2>&1 | head -1)"
echo "     └ Ubuntu 24.04 的系统 Python 是**被托管的** → 直接 pip install 会报"
echo "       externally-managed-environment。正确做法是用 venv（见 S3）。"

hdr "结论"
if [ "$FAIL" = 0 ]; then
    echo "  ✅ 交叉编译链齐了。下一步：S2 编一个 daemon"
else
    echo "  ❌ 有缺项（见上面标 ❌ 的行）"
fi
exit "$FAIL"
