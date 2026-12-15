#!/bin/bash
# 核一张组好的镜像：① sha256 对不对 ② **挂起来，拿【场景包】当清单逐项核**
#
# 用法：  sh tools/check-image.sh [镜像路径]
#         ⚠️ 不给路径就挑 cache/ 里**最新的那张** radxa-zero3w-provisioned-*.img
#         或在仓库根 `make check-image [IMG=...]`
#
# ⭐ 为什么要有它（而不是让你手敲 sha256sum）：
#    `.sha256` 旁挂文件里记的是**文件名**（`radxa-xxx.img`，不带 `cache/`），
#    而 `sha256sum -c` 是**相对当前目录**找文件的 ——
#    🧪 站在仓库根敲 `sha256sum -c cache/xxx.img.sha256` 会报
#       "No such file or directory"，**看着像镜像坏了，其实只是路径找错了**。
#    这个坑我自己踩过一次、也让你踩过一次 → 干脆封进脚本里。
#
# ⭐⭐ **判据不写死"该有哪些服务"**（2026-12-03 改）——
#    镜像里带着 `/etc/radxa-platform/scenario`（由场景包解开时放进去），
#    这里**照它核**。于是"换一个场景"这件事**这个脚本一个字都不用改**。
#    ⚠️ 以前这里硬写着「六个服务 / 三个二进制」—— 换成 `servo-bus` 场景就会**误报**，
#       而**误报的检查器会被无视**（这条我们栽过）。
#
# ⚠️ 它验的是"**卡里有**"，不是"**开机后真的都对**"：
#    后者要真烧出来开机，跑 `make verify`（那个是 ssh 到板上跑的）。

set -eu
cd "$(dirname "$0")/.."

IMG="${1:-}"
if [ -z "$IMG" ]; then
    # ⚠️ 现在 cache/ 里会有**多个场景**的镜像（`…-servo-bus-…` / `…-full-…`），
    #    所以不给路径时**必须说清挑的是哪张、还有哪些** —— 不然"核过了"会很含糊。
    # shellcheck disable=SC2012
    cand=$(ls -t cache/radxa-zero3w-provisioned-*.img 2>/dev/null || true)
    IMG=$(printf '%s\n' "$cand" | head -1)
    n=$(printf '%s\n' "$cand" | grep -c . || true)
    if [ "$n" -gt 1 ]; then
        echo "⚠️ cache/ 里有 $n 张，挑了最新的一张（要核别的：sh tools/check-image.sh <路径>）"
        printf '%s\n' "$cand" | sed 's/^/     · /'
    fi
fi
[ -n "$IMG" ] && [ -f "$IMG" ] || {
    echo "用法：sh tools/check-image.sh [镜像路径]" >&2
    echo "      （cache/ 里没有 radxa-zero3w-provisioned-*.img —— 先 make image）" >&2
    exit 2
}
SHA="$IMG.sha256"
[ -f "$SHA" ] || { echo "❌ 缺旁挂校验文件 $SHA" >&2; exit 2; }

bad=0
ok() { printf '  ✅ %s\n' "$*"; }
no() { printf '  ❌ %s\n' "$*"; bad=1; }

echo "== 核：$IMG =="
ls -l "$IMG" | awk '{printf "   大小 %.2f GB（%s 字节）\n", $5/1024/1024/1024, $5}'

echo
echo "── ① sha256（重算一遍）──"
# ⚠️ 必须 cd 到镜像所在目录再跑 —— 旁挂文件里记的是文件名，不是路径
if ( cd "$(dirname "$IMG")" && sha256sum -c "$(basename "$SHA")" >/dev/null 2>&1 ); then
    ok "$(cut -c1-16 "$SHA")… 校验一致"
else
    no "sha256 对不上 —— 这个文件坏了（重下 / 重烧）"
fi

echo
echo "── ② 挂起来看里面有什么（只读）──"
LOOP=$(sudo losetup --find --show --partscan "$IMG")
cleanup() { sudo umount /mnt/imgcheck 2>/dev/null || true; sudo losetup -d "$LOOP" 2>/dev/null || true; }
trap cleanup EXIT
sudo mkdir -p /mnt/imgcheck
sudo mount -o ro "${LOOP}p1" /mnt/imgcheck
M=/mnt/imgcheck

