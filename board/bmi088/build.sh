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
#   Linux 官方 stable，tag `v6.1.115` —— 和板上内核版本精确对应。
#   和 tlv320aic3x 那次同一条规矩。
#
# ── 一个要先想清楚的事 ──────────────────────────────────────────
#   主线内核的 BMI088 驱动【只有加速度计】，没有陀螺仪。
#   所以这个模块给的是 **accel**（重力方向 → 姿态倾斜）。
#   ⚠️ 陀螺仪（0x68）暂时没驱动 —— 好在自检的判据（"直立时 gravity ≈ [0,0,-1]"）
#      只需要加速度计。
#
# ── 用法 ────────────────────────────────────────────────────────
#   sh board/bmi088/build.sh <板子IP> [用户名]

set -eu

IP="${1:-}"
USER="${2:-k}"
KVER_EXPECT="6.1.115-vendor-rk35xx"
# ⚠️ 两个 tag，不是笔误 —— 见下面的说明
TAG_CORE="v6.1.115"     # 核心：必须和板上内核版本一致（它要对着 v6.1 的内核 API 编）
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
       所以核心拿 v6.1 的（要和板上内核 API 对得上），
       i2c 绑定拿 v6.12 的（v6.1 里没这个文件）。
       能这么拼是因为 i2c 那半很薄：只是 probe 时调核心的
       bmi088_accel_core_probe()，而那个函数在 v6.1 的核心头里已经声明了。
NOTE
mkdir -p "$SRC"
for f in bmi088-accel-core.c bmi088-accel.h; do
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
# 核心 + I2C 绑定合成一个模块（同 tlv320aic3x 的理由：
# 分开的话 i2c 那半要靠 EXPORT_SYMBOL 拿核心的符号，合起来就没这个问题）
obj-m += bmi088_accel_i2c.o
bmi088_accel_i2c-y := bmi088-accel-core.o bmi088-accel-i2c.o
EOF

echo
echo "==> 2/4  送到板上"
ssh -o BatchMode=yes "$USER@$IP" "rm -rf /tmp/bmi088build && mkdir -p /tmp/bmi088build"
scp -q -o BatchMode=yes "$SRC"/* "$USER@$IP:/tmp/bmi088build/"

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
modinfo bmi088_accel_i2c.ko 2>/dev/null | grep -E "^(filename|description|license|vermagic)" | sed 's/^/    /'
REMOTE

echo
echo "==> 4/4  把编好的 .ko 取回宿主机"
DEST="$(cd "$(dirname "$0")/../.." && pwd)/cache/prebuilt"
mkdir -p "$DEST"
scp -q -o BatchMode=yes "$USER@$IP:/tmp/bmi088build/bmi088_accel_i2c.ko" "$DEST/" \
  && echo "    ✅ → cache/prebuilt/bmi088_accel_i2c.ko" || echo "    ❌ 取回失败"
