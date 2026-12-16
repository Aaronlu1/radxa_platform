#!/bin/sh
# 从 Armbian 基镜像，做出一张「开机即 ssh + 板级外设全可用」的卡
#
# 用法：  sudo sh tools/make-image.sh
#         ⚠️ 要 root —— losetup / mount 都要
#
# 设计：
#   · **凭据不写在本脚本里** —— 从 cache/provision.env 读（.gitignore 里，含明文密码）。
#   · 走发行版的**正规入口**，不自己发明机制：
#       首启预置 → /root/.not_logged_in_yet
#       板级配置 → /boot/armbianEnv.txt 的 overlays= / user_overlays=
#       开机跑脚本 → systemd unit
#       建系统用户 → systemd-sysusers（不是手改 /etc/passwd）
#   · ⚠️ 改的是【副本】，基镜像不动。
#
# ── 前置：cache/prebuilt/ 里要有预编译产物 ──────────────────────
#   ⚠️ 这些【都不能在宿主机上编】：
#      servoprobe / webd           → 宿主机交叉编译（本脚本不编，自己去编）
#      snd-soc-tlv320aic3x.ko      → 只能在板上编（要板上的内核头文件）
#      tofd / tof-probe        → 只能在板上编（要 ST 的 ULD + 板上的 gcc）
#   对应的构建脚本：board/audio/build-codec.sh · board/tof/deploy.sh ·
#                   ( cd services/webd && cargo zigbuild … ) · ( cd services/servoprobe && … )

set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# ⚠️ 这里**不再** source `tools/dropin-env.sh` —— 生成 drop-in 的活儿整个搬到
#    `tools/make-scenario.sh` 了（本脚本只解包，不生成）。那条规则仍然只有一处定义。
ENV="$ROOT/cache/provision.env"
[ -f "$ENV" ] || { echo "❌ 缺 $ENV" >&2; exit 2; }
# shellcheck disable=SC1090
. "$ENV"

# ── 这张卡是什么版本（⭐ 构建时算出来，**写进镜像也写进文件名**）──────────
#    ⭐ 为什么必须有它：**"烧出来的卡少两个服务，老卡上完全看不出来"** ——
#      没有版本号，手里那张卡是哪次构建的，谁都说不清，只能拆开看。
#    版本号 = ① 人手维护的语义版本（`VERSION`，唯一一份说法）
#             + ② 自动的构建信息（commit / 脏没脏 / 什么时候 / 里面装了什么）
VER="$(head -1 "$ROOT/VERSION" 2>/dev/null | tr -d '[:space:]')"
[ -n "$VER" ] || { echo "❌ 读不到 $ROOT/VERSION" >&2; exit 2; }
COMMIT="$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo unknown)"
BUILT_AT="$(date -Is)"
DIRTY=no
if [ -n "$(git -C "$ROOT" status --porcelain 2>/dev/null)" ]; then DIRTY=yes; fi

if [ "$DIRTY" = yes ]; then
    echo "⚠️⚠️ **工作区是脏的** —— 这张卡【不可复现】：" >&2
    echo "     同一个 commit ${COMMIT} 编不出它（有改动没提交）。" >&2
    echo "     卡里会如实记着 BUILD_DIRTY=yes —— 别拿它当「某次提交的产物」用。" >&2
    echo "     ⚠️ 要出干净的卡：先提交（或 git stash）。" >&2
fi
echo "版本：$VER · commit $COMMIT$( [ "$DIRTY" = yes ] && echo '（脏）')"

BASE="$ROOT/cache/Armbian_26.8.1_Radxa-zero3_trixie_vendor_6.1.115_minimal.img"
# ⭐ 版本写进**文件名**：两个 .img 摆在一起时，不用挂载就能分辨谁是谁
# ⚠️⚠️ **别写成 `OUT="…$( [ … ] && echo x )"`** —— `set -e` 下那个 `[ ]` 为假时
#    返回 1，而【赋值语句的退出码就是它的】→ **整个脚本静默中止**。
#    🧪 踩过：脏的那次跑通了，干净的那次跑到这儿就没了（还只报一句 Error 1）。
DIRTY_SUFFIX=""
[ "$DIRTY" = yes ] && DIRTY_SUFFIX="-dirty"
# ⭐ **场景**：这张卡要装哪一套（`board/scenarios/<名字>.conf`）。
#    默认 `full`（= 完整调试平台，和以前那张卡等价）→ 老用法一个字都不用改。
#    ⚠️ 走**位置参数**而不是环境变量：这个脚本是用 `sudo` 跑的，而 sudo 默认清环境变量。
#    用法：  sudo sh tools/make-image.sh [场景名] [输出目录]
#    ⭐ 场景名**写进文件名** —— "多个 demo 的卡"摆在一起时，不挂载就能分辨谁是谁。
S="${1:-${S:-full}}"
IMGDIR="${2:-${IMGDIR:-$ROOT/cache}}"
SCEN_OUT="$ROOT/cache/scenarios"
OUT="$IMGDIR/radxa-zero3w-provisioned-${S}-${VER}-${COMMIT}${DIRTY_SUFFIX}.img"
OVL_SRC="$ROOT/board/overlays"
PREBUILT="$ROOT/cache/prebuilt"
MNT=""

# ── 这台机器有什么 ──────────────────────────────────────────────
# ⭐ **唯一一份说法**：服务 / overlay / 机器特有的环境变量都在 board/machine.conf。
#    以前这些散在本脚本的三个地方（清单、装脚本、unit 的 case），
#    漏一处就"烧出来的卡少东西、老卡上还看不出来"。
MACHINE="$ROOT/board/machine.conf"
[ -f "$MACHINE" ] || { echo "❌ 缺 $MACHINE" >&2; exit 2; }
conf_get() { sed -n "s/^$1 *= *//p" "$MACHINE" | head -1; }

# 内核自带的 overlay。⚠️ 写【完整文件名】不含 .dtbo ——
#   Armbian 里没有 rk35xx- 前缀的文件，overlay_prefix 实际不命中，查找落到用原名那一支。
KERNEL_OVERLAYS="$(conf_get overlays.kernel)"
#   uart2         → /dev/ttyS2（舵机总线：15 舵机 + 1 IMU，实测全在这条线上）
#   i2c4          → /dev/i2c-4
#   rpi-camera-v2 → i2c-2 上的 imx219 + /dev/video*