# ── 场景元数据：**下面所有判据的清单都从这里来** ────────────────────
SCEN="$M/etc/radxa-platform/scenario"
SCEN_NAME=""; SCEN_SVCS=""; SCEN_MODS=""
if [ -f "$SCEN" ]; then
    SCEN_NAME=$(sed -n 's/^scenario=//p' "$SCEN" | head -1)
    SCEN_SVCS=$(sed -n 's/^services=//p' "$SCEN" | head -1 | tr ',' ' ')
    SCEN_MODS=$(sed -n 's/^modules=//p' "$SCEN" | head -1 | tr ',' ' ')
    ok "场景：$(printf '\033[1m%s\033[0m' "$SCEN_NAME")（服务 $(printf '%s' "$SCEN_SVCS" | wc -w) 个 · 内核模块 $(printf '%s' "$SCEN_MODS" | wc -w) 个）"
else
    no "卡里没有 /etc/radxa-platform/scenario —— 这张卡不是 【make image（场景版）】出的"
fi

echo "   · ⭐⭐ 动态加载器 / usrmerge（没有它 = **任何 ELF 都跑不起来 = 这张卡是砖**）"
#    🧪 2026-12-03 真出过：解场景包时 tar 把镜像的 `/lib -> usr/lib` 换成了**真目录**，
#       于是 `/lib/ld-linux-aarch64.so.1` 没了 → 连 systemd 都起不来。
#       ⚠️ 而**别的检查全没抓到**（它们以 root 查"文件在不在"，不是"能不能跑"）。
if sudo test -L "$M/lib"; then
    ok "/lib 还是软链（$(readlink "$M/lib")）—— usrmerge 没断"
else
    no "/lib 不是软链了（被换成真目录？usrmerge 断了 → 动态加载器多半也没了）"
fi
if sudo ls "$M"/lib/ld-linux-*.so.* "$M"/usr/lib/ld-linux-*.so.* >/dev/null 2>&1; then
    ok "动态加载器在（$(basename "$(sudo ls "$M"/lib/ld-linux-*.so.* "$M"/usr/lib/ld-linux-*.so.* 2>/dev/null | head -1)")）"
else
    no "⛔ **找不到动态加载器** —— 这张卡烧上去起不来（任何 ELF 都缺 loader）"
fi

echo "   · ⭐ 版本戳（这是哪张卡）"
if [ -f "$M/etc/radxa-platform-release" ]; then
    # shellcheck disable=SC1091
    . "$M/etc/radxa-platform-release"
    ok "v${VERSION:-?} · ${BUILD_ID:-?}$( [ "${BUILD_DIRTY:-}" = yes ] && echo ' ⚠️ 脏（不可复现）')"
else
    no "没有版本戳 —— 这张卡不是 make image 出的（或是版本管控之前的老卡）"
fi

# ── 场景包完整性：**包里说装了什么，卡里就得是那个** ────────────────
echo "   · ⭐ 场景包完整性（拿包里的 SHA256SUMS 重算一遍）"
if [ -f "$M/etc/radxa-platform/SHA256SUMS" ]; then
    n=$(sudo grep -c . "$M/etc/radxa-platform/SHA256SUMS" 2>/dev/null || echo 0)
    if ( cd "$M" && sudo sha256sum -c etc/radxa-platform/SHA256SUMS >/dev/null 2>&1 ); then
        ok "$n 个文件全对"
    else
        no "有文件对不上 SHA256SUMS —— 卡里的东西和场景包说的不一样"
    fi
else
    no "没有 /etc/radxa-platform/SHA256SUMS"
fi

