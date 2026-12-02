#!/bin/sh
# 把 BMI088（加速度计）的 I2C 驱动编成外部模块插进板上内核
#
# ── 为什么要自己编 ──────────────────────────────────────────────
#   板上内核里 BMI088 的驱动【只编了 SPI 版】：
#       CONFIG_BMI088_ACCEL=m
#       CONFIG_BMI088_ACCEL_SPI=m      ← 只有这个
#   而 HAT 上这颗挂在 **I2C** 上（i2c3 @ 0x19），所以现有的模块绑不上。
#   ⭐ 这也是参考实现把它叫作 "dormant BMI088" 的原因 —— 它也没驱动起来。
#
#   做法同音频那个：板上已有内核头文件，编个 .ko 插进去就行 ——
#   **不换内核、不动引导、没有起不来的风险**。
#
# ── 源码从哪来（用户已批准从 kernel.org 取）──────────────────────
#   Linux 官方 stable —— 和板上内核版本精确对应。和 tlv320aic3x 那次同一条规矩。
#   只取**两样**：
#     · bmi088-accel.h      @ v6.1.115  （声明核心导出的那几个符号，和板上内核同版）
#     · bmi088-accel-i2c.c  @ v6.12     （i2c 绑定；v6.1 里【根本没有这个文件】）
#   ⛔ **不取 bmi088-accel-core.c** —— 核心由**内核自带的** bmi088-accel-core.ko 给。
#
# ── ⛔ 为什么【绝不能】把 core 链进来（2026-12-02 实测踩过，别改回去）─────
#   这一版以前是：  bmi088_accel_i2c-y := bmi088-accel-core.o bmi088-accel-i2c.o
#   理由是「分开的话 i2c 那半要靠 EXPORT_SYMBOL 拿核心的符号，合起来就没这个问题」。
#   ⚠️ 那个理由在**别的**子系统成立，在**这个**子系统不成立 ✗。
#
#   🧪 实况：板上内核**本来就编了** core + spi（只有 SPI 版，没有 I2C 版）：
#       /lib/modules/$KVER/kernel/drivers/iio/accel/bmi088-accel-core.ko
#         ↑ 它导出了我们需要的**全部四个**符号（EXPORT_SYMBOL_GPL，带 CRC）：
#             bmi088_regmap_conf · bmi088_accel_core_probe
#             bmi088_accel_core_remove · bmi088_accel_pm_ops
#       /lib/modules/$KVER/kernel/drivers/iio/accel/bmi088-accel-spi.ko
#
#   于是把 core 链进来 = 我们的 .ko **也导出**同样的符号 → 内核拒绝：
#       bmi088_accel_i2c: exports duplicate symbol bmi088_accel_core_probe
#                          (owned by bmi088_accel_core)
#   ⚠️⚠️ 而它报给用户的是 **`modprobe: ... Exec format error`** ——
#        字面上完全看不出是「符号撞车」，会一路把人带去查 ELF/vermagic ✗（我们就被带偏过）。
#   ⭐ 更坏的是 depmod 被带偏，生成出一条**假依赖**：
#       modules.dep:  bmi088-accel-spi.ko: updates/bmi088_accel_i2c.ko
#
#   ✅ 正解就是**只编 i2c 那一半**，核心用内核自带的。判据是机械的（下面编译段自己查）：
#       modinfo 的 `depends` 里必须有 **bmi088-accel-core**
#     —— 有它 = 我们是【靠着】内核那个核心；没有 = 又把 core 链进来了 ✗
#
# ── 一个要先想清楚的事 ──────────────────────────────────────────
#   主线内核的 BMI088 驱动【只有加速度计】，没有陀螺仪。
#   所以这个模块给的是 **accel**（重力方向 → 姿态倾斜）。
#   ⚠️ 陀螺仪（0x68）暂时没驱动 —— 好在自检的判据（"直立时 gravity ≈ [0,0,-1]"）
#      只需要加速度计。
#
# ── 用法 ────────────────────────────────────────────────────────
#   sh board/imu/build.sh <板子IP> [用户名]