# 我们自己写的 overlay（放 /boot/overlay-user/，源码在 board/overlays/）
USER_OVERLAYS="$(conf_get overlays.user)"
#   i2c5-m0     → /dev/i2c-5
#   npu-enable  → 打开 NPU（Armbian 只发了 disable）
#   pihat-i2c3  → ⭐ **HAT 的那条 i2c3 总线**：换到 M0 引脚 + 禁用 fusb302，
#                 并声明挂在上面的设备（音频 codec 0x18 + BMI088 accel 0x19）。
#                 ⚠️ 名字以前叫 `rk3566-aic3104` —— 加上 BMI088 之后那名字就撒谎了，
#                    因为它解的本来就是【一整条总线】，codec 只是上面的设备之一。
#                 （禁用 fusb302 的代价是失去 USB-C PD 协商，见附录 F.9）

# ⭐ **要加载哪些内核模块，也不写在这里** —— 那是**场景**的事
#    （`board/scenarios/<名字>.conf` 的 `modules` 键）。本脚本一个字都不记。
#   （原来这里硬写着 `snd-soc-tlv320aic3x bmi088_accel_i2c` —— 换个场景就错了。）

# ⭐⭐ **本脚本不认识"服务"** —— 装什么由**场景**决定（`board/scenarios/<名字>.conf`），
#    而"这台机器有什么"由 `board/machine.conf` 决定。两者都由 `tools/make-scenario.sh`
#    读，这里只管"打一个包、解开它"。
#    ⚠️ 以前这一段从 machine.conf 派生出 `SERVICES`，然后自己装 unit / 脚本 / 二进制 ——
#       **同一件事在好几个地方各写一遍**，而漏一处的症状是"烧出来的卡少东西"。
SCEN_CONF="$ROOT/board/scenarios/$S.conf"
[ -f "$SCEN_CONF" ] || {
    echo "❌ 没有场景「$S」（缺 $SCEN_CONF）" >&2
    echo "   现有场景：" >&2
    sh "$ROOT/tools/make-scenario.sh" --list >&2
    exit 2
}

[ -f "$BASE" ] || { echo "❌ 缺基镜像：$BASE" >&2; exit 2; }
[ -d "$PREBUILT" ] || { echo "❌ 缺 $PREBUILT" >&2; exit 2; }
[ "$(id -u)" = 0 ] || { echo "❌ 要 root 跑" >&2; exit 2; }
command -v dtc >/dev/null 2>&1 || { echo "❌ 缺 dtc（sudo apt install device-tree-compiler）" >&2; exit 2; }

# 缺产物就明确说"去哪编"，而不是默默做出一张残卡
for f in snd-soc-tlv320aic3x.ko tofd webd servoprobe robotd; do
    [ -f "$PREBUILT/$f" ] || {
        echo "⚠️  $PREBUILT 里缺 $f" >&2
        echo "    snd-soc-tlv320aic3x.ko / tofd / tof-probe  只能在板上编：" >&2
        echo "        sh board/audio/build-codec.sh <板子IP>" >&2
        echo "        sh board/tof/deploy.sh <板子IP>" >&2
        echo "    servoprobe / webd                                宿主机交叉编译：" >&2
        echo "        ( cd services/servoprobe && cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.31 )" >&2
        echo "        ( cd services/webd && cargo zigbuild --release --target aarch64-unknown-linux-gnu.2.31 )" >&2
    }
done

cleanup() {
    [ -n "$MNT" ] && { umount -R "$MNT" 2>/dev/null || true; rmdir "$MNT" 2>/dev/null || true; }
    [ -n "${LOOP:-}" ] && losetup -d "$LOOP" 2>/dev/null || true
}
trap cleanup EXIT
step() { printf '\n==> %s\n' "$*"; }

step "1/11  复制基镜像（基镜像不动）"
cp --reflink=auto "$BASE" "$OUT"

step "2/11  挂载"
LOOP="$(losetup -Pf --show "$OUT")"
MNT="$(mktemp -d)"
mount "${LOOP}p1" "$MNT"
KVER="$(ls "$MNT/lib/modules" | head -1)"
echo "    $LOOP -> $MNT"
echo "    镜像里的内核: $KVER"

step "3/11  写首启预置 /root/.not_logged_in_yet"
cat > "$MNT/root/.not_logged_in_yet" <<EOF
# 首次开机自动配置 —— Armbian 的正规入口
# 生成自 tools/make-image.sh，参数在 cache/provision.env

# 网络
PRESET_NET_CHANGE_DEFAULTS="1"
PRESET_NET_WIFI_ENABLED="1"
PRESET_NET_WIFI_SSID="$WIFI_SSID"
PRESET_NET_WIFI_KEY="$WIFI_KEY"
PRESET_NET_WIFI_COUNTRYCODE="$WIFI_CC"
PRESET_CONNECT_WIRELESS="n"
PRESET_NET_USE_STATIC="1"
PRESET_NET_STATIC_IP="$STATIC_IP"
PRESET_NET_STATIC_MASK="$STATIC_MASK"
PRESET_NET_STATIC_GATEWAY="$STATIC_GW"
PRESET_NET_STATIC_DNS="$STATIC_DNS"

# 系统
SET_LANG_BASED_ON_LOCATION="n"
PRESET_LOCALE="$LOCALE"
PRESET_TIMEZONE="$TIMEZONE"

# 账号
PRESET_ROOT_PASSWORD="$ROOT_PASSWORD"
PRESET_USER_NAME="$USER_NAME"
PRESET_USER_PASSWORD="$USER_PASSWORD"
PRESET_DEFAULT_REALNAME="$REALNAME"
PRESET_USER_SHELL="bash"
EOF
chmod 600 "$MNT/root/.not_logged_in_yet"

step "4/11  放公钥（root + /etc/skel —— 新用户家目录的模板）"
PUB="$(cat "$SSH_PUBKEY_FILE")"
for d in "$MNT/root" "$MNT/etc/skel"; do
    install -d -m 700 "$d/.ssh"
    printf '%s\n' "$PUB" > "$d/.ssh/authorized_keys"
    chmod 600 "$d/.ssh/authorized_keys"
done
echo "    ${PUB%% *} ... $(printf '%s' "$PUB" | awk '{print $NF}')"

step "5/11  编译并装入我们自己的 overlay"
install -d -m 755 "$MNT/boot/overlay-user"
for name in $USER_OVERLAYS; do
    src="$OVL_SRC/$name.dts"
    [ -f "$src" ] || { echo "❌ 缺 $src" >&2; exit 1; }
    dtc -I dts -O dtb -o "$MNT/boot/overlay-user/$name.dtbo" "$src" \
        || { echo "❌ 编译 $name 失败" >&2; exit 1; }
    printf '    %-24s ← %s\n' "$name.dtbo" "$(basename "$src")"
