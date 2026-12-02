#!/bin/bash
# 核一张组好的镜像：① sha256 对不对 ② **挂起来看里面到底有什么**
#
# 用法：  sh tools/check-image.sh [镜像路径]
#         ⚠️ 不给路径就挑 cache/ 里**最新的那张** radxa-zero3w-provisioned-*.img
#         或在仓库根 `make check-image`
#
# ⭐ 为什么要有它（而不是让你手敲 sha256sum）：
#    `.sha256` 旁挂文件里记的是**文件名**（`radxa-xxx.img`，不带 `cache/`），
#    而 `sha256sum -c` 是**相对当前目录**找文件的 ——
#    🧪 站在仓库根敲 `sha256sum -c cache/xxx.img.sha256` 会报
#       "No such file or directory"，**看着像镜像坏了，其实只是路径找错了**。
#    这个坑我自己踩过一次、也让你踩过一次 → 干脆封进脚本里。
#
# ⚠️ 它验的是"**卡里有**"，不是"**开机后真的都对**"：
#    后者要真烧出来开机，跑 `make verify`（那个是 ssh 到板上跑的）。

set -eu
cd "$(dirname "$0")/.."

IMG="${1:-}"
if [ -z "$IMG" ]; then
    # shellcheck disable=SC2012
    IMG=$(ls -t cache/radxa-zero3w-provisioned-*.img 2>/dev/null | head -1 || true)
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

echo "   · 三个二进制在不在、可不可执行"
for b in robotd servoprobe webd; do
    [ -x "$M/usr/local/bin/$b" ] \
        && ok "$(printf '%-12s %s 字节' "$b" "$(stat -c %s "$M/usr/local/bin/$b")")" \
        || no "$b 不在或不可执行"
done

echo "   · 六个服务 enable"
for s in aic3104-mixer tofd audiod robotd camd webd; do
    [ -L "$M/etc/systemd/system/multi-user.target.wants/$s.service" ] || no "$s 没 enable"
done
[ "$bad" = 0 ] && ok "六个都 enable 了"

echo "   · 每个 unit 的 ExecStart 在卡里"
for s in aic3104-mixer tofd audiod robotd camd webd; do
    u="$M/etc/systemd/system/$s.service"; [ -f "$u" ] || continue
    exe=$(sed -n 's/^ExecStart=\([^ ]*\).*/\1/p' "$u" | head -1)
    [ -x "$M$exe" ] || no "$s → $exe（卡里没有！）"
done
[ "$bad" = 0 ] && ok "六个 ExecStart 都在"

echo "   · ⭐ 版本戳（这是哪张卡）"
if [ -f "$M/etc/radxa-platform-release" ]; then
    # shellcheck disable=SC1091
    . "$M/etc/radxa-platform-release"
    ok "v${VERSION:-?} · ${BUILD_ID:-?}$( [ "${BUILD_DIRTY:-}" = yes ] && echo ' ⚠️ 脏（不可复现）')"
else
    no "没有版本戳 —— 这张卡不是 make image 出的（或是版本管控之前的老卡）"
fi

echo "   · drop-in（机器特有的值）"
for s in robotd webd; do
    f="$M/etc/systemd/system/$s.service.d/machine.conf"
    [ -f "$f" ] && ok "$(printf '%-8s %s' "$s" "$(grep Environment "$f" | sed 's/^ *//')")" \
                || no "$s 没有 drop-in"
done

# ⭐⭐ 下面两条是 2026-12-02 补的 —— 起因是**新烧的卡上少了这两样**，
#    而它们是"老卡上手工做过的"（见 docs/烧录前检查表.md）。
echo "   · ⭐ 免密 sudo（make deploy-* 全靠它：非交互 ssh + sudo install）"
if ls "$M"/etc/sudoers.d/010-* >/dev/null 2>&1; then
    # ⚠️ sudoers 文件是 `440 root:root`（**应该的**）→ 普通用户读不了，
    #    所以这里要用 sudo（脚本本来就已经在 sudo 挂载了）
    ok "$(basename "$(ls "$M"/etc/sudoers.d/010-* | head -1)")（$(sudo grep -h NOPASSWD "$M"/etc/sudoers.d/010-* 2>/dev/null | head -1 | sed 's/^ *//')）"
else
    no "没有 /etc/sudoers.d/010-* —— **新卡上 make deploy-* 会全废**"
fi
echo "   · ⭐ i2c-tools（架构 B.2 第 1/6 步 + tools/verify-board.sh 要用）"
if [ -x "$M/usr/sbin/i2cdetect" ]; then
    ok "i2cdetect 在"
else
    no "没有 i2cdetect —— B.2 那套核验流程会降级"
fi

echo "   · ⭐ 卡里的二进制 == cache/prebuilt/ 里那份（防装了个【旧的】进去）"
for b in robotd servoprobe webd; do
    a=$(sha256sum "$M/usr/local/bin/$b" 2>/dev/null | cut -c1-12)
    p=$(sha256sum "cache/prebuilt/$b" 2>/dev/null | cut -c1-12)
    [ "$a" = "$p" ] && ok "$(printf '%-12s 一致（%s）' "$b" "$a")" \
                    || no "$(printf '%-12s 卡里 %s ≠ prebuilt %s' "$b" "$a" "$p")"
done

echo
if [ "$bad" = 0 ]; then
    printf '  \033[1m✅ 这张卡没毛病，可以烧\033[0m\n'
    echo "  ⚠️ 但这只证明【卡里有】—— 开机后到底对不对，要烧出来跑 \`make verify\`"
else
    printf '  \033[1m❌ 有没过的\033[0m\n'
fi
exit "$bad"