set -eu

IP="${1:-}"
USER="${2:-k}"
KVER_EXPECT="6.1.115-vendor-rk35xx"
# ⚠️ 两个 tag，不是笔误 —— 见下面的说明
TAG_CORE="v6.1.115"     # 头文件：必须和板上内核/内核自带那个 core 的 API 对得上
TAG_I2C="v6.12"         # i2c 绑定：v6.1 里【根本不存在这个文件】
BASEURL="https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/plain/drivers/iio/accel"
SRC="/tmp/bmi088-src"

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }

echo "==> 1/4  抓源码（宿主机抓 —— kernel.org 从这边通）"
cat <<'NOTE'
    ⚠️ 为什么两个 tag：查了内核自己的 Makefile ——
         v6.1.115 : core + spi          （【没有 i2c】）
         v6.6     : core + spi          （还是没有）
         v6.12    : core + I2C + spi    ← i2c 是在这之间才加进去的
       所以**头**拿 v6.1 的（要和板上内核 + 内核自带那个 core 对得上），
       **i2c 绑定**拿 v6.12 的（v6.1 里没这个文件）。
       能这么拼是因为 i2c 那半很薄：probe 时只调核心的
       bmi088_accel_core_probe()，而那四个符号在 v6.1 的核心头里已经声明了
       —— 运行期由**内核自带的** bmi088-accel-core.ko 提供。
    ⛔ 不再取 bmi088-accel-core.c（见文件头那段：链进来就会撞符号）。
NOTE
mkdir -p "$SRC"
rm -f "$SRC/bmi088-accel-core.c"   # ⛔ 清掉旧版留下的，免得「源码在、却没编」让人误会
for f in bmi088-accel.h; do
    if [ ! -s "$SRC/$f" ]; then
        curl -fsSL --max-time 60 -o "$SRC/$f" "$BASEURL/$f?h=$TAG_CORE" \
          || { echo "❌ 拿不到 $f（@$TAG_CORE）" >&2; exit 1; }
    fi
    printf '    %-26s %6s 字节  ← %s\n' "$f" "$(stat -c%s "$SRC/$f")" "$TAG_CORE"
done
f=bmi088-accel-i2c.c
if [ ! -s "$SRC/$f" ]; then
    curl -fsSL --max-time 60 -o "$SRC/$f" "$BASEURL/$f?h=$TAG_I2C" \
      || { echo "❌ 拿不到 $f（@$TAG_I2C）" >&2; exit 1; }
fi
printf '    %-26s %6s 字节  ← %s\n' "$f" "$(stat -c%s "$SRC/$f")" "$TAG_I2C"

echo
echo "    --- 回移到 v6.1：两处 API 差异（都是小改）---"
cat <<'PATCH'
      v6.12 写法                                 v6.1 该怎么写
      ① probe(struct i2c_client *i2c)      →     probe(struct i2c_client *i2c,
                                                       const struct i2c_device_id *id)
         （v6.6 之后 .probe 的签名变成只接 i2c_client*，
           而 v6.1 还是老的"多带一个 id 参数"那一版）
      ②  const ... *id = i2c_client_get_device_id(i2c);  →  【删掉】
         那个函数 v6.1 里没有；老的写法就是让 id 从参数进来
      ⭐ 两处都只是"接口形状"的差异，没有语义变化 —— 逻辑一行没动。
PATCH
sed -i \
  -e 's|^static int bmi088_accel_probe(struct i2c_client \*i2c)$|static int bmi088_accel_probe(struct i2c_client *i2c,\n\t\t\t\t      const struct i2c_device_id *id)|' \
  -e '/const struct i2c_device_id \*id = i2c_client_get_device_id(i2c);/d' \
  "$SRC/bmi088-accel-i2c.c"
grep -n -A 3 "static int bmi088_accel_probe" "$SRC/bmi088-accel-i2c.c" | sed 's/^/      /'

