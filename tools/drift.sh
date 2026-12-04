#!/bin/bash
# 漂移检查：**板上有什么是镜像里没有的**（反之亦然）
#
# 用法：  sh tools/drift.sh [镜像]        或   make drift
#         ⚠️ 板子要在线（走 ssh）
#
# ⭐⭐ 为什么要有它 —— 这是对一句批评的回答：
#    用户："板子上做的事是否要落盘镜像，之前烧录镜像之前我反复问过你很多次，
#           你有没有一个清晰的检查列表？"
#    ⚠️ **没有。** 于是 depmod / 免密 sudo / i2c-tools 一个接一个地漏。
#    ⭐ **不是漏了三件，是没有方法。**
#
# ⭐ 它的立场：**不靠任何人记住**。
#    凡是"我在板上手工做过一次"的事 —— 装的包、改的配置、跑过的 `depmod` ——
#    **都会在文件系统上留下痕迹**。把它和镜像**直接比**，比出来就是了。
#
# ⚠️⚠️ **什么时候跑：刚烧完、还没手工动过的时候。**
#    那时"只在板上"的东西 = **镜像里缺的**。
#    （动过之后跑也很有用，只是"只在板上"可能是我刚部署的，得自己分辨。）
#
# ── 判据（三类，都看）──────────────────────────────────────────
#    ⛔ 只在【板上】有   → 镜像缺东西（= 今天那三件就是这个）
#    ⛔ 只在【镜像】里有 → 板上的被删了（或被覆盖掉了）
#    ⚠️ 同路径、内容不同 → 有人改过（配置被手改，或者部署覆盖过）
#
# ⚠️ 忽略清单**是这份脚本里最需要人看的部分** —— 它列在下面 IGNORE 里，
#    每一条都得说得出"为什么它本来就会不一样"。**加一条前先问这句话。**

set -eu
cd "$(dirname "$0")/.."

# ── 比哪些树 ──────────────────────────────────────────────────────
# 选的原则：**"手工做过的事"会在这里留下痕迹**
TREES="/etc /usr/local /usr/sbin /usr/bin /lib/modules /boot /root"

# ── 忽略什么（每条都要有理由）────────────────────────────────────
IGNORE='^(/run|/tmp|/var|/proc|/sys|/dev|/home)'
# ⭐ 首启 `armbian-firstrun` 会做的事：加用户 / 改密 / 设主机名时区 / 写 WiFi 凭据
IGNORE="$IGNORE"'|^/etc/(passwd|shadow|gshadow|group|subuid|subgid)-?$'
IGNORE="$IGNORE"'|^/etc/(hostname|hosts|timezone|machine-id|resolv.conf)$'
IGNORE="$IGNORE"'|^/etc/ssh/ssh_host_|^/etc/NetworkManager/system-connections/'
IGNORE="$IGNORE"'|^/etc/\.not_logged_in_yet$|^/root/\.provisioned$|^/root/\.ssh/'
# ⭐ 首启会跑一次 apt（`armbian-firstrun` 的升级）：**dpkg 管的配置文件内容/大小都会变**。
#    ⚠️ 但这**掩盖不了"镜像少装了一个包"** —— 那会以【只在镜像里有】的**反方向**出现
#      （镜像里有、板上没有）或者压根两边都没有。所以忽略它是安全的。
IGNORE="$IGNORE"'|^/etc/(armbian-image-release|logrotate)'
IGNORE="$IGNORE"'|^/etc/apt/apt\.conf\.d/|^/var/lib/apt/lists/'
IGNORE="$IGNORE"'|\.dpkg-(old|new|tmp|distrib)$|/\.wh\.'
# depmod 的重写：内容等价，只是顺序/格式；⚠️ 但 `modules.dep` **本体不比** ——
# 它正是"新卡有没有跑过 depmod"的证据（🧪 就是它比出了那个 bug）。
IGNORE="$IGNORE"'|^/lib/modules/[^/]+/modules\.(builtin|order|softdep)$'
# ⭐ 基镜像自带的"自动登录 root"override：`/usr/lib/armbian/armbian-firstlogin`
#    **首启会 `rm -f` 它们**（有真用户了，本该删）—— 无害，而且和 ttyS2 无关
#    （让 ttyS2 空出来的是 armbianEnv.txt 里的 `console=display`）。
IGNORE="$IGNORE"'|^/etc/systemd/system/(serial-)?getty@\.service\.d/override\.conf$'
# ⭐ 首启 `armbian-firstrun` 追加 / 生成的东西
IGNORE="$IGNORE"'|^/boot/armbianEnv\.txt$'          # 追加 usbstoragequirks=…
IGNORE="$IGNORE"'|^/etc/default/(locale|useradd)$'
IGNORE="$IGNORE"'|^/etc/netplan/30-wifis-static\.yaml$'   # 首启把 WiFi 预置写成 netplan
IGNORE="$IGNORE"'|^/etc/ssh/sshd_config\.ucf-dist$'       # dpkg 的 conffile 残留
IGNORE="$IGNORE"'|^/etc/systemd/journald\.conf$'          # 首启设 SystemMaxUse=20M（SD 卡省着写）
IGNORE="$IGNORE"'|^/etc/\.updated$'                       # systemd-update-done 的启动戳
# 版本戳：卡上的 BUILD_DATE 和"镜像文件名里的 commit"本来就可能差一次构建
IGNORE="$IGNORE"'|^/etc/radxa-platform-release$'