# ── 服务：enable / unit / ExecStart（清单 = 场景说它装了什么）────────
echo "   · 服务 enable + ExecStart 在卡里（按场景清单：$SCEN_SVCS）"
for s in $SCEN_SVCS; do
    [ -L "$M/etc/systemd/system/multi-user.target.wants/$s.service" ] || no "$s 没 enable"
    u="$M/etc/systemd/system/$s.service"
    [ -f "$u" ] || { no "$s 的 unit 不在卡里"; continue; }
    exe=$(sed -n 's/^ExecStart=\([^ ]*\).*/\1/p' "$u" | head -1)
    case "$exe" in
        /*) [ -x "$M$exe" ] || no "$s → $exe（卡里没有！）" ;;
        *)  no "$s 的 ExecStart 不是绝对路径：$exe" ;;
    esac
done
echo "   · drop-in（有环境变量的服务应该有）"
for s in $SCEN_SVCS; do
    u="$M/etc/systemd/system/$s.service"; [ -f "$u" ] || continue
    grep -q '^Environment=' "$u" && continue            # unit 自己带值 → 不用 drop-in
    # ⚠️ 名字是 `10-machine.conf`（2026-12-04 起带序号）—— systemd 的 drop-in **按文件名字典序叠加**：
    #    `10-` 是机器那一层、`20-` 是这个场景那一层（**看一眼目录就知道谁盖谁**）。
    #    这里查的是**机器那一层**在不在（场景那一层是可选的，不查）。
    f="$M/etc/systemd/system/$s.service.d/10-machine.conf"
    [ -f "$f" ] && ok "$(printf '%-16s %s' "$s" "$(grep Environment "$f" | sed 's/^ *//')")" || true
done

# ── 内核模块：场景声明的，卡里要有；依赖方向要对 ────────────────────
if [ -n "$SCEN_MODS" ]; then
    echo "   · 内核模块（场景声明了 $SCEN_MODS）"
    KV=$(ls "$M/lib/modules" | head -1)
    for m in $SCEN_MODS; do
        [ -f "$M/lib/modules/$KV/updates/$m.ko" ] || no "$m.ko 不在卡里"
        grep -q "^updates/$m.ko:" "$M/lib/modules/$KV/modules.dep" 2>/dev/null \
            || no "$m.ko 在，但 modules.dep 里没有它的条目（depmod 没生效？）"
    done
    # ⭐ 内核自带的模块**不许反过来依赖**我们装的（依赖方向反了 = 符号撞车，
#       症状是骗人的 Exec format error —— 见 cmemory/07-外设与守护.md F.10）
    for m in $SCEN_MODS; do
        rev=$(grep -E "^kernel/[^:]*:.*updates/$m\.ko( |$)" "$M/lib/modules/$KV/modules.dep" 2>/dev/null || true)
        [ -n "$rev" ] && no "$m：内核模块反过来依赖它 → 符号撞车：$rev"
    done
fi

# ── ⭐ 卡里的二进制 / 运行库 == cache/prebuilt/ 里那份（防装了个【旧的】进去）──
#    清单**从卡里现读**：凡是 cache/prebuilt/ 里有同名的，就该逐字节相同。
#    ⭐ `/usr/lib` 也扫（2026-15 加）：第三方运行库走场景的 `libs =` 那条路进卡 ✓
#       ⚠️ 那里面绝大多数文件在 prebuilt 里**没有同名**的 ⇒ 自动跳过 ✓（不拖慢、不误报 ✓）
echo "   · 卡里的二进制 / 运行库 == cache/prebuilt/ 里那份"
n_bin=0
for b in "$M"/usr/local/bin/* "$M"/usr/local/sbin/* "$M"/usr/lib/*; do
    [ -f "$b" ] || continue
    n="$(basename "$b")"
    [ -f "cache/prebuilt/$n" ] || continue          # 不是从 prebuilt 来的（比如 .sh 脚本）
    a=$(sha256sum "$b" 2>/dev/null | cut -c1-12)
    p=$(sha256sum "cache/prebuilt/$n" 2>/dev/null | cut -c1-12)
    n_bin=$((n_bin + 1))
    [ "$a" = "$p" ] && ok "$(printf '%-16s 一致（%s）' "$n" "$a")" \
                    || no "$(printf '%-16s 卡里 %s ≠ prebuilt %s' "$n" "$a" "$p")"
done
[ "$n_bin" = 0 ] && echo "     （这个场景没有从 prebuilt 来的二进制？）"

# ── 和场景无关的两样（基础镜像那一层，老卡上手工做过）────────────────
#    ⭐⭐ 起因是**新烧的卡上少了这两样**，见 cmemory/13-烧录前检查表.md
echo "   · ⭐ 免密 sudo（make deploy-* 全靠它：非交互 ssh + sudo install）"
if ls "$M"/etc/sudoers.d/010-* >/dev/null 2>&1; then
    # ⚠️ sudoers 是 `440 root:root`（**应该的**）→ 普通用户读不了，所以这里要 sudo
    ok "$(basename "$(ls "$M"/etc/sudoers.d/010-* | head -1)")（$(sudo grep -h NOPASSWD "$M"/etc/sudoers.d/010-* 2>/dev/null | head -1 | sed 's/^ *//')）"