done

step "6/11  改 /boot/armbianEnv.txt"
ENVF="$MNT/boot/armbianEnv.txt"
[ -f "$ENVF" ] || { echo "❌ 基镜像里没有 $ENVF" >&2; exit 1; }
cp -a "$ENVF" "$ENVF.orig-in-image"
# ① console=both -> display
#    ⚠️ 这条是【舵机总线能不能用】的关键：console=both 会把 ttyS2 当串口控制台，
#       systemd-getty-generator 据此自动生成 serial-getty@ttyS2，把线占住。
sed -i 's/^console=both/console=display/' "$ENVF"
sed -i '/^overlays=/d' "$ENVF";      echo "overlays=$KERNEL_OVERLAYS" >> "$ENVF"
sed -i '/^user_overlays=/d' "$ENVF"; echo "user_overlays=$USER_OVERLAYS" >> "$ENVF"
sed 's/^/      /' "$ENVF"

step "7/11  装场景包（场景 = $S）"
# ⭐⭐ **"这张卡上装什么"只有一份说法** —— 就是场景包（`board/scenarios/$S.conf`
#    → `tools/make-scenario.sh`）。本脚本**不再自己知道什么是"服务"**：
#    它只做两件事 —— **打一个包、把它解开**。
#
#    ⭐ 于是"组镜像"和"OTA"变成**同一个动作、同一个产物**，只是目的地不同：
#         组镜像 = 解到 $MNT           OTA = 解到一台正在跑的板子（applier，待做）
#
#    ⚠️ 以前这里手写着「二进制清单 / 脚本循环 / unit 的 case」—— **同一件事写好几遍**，
#       而 2026-12-01 的教训正是"漏了一处 → 烧出来的卡少两个服务，老卡上还看不出来"。
mkdir -p "$SCEN_OUT"
# ⚠️ 场景包自己会做全部构建期检查（服务名在 machine.conf 里 / ExecStart 在包里 /
#    drop-in 过 systemd-analyze / 用户:组 三处一致）—— **失败了这里就停**。
sh "$ROOT/tools/make-scenario.sh" "$S" "$SCEN_OUT" 2>&1 | sed 's/^/    /' || {
    echo "❌ 场景包没打出来（场景 $S）" >&2; exit 1; }
# ⚠️ **算准文件名，不用通配** —— `$SCEN_OUT/` 里会**按 commit 攒下好几份**包
#    （那是故意的：每个版本一个产物，OTA 要能回到旧的那份）。
#    🧪 用 `"$S-"*.tar.gz` 去配会一次匹配到好几份 → tar 把第二个当成"包里的成员名"→
#       `Not found in archive` ✗（我自己在测试里踩到了）。
SCEN_PKG="$SCEN_OUT/$S-$VER-$COMMIT.tar.gz"
[ -f "$SCEN_PKG" ] || { echo "❌ 没找到刚打的场景包：$SCEN_PKG" >&2; exit 1; }

# ⭐ **解开 = 应用一个场景**。包里路径就是板上路径，所以这一句就是全部。
#    ⚠️⚠️ 但"解包"**不只是加文件** —— 它还会把包里【目录条目】的属性盖到目的地已有的东西上。
#       🧪 2026-12-03 一天踩到**两个**，都是这个性质，而且**镜像级检查全没抓到**
#          （它们以 root 查"文件在不在"，不是"能不能跑"）：
#
#       ① 权限：stage 是 `mktemp -d`（700），它作为 `./` 条目进包 →
#          解开把**镜像的 `/` 改成 700** → 非 root 进程遍历不了 `/`。
#       ② ⛔ **软链被换成真目录**：包里有 `lib/modules/…`，于是带一个 `./lib/` 目录条目 →
#          解开把镜像的 **`/lib -> usr/lib`（usrmerge）换成真目录** →
#          **动态加载器 `/lib/ld-linux-aarch64.so.1` 没了** →
#          ⛔ **任何 ELF 都跑不起来（连 systemd 都不行）—— 这张卡是砖**。
#          ⭐ 修法就是下面那个 `--keep-directory-symlink`（GNU tar 1.28+ 专为这事加的）。
#
#    → 所以这里**前后各拍一张"目录 + 软链"快照**，要求"**原来就有的，一个都不许变**"。
#      ⚠️ 快照必须**同时管软链**（`-type l`）：只拍目录的话，① 抓得到、② **抓不到**。
DIRS_TMP="$(mktemp -d)"
snap() { find "$1" \( -type d -o -type l \) -printf '%y %m %P\n' 2>/dev/null | sort; }
snap "$MNT" > "$DIRS_TMP/before"
tar -xzf "$SCEN_PKG" -C "$MNT" --keep-directory-symlink
printf '    %-30s → 解到镜像根\n' "$(basename "$SCEN_PKG")"
snap "$MNT" > "$DIRS_TMP/after"
# `comm -23` = "只在 before 里出现"的行 → 属性变了（或没了）的那些
if comm -23 "$DIRS_TMP/before" "$DIRS_TMP/after" > "$DIRS_TMP/changed" && [ -s "$DIRS_TMP/changed" ]; then
    echo "❌ 架构检查：解场景包**改动了镜像里已有的目录/软链**：" >&2
    head -10 "$DIRS_TMP/changed" | sed 's/^/     /' >&2
    echo "   → ⛔ 权限被改 → 非 root 的守护连目录都遍历不了（服务起不来 / 设备打不开）；" >&2
    echo "     软链被换成真目录 → ⛔ 更狠：usrmerge 断了、**动态加载器没了、卡是砖**。" >&2
    echo "     （格式：「类型 权限 路径」；l=软链 d=目录）" >&2
    rm -rf "$DIRS_TMP"
    exit 1
fi
rm -rf "$DIRS_TMP"
echo "    ✅ 没动过镜像里已有的目录/软链"