echo
echo "    --- ⭐ 它认哪个 compatible（设备树 overlay 里要照这个写）---"
grep -A 6 "of_device_id" "$SRC/bmi088-accel-i2c.c" 2>/dev/null | grep -E "compatible" | sed 's/^/      /'
grep -A 6 "i2c_device_id" "$SRC/bmi088-accel-i2c.c" 2>/dev/null | grep -E '\{ "' | sed 's/^/      /'

cat > "$SRC/Makefile" <<'EOF'
# ⭐ 只编 I2C 绑定这一半 —— 核心（core）由【内核自带的】bmi088-accel-core.ko 提供。
#    ⛔ 别把 bmi088-accel-core.o 链进来：内核里已经有一个，会撞符号
#       （症状是骗人的 `Exec format error`，见本文件开头那段）。
obj-m += bmi088_accel_i2c.o
bmi088_accel_i2c-y := bmi088-accel-i2c.o
EOF

echo
echo "==> 2/4  送到板上"
ssh -o BatchMode=yes "$USER@$IP" "rm -rf /tmp/bmi088build && mkdir -p /tmp/bmi088build"
# ⚠️ 显式列清单，不用 `$SRC/*` —— 免得旧版留下的 core.c 被顺手带上去，
#    变成「板上有个没人编的源文件」，下一个人就得猜它算不算数。
scp -q -o BatchMode=yes "$SRC/Makefile" "$SRC/bmi088-accel.h" "$SRC/bmi088-accel-i2c.c" \
    "$USER@$IP:/tmp/bmi088build/"

echo
echo "==> 3/4  在板上编译"
ssh -o BatchMode=yes "$USER@$IP" "bash -s" <<REMOTE
set -e
KVER=\$(uname -r)
echo "    板上内核: \$KVER"
[ "\$KVER" = "$KVER_EXPECT" ] || echo "    ⚠️ 和脚本预期的 $KVER_EXPECT 不一样"
KDIR=/lib/modules/\$KVER/build
cd /tmp/bmi088build
make -C "\$KDIR" M=\$PWD modules 2>&1 | tail -20
echo
echo "    --- 产物 ---"
ls -la *.ko 2>/dev/null || { echo "    ❌ 没编出 .ko"; exit 1; }
# ⚠️ 用绝对路径：非登录 ssh 的 PATH 里**没有 /sbin**（modinfo 在那儿）。
#    这个坑骗过一次 —— 老写法 `modinfo … 2>/dev/null | grep …` 静默输出空，
#    而**管道最后一段是 sed，退出码 0**，所以 set -e 也拦不住 ✗。
MI=/sbin/modinfo; [ -x "\$MI" ] || MI=\$(command -v modinfo)
"\$MI" bmi088_accel_i2c.ko 2>/dev/null | grep -E "^(filename|description|license|vermagic|depends)" | sed 's/^/    /'
echo
echo "    --- ⭐ 判据：它是不是【靠着】内核那个核心（而不是自带一个）---"
DEP=\$("\$MI" -F depends bmi088_accel_i2c.ko 2>/dev/null)
echo "    depends: [\$DEP]"
case "\$DEP" in
  *bmi088-accel-core*)
    echo "    ✅ 依赖内核自带的 bmi088-accel-core ✓（没有重复符号这条路）" ;;
  *)
    echo "    ⛔ depends 里【没有】bmi088-accel-core —— 是不是又把 core 链进来了？"
    echo "       查 Makefile 那两行：只许有 bmi088-accel-i2c.o，不许有 bmi088-accel-core.o"
    exit 1 ;;
esac
REMOTE

echo
echo "==> 4/4  把编好的 .ko 取回宿主机"
DEST="$(cd "$(dirname "$0")/../.." && pwd)/cache/prebuilt"
mkdir -p "$DEST"
scp -q -o BatchMode=yes "$USER@$IP:/tmp/bmi088build/bmi088_accel_i2c.ko" "$DEST/" \
  && echo "    ✅ → cache/prebuilt/bmi088_accel_i2c.ko" || echo "    ❌ 取回失败"
