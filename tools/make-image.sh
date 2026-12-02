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
#      tofd / vl53l5cx-demo        → 只能在板上编（要 ST 的 ULD + 板上的 gcc）
#   对应的构建脚本：board/audio/build-codec.sh · board/tof/deploy.sh ·
#                   ( cd services/webd && cargo zigbuild … ) · ( cd services/servoprobe && … )

set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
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
OUT="$ROOT/cache/radxa-zero3w-provisioned-${VER}-${COMMIT}${DIRTY_SUFFIX}.img"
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

MODULES_LOAD="snd-soc-tlv320aic3x bmi088_accel_i2c"
#   snd-soc-tlv320aic3x  音频 codec —— Armbian 内核没编，自己编的外部模块
#   bmi088_accel_i2c     BMI088 加速度计 —— ⚠️ 主线内核 v6.1 连 I2C 版都没有，
#                        是从 v6.12 回移编出来的，见 board/imu/build.sh

# ⭐ 要装的服务**不写在这里** —— 从 board/machine.conf 读（那是"这台机器有什么"的唯一说法）。
# ⚠️ 以前这里手写一份、下面装脚本一份、case 里再一份：**同一件事写三遍**，
#    而 2026-12-01 的教训正是"漏了一处 → 烧出来的卡少两个服务，老卡上看不出来"。
# machine.conf 有两种行：**服务行**用 `|` 分隔，**事实行**是 `key = value`。
# ⚠️ 只挑含 `|` 的（不然 `overlays.kernel = …` 会被当成一个服务行，
#    症状是"某个服务的 unit 不存在" —— 而它根本不是服务）
machine_lines() { grep '|' "$MACHINE" | grep -vE '^[[:space:]]*#'; }
SERVICES="$(machine_lines | cut -d'|' -f1 | tr '\n' ' ')"

[ -f "$BASE" ] || { echo "❌ 缺基镜像：$BASE" >&2; exit 2; }
[ -d "$PREBUILT" ] || { echo "❌ 缺 $PREBUILT" >&2; exit 2; }
[ "$(id -u)" = 0 ] || { echo "❌ 要 root 跑" >&2; exit 2; }
command -v dtc >/dev/null 2>&1 || { echo "❌ 缺 dtc（sudo apt install device-tree-compiler）" >&2; exit 2; }