IP=""
U="k"
if [ -f cache/provision.env ]; then
    # shellcheck disable=SC1091
    IP=$(. ./cache/provision.env >/dev/null 2>&1; echo "${STATIC_IP:-}")
    U=$(. ./cache/provision.env >/dev/null 2>&1; echo "${USER_NAME:-k}")
fi
[ -n "$IP" ] || { echo "❌ 不知道板子地址（cache/provision.env 里没有 STATIC_IP）" >&2; exit 2; }

IMG="${1:-}"
if [ -z "$IMG" ]; then
    # ⭐⭐ **对着【板上那张卡的版本号】去挑镜像** —— 否则比出来的差异里会混进
    #    "卡比镜像旧"（🧪 第一版就比错了：拿新镜像去比，把 modules.dep 的差异
    #    当成了漂移，其实那只是"我后来修了 depmod"）。
    BOARD_ID=$(ssh -o BatchMode=yes -o ConnectTimeout=8 "$U@$IP" \
        "sed -n 's/^BUILD_ID=\"\(.*\)\"/\1/p' /etc/radxa-platform-release 2>/dev/null" || true)
    # ⚠️⚠️ **光按 commit 挑不够，还得按【场景】挑** —— 🧪 2026-12-04：
    #    这里原来是 `ls -t …*-${BOARD_ID}*.img | head -1`，
    #    而 **`full` 和 `servo-bus` 经常是同一个 commit** 组出来的 →
    #    `ls -t` 拿到的是**最新那张**（这次正好是 servo-bus）
    #    → 拿"只有 robotd 的最小卡"去比"六服务的完整卡"，
    #      报出 **21 条"只在板上有"的假漂移**（那些东西本来就**不该**在那张卡里）。
    #    ⛔ 而"假漂移"比没漂移更糟：它会让人去追一个不存在的问题（同"验的东西不对"那条）。
    #    场景名从**卡上的场景包元数据**读（`scenario=full`），和文件名里那个词是同一个来源。
    SCEN=$(ssh -o BatchMode=yes -o ConnectTimeout=8 "$U@$IP" \
        "sed -n 's/^scenario=//p' /etc/radxa-platform/scenario 2>/dev/null" || true)
    if [ -n "$BOARD_ID" ] && [ -n "$SCEN" ]; then
        # shellcheck disable=SC2012
        IMG=$(ls -t "cache/radxa-zero3w-provisioned-${SCEN}-"*"-${BOARD_ID}"*.img 2>/dev/null | head -1 || true)
        [ -n "$IMG" ] && echo "（板上那张卡自报 场景=$SCEN commit=$BOARD_ID → 拿它对应的镜像来比）"
    fi
    if [ -z "$IMG" ] && [ -n "$BOARD_ID" ]; then
        # shellcheck disable=SC2012
        IMG=$(ls -t "cache/radxa-zero3w-provisioned-"*"-${BOARD_ID}"*.img 2>/dev/null | head -1 || true)
        [ -n "$IMG" ] && echo "（⚠️ 认不出板上是哪个【场景】$SCEN → 只按 commit=$BOARD_ID 挑，" \
            "差异里可能混进「那张卡本来就不带这些」）"
    fi
    if [ -z "$IMG" ]; then
        echo "（⚠️ 认不出板上是哪张卡 —— 退而用 cache/ 里最新那张，差异里可能混进"卡比镜像旧"）"
        # shellcheck disable=SC2012
        IMG=$(ls -t cache/radxa-zero3w-provisioned-*.img 2>/dev/null | head -1 || true)
    fi
fi
[ -n "$IMG" ] && [ -f "$IMG" ] || { echo "用法：sh tools/drift.sh [镜像]" >&2; exit 2; }

echo "== 漂移检查：板（$U@$IP） ↔ 镜像（$(basename "$IMG")）=="
echo "   比较：$TREES"
echo "   ⚠️ 执行前提：**刚烧完、还没手工动过** —— 否则"只在板上"里会混进我刚部署的东西"
echo

# ── 挂镜像（只读）───────────────────────────────────────────────
LOOP=$(sudo losetup --find --show --partscan "$IMG")
cleanup() { sudo umount /mnt/drift 2>/dev/null || true; sudo losetup -d "$LOOP" 2>/dev/null || true; }
trap cleanup EXIT
sudo mkdir -p /mnt/drift
sudo mount -o ro "${LOOP}p1" /mnt/drift
IMG_ROOT=/mnt/drift

# ── 取"清单"：`路径<TAB>大小` ─────────────────────────────────────
# ⚠️ `find -printf` 依赖 GNU findutils（板上 Debian 有 ✓）
# ⭐ 只比【路径 + 大小】：够抓"多装了包 / 少了文件 / 被改过"，
#    而且**不需要把整盘 hash 一遍**（那要传几个 GB 过 ssh）。
echo "── 取板上清单（走 ssh，稍等）──"
# shellcheck disable=SC2029
ssh -o BatchMode=yes -o ConnectTimeout=8 "$U@$IP" \
    "find $TREES -xdev -type f -printf '%p\t%s\n' 2>/dev/null | sort" \
    > /tmp/drift-board.tsv || true