# ⭐⭐ 解开之后**核完整性**：拿包里的 SHA256SUMS 对着刚解出来的树重算一遍。
#    判据是「**包说它装了什么**」⇔「**镜像里真的是什么**」——
#    防的是**解到一半**（磁盘满 / tar 中途报错被吞）这种"看着成功、实际残卡"。
if [ -f "$MNT/etc/radxa-platform/SHA256SUMS" ]; then
    if ( cd "$MNT" && sha256sum -c etc/radxa-platform/SHA256SUMS >/dev/null 2>&1 ); then
        echo "    ✅ 完整性核过：SHA256SUMS 全对（$(grep -c . "$MNT/etc/radxa-platform/SHA256SUMS") 个文件）"
    else
        echo "❌ 解开之后对不上 SHA256SUMS —— 镜像里少东西或坏了" >&2
        ( cd "$MNT" && sha256sum -c etc/radxa-platform/SHA256SUMS 2>&1 \
          | grep -v ': OK$' | head -10 | sed 's/^/     /' >&2 ) || true
        exit 1
    fi
else
    echo "❌ 场景包里没有 /etc/radxa-platform/SHA256SUMS —— 这不像 make-scenario.sh 打的包" >&2
    exit 1
fi
# ⭐⭐ **装完 .ko 必须 depmod** —— 否则 `modprobe`（以及 `modules-load.d`）**找不到它们**。
#
#    🧪 2026-12-02 在**真卡**上抓到的：
#       新烧的卡里 `.ko` 躺在 `updates/` 里，而 `modules.dep` 还是**基镜像的**
#       （文件日期差好几个月）→ `modprobe -v snd-soc-tlv320aic3x` 报
#       `FATAL: Module ... not found in directory /lib/modules/…`
#       → **codec 不加载 → 没声卡 → `audio-mixer` 失败**；`bmi088_accel_i2c` 同理
#       → **头部 IMU 也没了**（页面上"没找到设备"）。
#
#    ⚠️ **为什么一直没暴露**：老卡上**有人手工跑过 `depmod -a`**
#       （`docs/从0到1-构建文档.md` 里那条手工步骤）。
#       → ⭐ **"手工做过一次" ≠ "镜像里有"**。镜像必须自己把它做掉。
depmod -b "$MNT" "$KVER" 2>&1 | sed 's/^/      /' || true