# 缺产物就明确说"去哪编"，而不是默默做出一张残卡
for f in snd-soc-tlv320aic3x.ko tofd webd servoprobe robotd; do
    [ -f "$PREBUILT/$f" ] || {
        echo "⚠️  $PREBUILT 里缺 $f" >&2
        echo "    snd-soc-tlv320aic3x.ko / tofd / vl53l5cx-demo  只能在板上编：" >&2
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

step "7/11  装预编译产物"
install -d -m 755 "$MNT/lib/modules/$KVER/updates"
for ko in "$PREBUILT"/*.ko; do
    [ -e "$ko" ] || continue
    install -m 644 "$ko" "$MNT/lib/modules/$KVER/updates/"
    printf '    %-26s → /lib/modules/%s/updates/\n' "$(basename "$ko")" "$KVER"
done
# ⭐⭐ **装完 .ko 必须 depmod** —— 否则 `modprobe`（以及 `modules-load.d`）**找不到它们**。
#
#    🧪 2026-12-02 在**真卡**上抓到的：
#       新烧的卡里 `.ko` 躺在 `updates/` 里，而 `modules.dep` 还是**基镜像的**
#       （文件日期差好几个月）→ `modprobe -v snd-soc-tlv320aic3x` 报
#       `FATAL: Module ... not found in directory /lib/modules/…`
#       → **codec 不加载 → 没声卡 → `aic3104-mixer` 失败**；`bmi088_accel_i2c` 同理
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

install -d -m 755 "$MNT/etc/modules-load.d"
for m in $MODULES_LOAD; do echo "$m" >> "$MNT/etc/modules-load.d/board.conf"; done
printf '    modules-load.d: %s\n' "$MODULES_LOAD"

install -d -m 755 "$MNT/usr/local/bin" "$MNT/usr/local/sbin"
for b in servoprobe vl53l5cx-demo webd robotd; do
    [ -f "$PREBUILT/$b" ] || continue
    install -m 755 "$PREBUILT/$b" "$MNT/usr/local/bin/$b"
    printf '    %-26s → /usr/local/bin/\n' "$b"
done
[ -f "$PREBUILT/tofd" ] && { install -m 755 "$PREBUILT/tofd" "$MNT/usr/local/sbin/tofd"; echo "    tofd                       → /usr/local/sbin/"; }
# ⭐ 各模块的脚本也从 machine.conf 读（"源:目标"对，逗号分隔）
machine_lines | while IFS='|' read -r _svc _unit scripts _ug _envs _note; do
    [ -z "$scripts" ] && continue
    echo "$scripts" | tr ',' '\n' | while IFS=: read -r src dst; do
        [ -n "$src" ] || continue
        [ -f "$ROOT/$src" ] || { echo "❌ machine.conf 指的脚本不存在：$src" >&2; exit 1; }
        install -D -m 755 "$ROOT/$src" "$MNT$dst"
        printf '    %-34s → %s\n' "$src" "$dst"
    done
done
# ⚠️ 工具类模块（servoprobe / webd / robotd）的二进制从 cache/prebuilt/ 来，
#    上面的循环已经装过它们了。**少了谁，对应的服务就会 active 但什么都不出来。**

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

step "9/11  装 systemd 服务并 enable"
install -d -m 755 "$MNT/etc/systemd/system/multi-user.target.wants"
# ⭐ unit 的路径也来自 machine.conf —— **不再有一个需要手工同步的 case 表**
#    （那个表曾经把 webd 指到一个不存在的路径，靠一句兜底活着）
machine_lines | while IFS='|' read -r s unit _scripts ug envs _note; do
    src="$ROOT/$unit"
    [ -f "$src" ] || { echo "❌ machine.conf 里 $s 的 unit 不存在：$unit" >&2; exit 1; }
    # ⚠️ 顺带核一条**很容易对不上、又很难倒查**的：unit 里的 User=/Group=
    #    必须和 machine.conf 那一列一致（对不上的症状是"服务起不来"）
    if [ "$ug" != "-" ]; then
        u="${ug%%:*}"; g="${ug##*:}"
        grep -q "^User=$u$" "$src" || { echo "❌ $s：unit 里没有 User=$u（machine.conf 说应该是它）" >&2; exit 1; }
        grep -q "^Group=$g$" "$src" || { echo "❌ $s：unit 里没有 Group=$g" >&2; exit 1; }
        # 再核 sysusers.d 里声明了这个人（三处对不上，服务就是起不来）
        grep -q "^u $u " "$ROOT/board/sysusers.d/70-board.conf" || {
            echo "❌ $s：sysusers.d/70-board.conf 里没声明用户 $u" >&2; exit 1; }
    fi
    install -m 644 "$src" "$MNT/etc/systemd/system/$s.service"
    # ⭐ 机器特有的环境变量写成 **systemd drop-in** ——
    #    于是模块自己的 unit 保持可移植，机器事实只在这份清单里有一处。
    if [ -n "$envs" ] && [ "$envs" != "-" ]; then
        install -d -m 755 "$MNT/etc/systemd/system/$s.service.d"
        DROPIN="$MNT/etc/systemd/system/$s.service.d/machine.conf"
        { echo "# 生成自 board/machine.conf（这台机器有什么的唯一说法）"
          echo "[Service]"
          # ⚠️⚠️ **两种形状要同时成立，而它们对引号的要求正好相反**（🧪 两次都栽过）：
          #   · **多变量**（`A=1 B=2`）→ 必须**【逐条】加引号**。
          #     写成 `Environment="A=1 B=2"` 会被当成**一个**赋值（引号保护里面的空格）
          #     → A 的值变成 `1 B=2` ✗（2026-12-02 在 tofd 上实测）
          #   · **单变量但值里有空格**（`IDS=20 21 22`）→ 必须**整条**只加一对引号。
          #     写成 `"IDS=20" "21" "22"` → systemd **只认第一个**，其余当垃圾丢掉 ✗
          #     ⚠️⚠️ 而它**只在 journal 里抱怨一句**（`Invalid environment assignment`），
          #        没人看 → 症状是"**页面上只剩 1 台舵机**"（2026-12-03 在**真卡**上抓到）
          #
          # ⭐ 一条规则同时满足两种：**含 `=` 的词开始一条新赋值；不含 `=` 的是上一条值的延续**。
          #    → `IDS=20 21` 是一条，`A=1 B=2` 是两条。
          # ⚠️ 别图省事写成 `printf ... "$(printf ... | sed '...')"` ——
          #    **双引号里再嵌 `$( )`、`$( )` 里再带引号的 sed 脚本**，dash 解析不了
          #    （🧪 实测报 `Unterminated quoted string`）。展开成 for/case 最稳。
          printf 'Environment='
          _o=''
          for _kv in $envs; do
              case "$_kv" in
                  *=*) [ -n "$_o" ] && printf '"%s" ' "$_o"; _o="$_kv" ;;
                  *)   _o="$_o $_kv" ;;
              esac
          done
          [ -n "$_o" ] && printf '"%s" ' "$_o"
          echo
        } > "$DROPIN"
        # ⭐⭐ 写完**立刻拿【真的 systemd 解析器】核** ——
        #    "什么算合法"是 systemd 说了算；我们自己照抄规则，等于照抄自己的误解
        #    （今天这个 bug 就是这么来的：**提交信息写着"两种情况都对"，其实没测**）。
        if command -v systemd-analyze >/dev/null 2>&1; then
            bad="$(systemd-analyze verify "$DROPIN" 2>&1 \
                   | grep -i 'Invalid environment assignment' || true)"
            if [ -n "$bad" ]; then
                echo "❌ 架构检查：$s 的 drop-in 里有 systemd【不认】的赋值：" >&2
                printf '%s\n' "$bad" | sed 's/^/     /' >&2
                echo "     → 那几条会被**静默丢掉**（症状：比如舵机面板只剩 1 台）" >&2
                exit 1
            fi
        fi
        printf '    %-18s enabled  (+ drop-in)\n' "$s"
    else
        printf '    %-18s enabled\n' "$s"
    fi
    # enable = 在 wants 目录里放个软链（就是 systemctl enable 干的事）
    ln -sf "/etc/systemd/system/$s.service" \
           "$MNT/etc/systemd/system/multi-user.target.wants/$s.service"
done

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
        echo "   ⚠️ 这就是"编译是好的、卡是残的"那种坏法：症状是服务起不来，" >&2
        echo "      而构建期**完全看不出来**（要烧出来开机才发现）。" >&2
        exit 1
    fi
done
echo "    ✅ 每个 unit 的 ExecStart 都能在镜像里找到"

step "10/11  建系统用户 + webd 凭据"
install -d -m 755 "$MNT/etc/sysusers.d"
install -m 644 "$ROOT/board/sysusers.d/70-board.conf" "$MNT/etc/sysusers.d/70-board.conf"

# ⭐ **udev 规则**（数据类模块，和 sysusers.d 一个形状）——
#    ⚠️ 别漏：`/dev/i2c-*` 的默认权限是 **0600 root:root** ✗，
#       少了这条，**非 root 的守护打不开它**（🧪 tofd 就这么哑了一整天而"服务 active" ✗）。
install -d -m 755 "$MNT/etc/udev/rules.d"
for r in "$ROOT"/board/udev/*.rules; do
    [ -e "$r" ] || continue
    install -m 644 "$r" "$MNT/etc/udev/rules.d/"
    printf '    %-26s → /etc/udev/rules.d/\n' "$(basename "$r")"
done
echo "    sysusers.d/70-board.conf（tofd / audiod / robotd / camd / webd + 各自的附加组）"

# ⚠️ webd 的凭据文件 —— 就是 provision.env 里的那个账号
printf '%s:%s' "$USER_NAME" "$USER_PASSWORD" > "$MNT/etc/webd.auth"
chmod 640 "$MNT/etc/webd.auth"
chown 0:4 "$MNT/etc/webd.auth" 2>/dev/null || true   # root:adm（webd 服务在那个组里）
echo "    /etc/webd.auth（640 root:adm）"

# ⭐ 版本戳进镜像 —— 开机后 `cat /etc/radxa-platform-release` 就知道这是哪张卡。
#    格式仿 /etc/os-release（KEY=value，能被 shell source）。
{
    echo "# 这张卡是什么版本 —— 由 tools/make-image.sh 构建时写入，**别手改**"
    echo "# 格式仿 /etc/os-release（KEY=value）"
    echo "NAME=\"radxa_platform\""
    echo "VERSION=\"$VER\""
    echo "VERSION_ID=\"$VER\""
    echo "BUILD_ID=\"$COMMIT\""
    echo "BUILD_DIRTY=\"$DIRTY\""
    echo "BUILD_DATE=\"$BUILT_AT\""
    echo "BASE_IMAGE=\"$(basename "$BASE")\""
    # ⭐ 每个预编译二进制的指纹（前 12 位）+ 大小 ——
    #    用来回答"卡里那个 robotd 是不是我刚编的"
    for b in robotd servoprobe webd tofd; do
        [ -f "$PREBUILT/$b" ] && \
            echo "BIN_$b=\"$(sha256sum "$PREBUILT/$b" | cut -c1-12) $(stat -c %s "$PREBUILT/$b")\"" || true
    done
} > "$MNT/etc/radxa-platform-release"
chmod 644 "$MNT/etc/radxa-platform-release"
echo "    /etc/radxa-platform-release（版本 $VER · commit $COMMIT · 脏=$DIRTY）"

step "11/11  provisioning.sh + 卸载 + fsck"
cat > "$MNT/root/provisioning.sh" <<EOF
#!/bin/bash
set -e
hostnamectl set-hostname "$HOSTNAME"
echo "provisioning done: \$(date -Is) host=\$(hostname)" > /root/.provisioned
EOF
chmod 755 "$MNT/root/provisioning.sh"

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