echo "── 取镜像清单 ──"
for t in $TREES; do
    [ -e "$IMG_ROOT$t" ] || continue
    find "$IMG_ROOT$t" -xdev -type f -printf '%p\t%s\n' 2>/dev/null | sed "s|^$IMG_ROOT||"
done | sort > /tmp/drift-image.tsv || true

# ⭐⭐ **先切成"只有路径"、再过滤** ——
#    这样 IGNORE 里的 `^/etc/hostname$` 这种锚点**天然成立**。
#    ⚠️ 直接在 `路径<TAB>大小` 整行上过滤的话，`$` 永远匹配不上（因为后面还跟着大小）；
#      而想用 `(\t|$)` 救 —— **`grep -E` 不认 `\t`**，那几条会**静默失效**。
#      🧪 这两个坑我都踩了。**改比对方式，比改锚点写法干净。**
cut -f1 /tmp/drift-board.tsv | grep -Ev "$IGNORE" | sort > /tmp/drift-board.paths || true
cut -f1 /tmp/drift-image.tsv | grep -Ev "$IGNORE" | sort > /tmp/drift-image.paths || true

# ⭐ 比**路径**（存在性）—— ⚠️ 不能直接 `comm` 那两份 tsv：
#    同路径但大小不同的会**同时**出现在"只在板上"和"只在镜像里"，变成噪音。
comm -23 /tmp/drift-board.paths /tmp/drift-image.paths > /tmp/drift-only-board || true
comm -13 /tmp/drift-board.paths /tmp/drift-image.paths > /tmp/drift-only-image || true

# ⚠️ 比大小也得用【过滤后】的清单 —— 否则"首启本来就会变"的那堆照样进来
awk -F'\t' 'NR==FNR{p[$1]=1;next} ($1 in p)' \
    /tmp/drift-board.paths /tmp/drift-board.tsv > /tmp/drift-board.f.tsv
awk -F'\t' 'NR==FNR{p[$1]=1;next} ($1 in p)' \
    /tmp/drift-image.paths /tmp/drift-image.tsv > /tmp/drift-image.f.tsv

# 两边都有的 → 比大小（大小不同 = 内容很可能不同）
join -t"$(printf '\t')" /tmp/drift-board.f.tsv /tmp/drift-image.f.tsv 2>/dev/null \
    | awk -F'\t' '$2 != $3' > /tmp/drift-sizediff || true

n1=$(wc -l < /tmp/drift-only-board)
n2=$(wc -l < /tmp/drift-only-image)
n3=$(wc -l < /tmp/drift-sizediff)

# 把路径配上大小打印
withsize() {  # $1=路径清单 $2=tsv
    # ⚠️ join 查不到大小的（清单和 tsv 对不齐）**也要把路径打出来** ——
    #    否则会出现"有 N 个"却一个都不显示，看着像脚本坏了。
    join -t"$(printf '\t')" "$1" "$2" 2>/dev/null \
        | awk -F'\t' '{printf "   %-56s %s 字节\n", $1, $2}'
    comm -23 "$1" <(join -t"$(printf '\t')" "$1" "$2" 2>/dev/null | cut -f1) \
        | sed 's/^/   （查不到大小）/' || true
}

echo
echo "════════ 结果 ════════"
echo
echo "⛔ **只在板上有**（镜像缺东西，或我手工装过）　[$n1 个]"
withsize /tmp/drift-only-board /tmp/drift-board.tsv | head -40
[ "$n1" -gt 40 ] && echo "   …（只列前 40 个）"

echo
echo "⛔ **只在镜像里有**（板上的没了 / 没装上）　[$n2 个]"
withsize /tmp/drift-only-image /tmp/drift-image.tsv | head -25

echo
echo "⚠️ **同路径、大小不同**（有人改过）　[$n3 个]"
awk -F'\t' '{printf "   %-56s 板上 %s / 镜像 %s\n", $1, $2, $3}' /tmp/drift-sizediff | head -25

echo
if [ "$n1" = 0 ] && [ "$n2" = 0 ] && [ "$n3" = 0 ]; then
    echo "  ✅ **没有漂移** —— 板上和镜像一致（按那份忽略清单的口径）"
else
    echo "  ⚠️ 有漂移。**怎么判读**："
    echo "     · 板子是【刚烧的、还没手工动过】→ 上面每一条 ≈ **镜像缺的**"
    echo "     · 板子【动过】→ 先排除"我刚部署的"，剩下的才是真漂移"
    echo "     ⭐ 修法只有两条：① 让镜像自己做（写进 make-image.sh）"
    echo "                       ② 确认它**本来就不该**在镜像里（那就加进 IGNORE，并写明理由）"
fi
echo
echo "   （忽略清单在脚本头部 IGNORE —— ⚠️ **加一条前先问：它为什么本来就不一样**）"