# ⭐ 装完**立刻核**两件事（都是**从"我刚装进去的东西"反推** —— 那份"该有哪些模块"的清单本身会漂）：
#    ① 每个装进去的 .ko 都得在 `modules.dep` 里**有自己的条目**（否则 module 找不到）
#    ② ⭐⭐ **内核自带的模块，不许反过来依赖它**（依赖方向反了 = 符号撞车）
#
# ② 的病根（2026-12-02 真踩过）：我们编的外部 .ko 把**内核里已经有的那一份**
#    （core / 同名符号）又链了一遍进去 → 两边都导出同一个符号 → 内核拒绝加载 ✗
#    ⚠️⚠️ 而它报给用户的是 **`modprobe: Exec format error`** ——
#       字面上完全看不出是「符号撞车」，会一路把人带去查 ELF / vermagic（真被带偏过一整轮）。
#    ⭐ depmod 会把这件事**如实写进依赖方向**：它认为内核那个模块需要我们的符号，
#       于是 modules.dep 里出现 `kernel/…/xxx.ko: updates/我们所做的.ko`。
#
# ⚠️ **只查我们装进去的那几个**（用它们的 basename），**不写 `updates/` 通配** ——
#    基础镜像自带 DKMS 驱动（`updates/dkms/aic8800_*.ko`），in-tree 模块依赖它**是正常的**
#    （🧪 第一版就是这么误报的：抓到 aic8800_btlpm/fdrv → 构建白炸一次）。
n_ko=0
n_rev=0
for ko in "$MNT/lib/modules/$KVER/updates"/*.ko; do
    [ -e "$ko" ] || continue
    n_ko=$((n_ko + 1))
    b="$(basename "$ko")"
    # ① 自己的条目必须**在行首**（`updates/x.ko:`）——
    #    ⚠️ 只写 `grep "updates/$b"` 是不够的：② 那种坏形状里它**也**出现在 dep 列表里，
    #       于是"装进去了但没条目"会被漏过去。
    grep -qE "^updates/$b:" "$MNT/lib/modules/$KVER/modules.dep" || {
        echo "❌ 架构检查：$b 装进去了，但 modules.dep 里【没有它的条目】" >&2
        echo "   → 开机时 modprobe / modules-load.d 会找不到（症状：设备节点不见、" >&2
        echo "     服务 active 但什么都不出来）—— depmod 没生效？" >&2
        exit 1
    }
    # ② ⭐ 反过来：内核自带的模块不许依赖我们装进去的这个
    rev="$(grep -E "^kernel/[^:]*:.*updates/$b( |\$)" "$MNT/lib/modules/$KVER/modules.dep" || true)"
    if [ -n "$rev" ]; then
        n_rev=$((n_rev + 1))
        echo "❌ 架构检查：内核自带的模块【反过来依赖】了我们装的 $b：" >&2
        printf '%s\n' "$rev" | sed 's/^/     /' >&2
        echo "   → 多半是这个 .ko 把内核已有的东西（core / 同名符号）又链了一份进去 →" >&2
        echo "     两边导出同一个符号 → 内核拒绝加载（报成骗人的 Exec format error）。" >&2
        echo "     正解：**只编内核缺的那一半**，其余符号让内核自带的模块提供" >&2
        echo "     （例：board/imu/build.sh 只编 i2c 绑定，core 用内核自带的）。" >&2
    fi
done
if [ "$n_rev" -gt 0 ]; then
    exit 1
fi
echo "    ✅ depmod 过了：$n_ko 个模块都有条目，且没有内核模块反过来依赖它们"

# ⭐ **modules-load.d / 二进制 / 脚本 / unit / drop-in —— 全都在上一步解开的场景包里了**，
#    这里一个字都不用装。原来那几段（手写清单 + 脚本循环 + unit 的 case）已经删掉：
#    它们在"同一件事写好几遍"，而漏一处就是一张**静默的残卡**。

step "8/11  补两件【老卡上手工做过】的事：免密 sudo + i2c-tools"

# ── ① 免密 sudo ────────────────────────────────────────────────────
# ⚠️ **这不是图方便，是部署通路的前提**：`make deploy-*` 全是
#    【非交互 ssh + `sudo install`】—— 没有 tty，sudo 一要密码就直接失败。
# 🧪 老卡上有人手工加过，所以一直没暴露；新卡没有 → **部署全废**。
#    和同一天那条 `.ko` 没 `depmod` 是**同一类**：手工做过 ≠ 镜像里有。
install -d -m 755 "$MNT/etc/sudoers.d"
printf '# 由 tools/make-image.sh 写入 —— 部署脚本要走【非交互 ssh + sudo】\n%s ALL=(ALL) NOPASSWD: ALL\n' \
    "$USER_NAME" > "$MNT/etc/sudoers.d/010-$USER_NAME"
chmod 440 "$MNT/etc/sudoers.d/010-$USER_NAME"
# ⭐ 写坏一份 sudoers，症状是"sudo 整个不能用" —— 所以**当场用 visudo 验语法**
if command -v visudo >/dev/null 2>&1; then
    visudo -c -f "$MNT/etc/sudoers.d/010-$USER_NAME" >/dev/null 2>&1 \
        || { echo "❌ 生成的 sudoers 语法不对（写了它 = sudo 全废）" >&2; exit 1; }
    echo "    ✅ /etc/sudoers.d/010-$USER_NAME（$USER_NAME 免密）· visudo 验过"
else
    echo "    ⚠️ 宿主机没 visudo，没法验语法 —— 自己看一眼 $MNT/etc/sudoers.d/010-$USER_NAME"
fi

# ── ② i2c-tools ────────────────────────────────────────────────────
# ⭐ **我们自己的核验流程要用它**：架构文档 B.2 第 1 / 6 步、`tools/verify-board.sh` 都写着
#    `i2cdetect` —— 新卡上没有它，那套流程就只能降级到 `ls /sys/bus/i2c/devices/`。
# ⚠️ 这一步**要联网**（chroot 里 apt）。它换来的确定性是：**镜像里真的有它**，
#    而且 `tools/check-image.sh` 挂起来就能核 —— 比"等到板上再 apt"可靠。
QB=/usr/bin/qemu-aarch64-static
if [ ! -x "$QB" ]; then
    echo "    ⚠️ 宿主机缺 qemu-aarch64-static —— 跳过 i2c-tools（chroot 里跑不了 aarch64 的 apt）"
elif [ -x "$MNT/usr/sbin/i2cdetect" ]; then
    echo "    ✅ i2c-tools 已经在基镜像里了"
else
    install -m 755 "$QB" "$MNT/usr/bin/"
    # ⚠️ chroot 里的 /etc/resolv.conf 常常是指向 /run/… 的坏软链 → apt 解析不了域名
    # ⚠️⚠️ 但这份是**宿主机**的 —— 而宿主机是 WSL ⇒ 它指向 172.18.x.x，**板子上根本到不了** ✗
    #    ⛔ 所以它 **绝不许留在卡里**：收尾那一段会把它**换回 resolved 的软链** ✓（见 D-046）
    if [ -L "$MNT/etc/resolv.conf" ] || [ ! -s "$MNT/etc/resolv.conf" ]; then
        rm -f "$MNT/etc/resolv.conf"
        cp /etc/resolv.conf "$MNT/etc/resolv.conf"
    fi
    mount -t proc proc "$MNT/proc" 2>/dev/null || true
    chroot "$MNT" apt-get update -qq 2>&1 | tail -2 | sed 's/^/      /'
    chroot "$MNT" env DEBIAN_FRONTEND=noninteractive \
        apt-get install -y -qq --no-install-recommends i2c-tools 2>&1 | tail -3 | sed 's/^/      /' || true
    umount "$MNT/proc" 2>/dev/null || true
    rm -f "$MNT/usr/bin/qemu-aarch64-static"
    chroot "$MNT" apt-get clean >/dev/null 2>&1 || true
    rm -rf "$MNT/var/lib/apt/lists"/* 2>/dev/null || true
    # ⭐ 装完就核（判据：我要的那个可执行文件在不在）
    if [ -x "$MNT/usr/sbin/i2cdetect" ]; then
        echo "    ✅ i2c-tools 装上了（i2cdetect 在）"
    else
        echo "    ⚠️ i2c-tools 没装上 —— 「verify-board.sh」会降级用 /sys 兜底，但 B.2 那套流程不完整" >&2
    fi
fi

step "9/11  核：解出来的东西在镜像里真的对得上吗"
# ⭐ 这一步原来自己做"装 unit / 写 drop-in / enable / 三处一致性检查"——
#    **整段搬进 `tools/make-scenario.sh` 了**：那些事**打包时**就该做完并检查，
#    而且**对每个场景都做**（不只是组镜像这一次）。
#    本脚本剩下的判断是下面这条：**声明要起的东西，在镜像里真的能跑吗**。

# ⭐⭐ **挡住一整类"静默残卡"**：每个 unit 的 `ExecStart` 指的那个文件，真的在镜像里吗？
#
#    🧪 2026-12-01 抓到的实例：上面那个安装清单里**漏了 robotd** ——
#       编译是好的、`make image` 也**不报错**，但烧出来的卡里没有 `/usr/local/bin/robotd`
#       → robotd 起不来 → **总线没有主人 → 舵机面板 + 机身 IMU 全空**。
#       ⚠️ 而原来的安装循环是 `[ -f "$PREBUILT/$b" ] || continue` —— **漏装是静默的**。
#
#    → 判据**不写"该装哪些"**（那个清单本身就会漂，正是这次的病根），
#      而是**从 unit 反推**：你声明要起这个服务，它指的那个文件就得在。
#      换任何服务/任何模块，这条都成立。
for u in "$MNT"/etc/systemd/system/*.service; do
    [ -f "$u" ] || continue
    # 取 ExecStart 的第一个词（去掉参数）
    exe=$(sed -n 's/^ExecStart=\([^ ]*\).*/\1/p' "$u" | head -1)
    case "$exe" in
        /*) ;;            # 绝对路径 → 检查
        *)  continue ;;   # 空的 / 相对的（systemd 自己会去找）→ 跳过
    esac
    if [ ! -x "$MNT$exe" ]; then
        echo "❌ $(basename "$u") 的 ExecStart 指向 $exe，但**镜像里没有这个文件**" >&2
        echo "   ⚠️ 这就是「编译是好的、卡是残的」那种坏法：症状是服务起不来，" >&2
        echo "      而构建期**完全看不出来**（要烧出来开机才发现）。" >&2
        exit 1
    fi
done
echo "    ✅ 每个 unit 的 ExecStart 都能在镜像里找到"

step "10/11  OTA 工具 + 日志 + 凭据 + 版本戳"
# ⭐⭐ **日志默认【不写 SD 卡】**（2026-12-04 用户定的：低功耗 + SD 寿命）——
#    ⭐ 2026-12-05 起：**只有 journald 一份**（rsyslog 关掉了，见下面 ①）
LOG_STORAGE="$(conf_get log.storage)"
[ -n "$LOG_STORAGE" ] || LOG_STORAGE=volatile
RSYSLOG="$(conf_get log.rsyslog)"
[ -n "$RSYSLOG" ] || RSYSLOG=on
# ① rsyslog：`log.rsyslog = off` 时**什么都不装**（mask 由场景包带，见 make-scenario.sh）
if [ "$RSYSLOG" = off ]; then
    echo "    rsyslog：**off**（machine.conf 定的）⇒ 不装它的配置；"
    echo "             mask 那两个单元的是**场景包**（「etc/systemd/system/rsyslog.service → /dev/null」），"
    echo "             所以镜像和 OTA 用的是**同一份**说法 ✓"
    # ⚠️ 基镜像里那份默认配置**留着不管**：服务被 mask 了，它读不到也起不来
    #    （⛔ 不去删基镜像的文件 —— 那是别人家的东西，而且删了也没意义）
else
    # 换成我们的模板（**带优先级** → 网页才能按"多严重"过滤 ✓）→ 写 /run/log/
    install -d -m 755 "$MNT/etc/rsyslog.d"
    install -m 644 "$ROOT/board/logging/50-radxa.conf" "$MNT/etc/rsyslog.d/50-radxa.conf"
    # ⚠️⚠️ **必须把 Debian 默认那份挪走** —— rsyslog 的配置是**叠加**的，
    #    光加我们的没用：默认那条 `*.* -/var/log/syslog` 照样在写 SD 卡 ✗
    if [ -f "$MNT/etc/rsyslog.d/50-default.conf" ]; then
        mv "$MNT/etc/rsyslog.d/50-default.conf" "$MNT/etc/rsyslog.d/50-default.conf.off"
        echo "    rsyslog：装了 50-radxa.conf · 默认的 50-default.conf 挪成 .off（不然它还在写 SD ✗）"
    fi
fi
# `/run/log/` 要有人建（tmpfs，重启就没）—— 用 tmpfiles.d，属组给 adm
# ⚠️ rsyslog 关了之后这个目录**基本没人写**了（journald 在 `/run/log/journal`）——
#    留着是给"以后想开回来"和别的工具用，⛔ 不是忘了删
install -d -m 755 "$MNT/etc/tmpfiles.d"
printf '# 日志放内存（不写 SD）—— 由 tools/make-image.sh 写\n d /run/log 0755 root adm -\n' \
    | sed 's/^ //' > "$MNT/etc/tmpfiles.d/radxa-log.conf"
# ② journald：默认只进内存；要留到 SD 得显式开（`log.storage = persistent`）
install -d -m 755 "$MNT/etc/systemd/journald.conf.d"
{ echo "# 由 tools/make-image.sh 写（来源：board/machine.conf 的 log.storage / log.rsyslog）"
  echo "[Journal]"
  echo "Storage=$LOG_STORAGE"
  # ⭐ rsyslog 关了就把转发也关掉 —— 不然 journald 会一直往一个不存在的 socket 塞数据
  #   （⚠️ 这个文件**只能在镜像里改**：`etc/systemd/journald.conf.d/` **不在**场景包白名单里，
  #    所以 OTA 改不动它 —— 板上那份靠"mask 掉 syslog.socket"达到同样效果 ✓）
  [ "$RSYSLOG" = off ] && echo "ForwardToSyslog=no"
} > "$MNT/etc/systemd/journald.conf.d/10-storage.conf"
echo "    日志：journald Storage=$LOG_STORAGE · rsyslog=$RSYSLOG"
if [ "$RSYSLOG" = off ]; then
    echo "          ⚠️ 每行的**级别文字**没了（「journalctl -o short-iso」不带它）——"
    echo "             但**按级别过滤还在**（「journalctl -p」，页面那个「▲warning+」芯片）"
fi
if [ "$LOG_STORAGE" = persistent ]; then
    echo "    ⚠️ log.storage=persistent → journal **会**写 SD（这是你显式打开的 ✓）"
fi

# ⭐⭐ **应用场景包的工具装在【基础镜像】里，不在场景包里** —— 这一条是有意的：
#    🔁 MCU 类比：**bootloader 不在 app 区里**。
#    如果 applier 由它自己要应用的那个包来更新，那么**一个坏掉的 applier
#    会把"以后所有更新"一起弄坏**（而且你没法用它自己修好）。
#    → 所以它和免密 sudo / i2c-tools 一样，属于"镜像那一层"。
#    ⚠️ 落点有讲究：`apply-scenario` 是**内部工具**（只有 root 用）→ `sbin`；
#       `radxa-ota` 是**给人敲的入口** → `bin`（不然普通用户 `radxa-ota --check` 会
#       `command not found` —— `/usr/local/sbin` 不在普通用户的 PATH 里。🧪 踩过）。
install -m 755 "$ROOT/board/ota/apply-scenario.sh" "$MNT/usr/local/sbin/apply-scenario"
install -m 755 "$ROOT/board/ota/radxa-ota.sh"      "$MNT/usr/local/bin/radxa-ota"
echo "    /usr/local/sbin/apply-scenario（root 内部）· /usr/local/bin/radxa-ota（给人敲）"
# ⚠️ **系统用户声明（`sysusers.d`）和 udev 规则在场景包里**（上一步已经解开）——
#    它们和"这张卡装哪些服务"是同一件事，所以归场景管。
#    （udev 那条别漏：`/dev/i2c-*` 默认 `0600 root:root`，少了它非 root 守护打不开——
#      🧪 tofd 就这么哑了一整天而"服务 active"。）
#    ⭐ 这里只留**和场景无关**的两样：网页凭据、版本戳。

# ⚠️ webd 的凭据文件 —— 就是 provision.env 里的那个账号
printf '%s:%s' "$USER_NAME" "$USER_PASSWORD" > "$MNT/etc/webd.auth"
chmod 640 "$MNT/etc/webd.auth"
chown 0:4 "$MNT/etc/webd.auth" 2>/dev/null || true   # root:adm（webd 服务在那个组里）
echo "    /etc/webd.auth（640 root:adm）"

# ⭐ 卡名 = **这台机器的显示名**（`board/machine.conf` 的 `machine.name` · [D-049]）——
#    ⛔ 不再写死 `radxa_platform`：换一块板 / 换一个消费者，**改那一行**，别的都跟着读它 ✓
#    （谁读它：网页副标题 · USB 的三个身份串 —— 见 machine.conf 一·七）
#    ⚠️ 读不到就**退回老值**并**当场说一声**（⛔ 不去猜一个名字出来 —— 同 kernel.version 那条）
MACHINE_NAME="$(conf_get machine.name)"
if [ -z "$MACHINE_NAME" ]; then
    echo "⚠️ board/machine.conf 里没有 machine.name ⇒ 这张卡的 NAME 退回 radxa_platform（老行为）" >&2
    MACHINE_NAME=radxa_platform
fi

# ⭐ 版本戳进镜像 —— 开机后 `cat /etc/radxa-platform-release` 就知道这是哪张卡。
#    格式仿 /etc/os-release（KEY=value，能被 shell source）。
{
    echo "# 这张卡是什么版本 —— 由 tools/make-image.sh 构建时写入，**别手改**"
    echo "# 格式仿 /etc/os-release（KEY=value）"
    echo "NAME=\"$MACHINE_NAME\""
    echo "VERSION=\"$VER\""
    echo "VERSION_ID=\"$VER\""
    echo "SCENARIO=\"$S\""          # ⭐ 这张卡是哪个场景（"多个 demo"靠它分辨）
    echo "BUILD_ID=\"$COMMIT\""
    echo "BUILD_DIRTY=\"$DIRTY\""
    echo "BUILD_DATE=\"$BUILT_AT\""
    echo "BASE_IMAGE=\"$(basename "$BASE")\""
    # ⭐ 二进制的指纹（前 12 位）+ 大小 —— 回答"卡里那个 robotd 是不是我刚编的"。
    #    ⚠️ **从卡里现读**，不再手写清单（那清单会随场景变，手写必然漂）。
    #    ⚠️ 键名要**合法**：`audiod.sh` 这种名字里有 `.`，直接当变量名会让
    #       `source /etc/radxa-platform-release` 报错 → 非字母数字一律换成 `_`。
    for b in "$MNT"/usr/local/bin/* "$MNT"/usr/local/sbin/*; do
        [ -f "$b" ] || continue
        n="$(basename "$b")"; k="$(printf '%s' "$n" | tr -c 'A-Za-z0-9' '_')"
        echo "BIN_$k=\"$(sha256sum "$b" | cut -c1-12) $(stat -c %s "$b")\""
    done
} > "$MNT/etc/radxa-platform-release"
chmod 644 "$MNT/etc/radxa-platform-release"
echo "    /etc/radxa-platform-release（场景 $S · 版本 $VER · commit $COMMIT · 脏=$DIRTY）"

# ⭐⭐ **`/etc/hosts` 里必须有【自己的】主机名** —— 不然**每一次 `sudo` 要 20 秒**。
#    🧪 2026-12-03 实测（板上）：
#        fork+exec /bin/true                   4.1 ms
#        解析 hosts 里**有**的名字              5.4 ms
#        解析 hosts 里**没有**的自己        **20 030 ms**   ← DNS 超时
#        `sudo -n true`                     **20 115 ms**
#        把 hosts 补上之后 `sudo -n true`       **61 ms**   ← 快 330 倍
#
#    ⚠️ 根因：基线镜像的 hosts 里是 `radxa-zero3`，而我们 `hostnamectl` 设的是
#       `radxa-zero3w`（少一个 w）—— 两处对不上。**症状只是终端上一行警告**
#       （`sudo: unable to resolve host`），没人会把它和"每个 sudo 慢 20 秒"联系起来。
#    ⭐ 而我们的部署/OTA 脚本**全是 `sudo install`** —— 这条白交的税一整路都在付。
#    修法两种都写：有那行就改名，没有就补一行。
if grep -qE '^127\.0\.1\.1' "$MNT/etc/hosts" 2>/dev/null; then
    sed -i "s|^127\.0\.1\.1.*|127.0.1.1\t$HOSTNAME|" "$MNT/etc/hosts"
else
    printf '127.0.1.1\t%s\n' "$HOSTNAME" >> "$MNT/etc/hosts"
fi
echo "    /etc/hosts：127.0.1.1 $HOSTNAME（不补的话每次 sudo 要 20 秒）"

step "11/11  provisioning.sh + 卸载 + fsck"
cat > "$MNT/root/provisioning.sh" <<EOF
#!/bin/bash
set -e
hostnamectl set-hostname "$HOSTNAME"
echo "provisioning done: \$(date -Is) host=\$(hostname)" > /root/.provisioned
EOF
chmod 755 "$MNT/root/provisioning.sh"

# ── ⭐⭐ 关掉卡上的【自动升级】（2026-15 加 · [D-048]）──────────────────
#
#   ⚠️ 起因是**量出来的**，不是想出来的：这套镜像上 apt 的定时器**是开的** ——
#      🧪 板上实测：`apt-daily.timer`（**21 天** update ✓）· `apt-daily-upgrade.timer`
#      （**7 天** upgrade ✓，而且**当天 34 分钟前刚跑过一次** ✗）；配置里写着
#      `APT::Periodic::Update-Package-Lists "21"` / `Unattended-Upgrade "7"` ✓
#   ⚠️⚠️ **它是静默的**：以前 DNS 坏着（D-046）⇒ 这些定时器**一直在失败**，谁都没发现 ✓；
#      ⭐ DNS 一修好 ⇒ **卡会真的开始自己联网升级** ✗ ⇒ 装上来的包**版本自己会漂** ✗
#      ⇒ 与「**可复现 / 可判定**」直接冲突 ✗
#      （⚠️ 而且 [drift.sh] 把 `/etc/apt/…` 与 `/var/lib/apt/lists` **列进了忽略名单** ✗ ⇒ 漂了也看不见 ✗）
#   ⭐ 判：**"升级"这件事挪到【构建期】**（照 `i2c-tools` 那条：`make-image` 的 chroot 里 apt ✓ 已 baked ✓）——
#      卡上⛔ **不该有"自己会变"的东西** ✓（这是「通用 vs 特有」+「先量后定」的落点 ✓）
#   ⚠️ 它**只关"定时自动"**：`APT::Periodic::Enable "0"` 是 `apt.systemd.daily` 自己认的开关 ✓
#      ⇒ 手工敲 `apt-get` 照旧能用 ✓（要修卡的时候不会把自己锁死 ✓）；
#      定时器本身还在、到点还是会 fire —— 只是那支脚本一进门就退出 ✓（无害 ✓）
cat > "$MNT/etc/apt/apt.conf.d/99-no-auto-upgrade" <<'APTCONF'
// ⭐ 关掉"定时自动升级"（为什么见 tools/make-image.sh 里那段注释 · 决策 D-048）
// ⚠️ 手工敲 apt-get 不受影响 ✓；真要升级就在【构建期】升 ✓
APT::Periodic::Enable "0";
APTCONF

# ── ⭐⭐ 主机密钥：**不绑这张镜像** —— 改成【绑这块板子】（[D-048] ② · 用户 2026-15 定）──
#
#   🧪 走过来的路（记下来，免得又走回去）：
#     ① 基线里那把是**构建容器**生成的（垃圾 ✗ —— 注释字段写着 `root@7537e8a5b975` ✓）
#     ② 然后试过"**每张镜像一把**" ⇒ ⚠️ **每次 `make image` 都要换一把** ✗
#        ⇒ 恰恰制造了"known_hosts 老要清"那件事 ✗，而安全上**一点没多** ✓
#     ③ ⭐ 第一性看：主机密钥的用途是**标识【这块板子】**
#        ⇒ 就该**绑机器**，⛔ 不该绑构建产物 ✓
#   ⭐ 所以现在：**镜像里不放钥匙** ✓（让首启那一步照旧生成它自己的 ✓）——
#      烧完卡，由宿主机**推一把"这块板的"**上去（`sh tools/board-key.sh <板子IP>` ✓ ·
#      私钥留在 `cache/` 凭据区 ✓ 不进版本库 ✓）
#      ⇒ ⭐ 重烧不变 ✓ · **换镜像也不变** ✓✓ · **镜像发给别人不自带钥匙** ✓✓
#   ⚠️ `board/hostkeys` 那个单元**已拆**（2026-12-15 用户定 —— 连同 `board/hostkeys/` 目录、
#      machine.conf 那一行、make-scenario 里自动加它那段一起拆 ✓）：
#      🧪 拆之前核过新镜像（`…-5635936.img`）：镜像里**不带待用那把** ⇒ 那单元**空转**
#      （脚本找不到 `/usr/local/share/board-ssh-host-keys/` ⇒ 打印一句就退出 ✓）——
#      ⛔ 不"留着以防万一"：**"看着在跑、其实没做事"的单元**正是这一路撞的假象形状 ✓
#      （将来若真要换回"绑镜像"那套：回归上面 ①②③，把它重新接回来即可 ✓）
#   📌 判据（板上）：`ssh-keyscan -t ed25519 <板子> | ssh-keygen -lf -` == 宿主机 `cache/board-ssh/` 那份 ✓
#      （⚠️ 烧完、**还没推**之前，它仍是首启生成的那把 —— 推完才该是我们那把 ✓）

# ── ⭐⭐ 出卡之前：把 /etc/resolv.conf 交回 systemd-resolved（[D-046]）────────────
#
#   ⚠️ 上面为了让 chroot 里能 apt，把它**照搬了宿主机那份**（宿主机是 WSL ⇒ 那份指向 172.18.x.x，
#      板子上**根本到不了** ✗）⇒ 直接打进卡里 ⇒ **每张新卡都没有 DNS**、**装不了任何包** ✗
#      🧪 2026-12-14 实测过：那张卡上 `apt-get update` 报 `getaddrinfo … Device or resource busy` ✗
#   ⭐ 正解：做成**软链**交给 systemd-resolved（= Debian **本来该有的样子** ✓）——
#      它会把 **netplan / DHCP 给的那些 DNS** 供出来 ✓ ⇒ ⛔ 这里**不写死任何地址**
#      （DNS 是"**这台机器所在网段**"的事实 ⇒ 写死就"换网即废" ✗ —— 见 01-准则的「通用 vs 特有」）
#   ⭐ 判据（在板上、一烧出来就能跑）：`getent hosts <任意域名>` 能解析 ✓
#      （🧪 2026-12-14 板上实测：坏的时候报"解析不了"，换回软链后**当场能解析** ✓）
case "$(readlink "$MNT/etc/resolv.conf" 2>/dev/null)" in
/run/systemd/resolve/*) : ;;   # ⭐ 已经是"交给 resolved"那一类 ⇒ **别动它** ✓（幂等）
*) ln -sf /run/systemd/resolve/stub-resolv.conf "$MNT/etc/resolv.conf" ;;
esac

umount -R "$MNT"; rmdir "$MNT"; MNT=""
# ⚠️ fsck 要对【分区】跑，不能对整个镜像跑（那前面是分区表，不是 ext4）
e2fsck -fy "${LOOP}p1" >/dev/null 2>&1 || true
losetup -d "$LOOP"; LOOP=""

echo
# ⭐ 校验值单独存一份（仿 Armbian 基镜像的 .sha 旁挂文件）——
#    于是"这个 .img 有没有坏"不用再算一遍全盘。
SHA="$(sha256sum "$OUT" | cut -d' ' -f1)"
printf '%s  %s\n' "$SHA" "$(basename "$OUT")" > "$OUT.sha256"

echo "✅ 产物：$OUT"
ls -la "$OUT" "$OUT.sha256"
echo "   版本：$VER · commit $COMMIT · 脏=$DIRTY · 构建于 $BUILT_AT"
echo "   校验：$SHA"
echo "        （也写进了 $OUT.sha256）"
echo "   ⭐ 卡开机后：cat /etc/radxa-platform-release（网页页脚也会显示）"
echo
echo "📋 这张卡开机后会自己做好这些事："
echo "   · 静态 IP + WiFi（见 cache/provision.env）· 用户 + 公钥免密登录"
echo "   · 舵机总线可用（ttyS2 不被控制台占）· 摄像头 / i2c4 / i2c5 / NPU"
echo "   · 音频 codec 驱动自加载 + 声卡 + mixer 自动配"
echo "   · 五个设备守护 + 网页控制台："
echo "       tofd（ToF）· audiod（声卡：电平 + 录音/回放）· robotd（串口总线：机身 IMU + 舵机）"
echo "       camd（摄像头，按需抓帧）· webd → http://<板子IP>:8080"
echo "   ⚠️ 烧完第一次开机，建议照 tools/verify-board.sh 和 待办-需你验证.md 逐条看一遍："
echo "      「服务 enabled」只说明它被拉起来了，不说明硬件真的在工作"
echo "   · 系统用户由 systemd-sysusers 在开机时创建"