else
    no "没有 /etc/sudoers.d/010-* —— **新卡上 make deploy-* 会全废**"
fi
echo "   · ⭐ i2c-tools（架构 B.2 第 1/6 步 + tools/verify-board.sh 要用）"
[ -x "$M/usr/sbin/i2cdetect" ] && ok "i2cdetect 在" || no "没有 i2cdetect —— B.2 那套核验流程会降级"

# ⭐⭐ OTA 工具（2026-12-03 加）—— ⚠️ 它们**必须在这张卡里**，
#     因为"板子自己更新"靠的就是它们；而且**它们不在场景包里**（见 board/README 三·五）。
echo "   · ⭐ OTA 工具（板子自己拉包更新，靠的就是这两个）"
[ -x "$M/usr/local/sbin/apply-scenario" ] && ok "/usr/local/sbin/apply-scenario（root 内部）" \
    || no "没有 apply-scenario —— 这张卡**不能 OTA**"
[ -x "$M/usr/local/bin/radxa-ota" ] && ok "/usr/local/bin/radxa-ota（给人敲）" \
    || no "没有 radxa-ota（或者放错目录了：放 sbin 的话普通用户敲不到）"

# ⭐⭐ `/etc/hosts` 里必须有【自己的】主机名 —— 不然**每一次 sudo 要 20 秒**
#      🧪 2026-12-03 实测：20 115 ms → 61 ms（快 330 倍）。详见 cmemory/04-实测数字.md A.6。
echo "   · ⭐⭐ /etc/hosts 里有自己的主机名（没有的话每次 sudo 20 秒）"
# ⚠️ 期望值取 **`provision.env` 的 HOSTNAME**（和 make-image 用的是同一个来源）——
#    **不能读镜像里的 `/etc/hostname`**：那要到**首启**跑 `hostnamectl` 才改，
#    构建时还是基线的 `radxa-zero3`。🧪 第一版就是这么误报的。
host_in_img="$(sed -n 's/^HOSTNAME="\{0,1\}\([^"]*\)"\{0,1\}$/\1/p' cache/provision.env 2>/dev/null | head -1)"
if [ -n "$host_in_img" ]; then
    if sudo grep -qE "^127\.0\.1\.1[[:space:]]+$host_in_img([[:space:]]|$)" "$M/etc/hosts" 2>/dev/null; then
        ok "127.0.1.1 $host_in_img 在"
    else
        no "/etc/hosts 里没有 127.0.1.1 $host_in_img —— **这张卡的每次 sudo 会慢 20 秒**"
    fi
else
    no "从 cache/provision.env 读不到 HOSTNAME"
fi

echo
if [ "$bad" = 0 ]; then
    printf '  \033[1m✅ 这张卡没毛病，可以烧\033[0m'
    [ -n "$SCEN_NAME" ] && printf '（场景 %s）' "$SCEN_NAME"
    printf '\n'
    echo "  ⚠️ 但这只证明【卡里有】—— 开机后到底对不对，要烧出来跑 \`make verify\`"
else
    printf '  \033[1m❌ 有没过的\033[0m\n'
fi
exit "$bad"
