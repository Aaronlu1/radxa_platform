#!/bin/sh
# 把 TLV320AIC3X（含 AIC3104）的 codec 驱动，编成【外部模块】插进板上内核
#
# ── 源码从哪来（用户已明确批准）─────────────────────────────────
#   **Linux 官方内核源码站 git.kernel.org**，stable 分支，tag `v6.1.115`
#   —— 和板上内核 `6.1.115-vendor-rk35xx` 的版本【精确对应】。
#
#   ⚠️ 用这个 tag 不是随便挑的：驱动和内核的 ASoC 接口是绑死的，
#      版本对不上会编不过或运行时炸。板上 `uname -r` 就是 6.1.115。
#
# ── 为什么选 tlv320aic3x，而不是 tlv320aic31xx ──────────────────
#   两个驱动名字都像能管 AIC3104，但读 compatible 表就知道：
#     aic31xx 认：aic310x / aic311x / aic3100 / aic3110 / aic3120 / aic3111 / dac3100 / dac3101
#                 ⚠️【没有】tlv320aic3104
#     aic3x   认：aic3x / aic33 / aic3007 / ⭐ tlv320aic3104 / aic3106
#   而且板子原来那个【能出声】的镜像，lsmod 里就是 snd_soc_tlv320aic3x。
#
# ── 为什么是"编模块"而不是"编整个内核" ──────────────────────────
#   Armbian 的 vendor 内核没编这个驱动（CONFIG_SND_SOC_TLV320AIC3X is not set），
#   但 ⭐ 内核头文件已经在板上（linux-headers-vendor-rk35xx）。
#   → 不用换内核、不用重刷、**没有起不来的风险**，编个 .ko 插进去就行。
#   ⚠️ 但这是"补一个驱动"，不是"学编内核"。改 .config 重编 vmlinuz 是另一件事。
#
# ── 一个坑：v6.1 把这个驱动【拆成了三个文件】────────────────────
#   tlv320aic3x.c       核心（注册 codec 组件）
#   tlv320aic3x-i2c.c   I2C 绑定（of_device_id 在这里）
#   tlv320aic3x.h       本地头
#   → 这也解释了配置里为什么 _I2C 和 _SPI 是分开的开关。
#
# ── 用法 ────────────────────────────────────────────────────────
#   sh board/audio/build-codec.sh <板子IP> [用户名]

set -eu

IP="${1:-}"
USER="${2:-k}"
KVER_EXPECT="6.1.115-vendor-rk35xx"
TAG="v6.1.115"
BASEURL="https://git.kernel.org/pub/scm/linux/kernel/git/stable/linux.git/plain/sound/soc/codecs"
SRC="/tmp/tlv320aic3x-src"

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }

echo "==> 1/4  抓源码（宿主机抓 —— kernel.org 从这边通）"
echo "    来源：git.kernel.org 官方 Linux stable，tag $TAG"
mkdir -p "$SRC"
for f in tlv320aic3x.c tlv320aic3x.h tlv320aic3x-i2c.c; do
    if [ ! -s "$SRC/$f" ]; then
        curl -fsSL --max-time 60 -o "$SRC/$f" "$BASEURL/$f?h=$TAG" \
          || { echo "❌ 拿不到 $f" >&2; exit 1; }
    fi
    printf '    %-22s %6s 字节\n' "$f" "$(stat -c%s "$SRC/$f")"
done

cat > "$SRC/Makefile" <<'EOF'
# ⚠️ 把核心和 I2C 绑定【合成一个模块】。
#    分成两个的话，i2c 那半要靠 EXPORT_SYMBOL 去拿核心的符号（aic3x_probe / aic3x_regmap），
#    合起来就没这个问题，功能完全一样。
obj-m += snd-soc-tlv320aic3x.o
snd-soc-tlv320aic3x-y := tlv320aic3x.o tlv320aic3x-i2c.o
EOF

echo
echo "==> 2/4  送到板上"
ssh -o BatchMode=yes "$USER@$IP" "rm -rf /tmp/kbuild && mkdir -p /tmp/kbuild"
scp -q -o BatchMode=yes "$SRC"/* "$USER@$IP:/tmp/kbuild/"
echo "    送出：$(ls "$SRC" | tr '\n' ' ')"

echo
echo "==> 3/4  在板上编译（板上自带 gcc 14.2 和内核头文件，原生编）"
ssh -o BatchMode=yes "$USER@$IP" "bash -s" <<REMOTE
set -e
KVER=\$(uname -r)
echo "    板上内核: \$KVER"
[ "\$KVER" = "$KVER_EXPECT" ] || echo "    ⚠️ 和脚本预期的 $KVER_EXPECT 不一样"
KDIR=/lib/modules/\$KVER/build
[ -d "\$KDIR" ] || { echo "    ❌ 缺内核头文件 \$KDIR"; exit 1; }
cd /tmp/kbuild
make -C "\$KDIR" M=\$PWD modules 2>&1 | tail -25
echo
echo "    --- 产物 ---"
ls -la *.ko 2>/dev/null || { echo "    ❌ 没编出 .ko"; exit 1; }
modinfo snd-soc-tlv320aic3x.ko 2>/dev/null | grep -E "^(filename|description|license|vermagic)" | sed 's/^/    /'
REMOTE

echo
echo "==> 4/4  ⭐ 把编好的 .ko 取回宿主机"
# ⚠️ 为什么必须取回来：镜像是在【宿主机】上做的（losetup + mount），
#    而这个模块只能在【板上】编（要用板上的内核头文件）。
#    所以两边要接一下 —— 取回到 cache/prebuilt/，make-image.sh 会把它装进镜像。
DEST="$(cd "$(dirname "$0")/../.." && pwd)/cache/prebuilt"
mkdir -p "$DEST"
scp -q -o BatchMode=yes "$USER@$IP:/tmp/kbuild/snd-soc-tlv320aic3x.ko" "$DEST/" \
  && echo "    ✅ → cache/prebuilt/snd-soc-tlv320aic3x.ko" \
  || { echo "    ❌ 取回失败（板上脚本可能失败了）" >&2; exit 1; }
ls -la "$DEST/snd-soc-tlv320aic3x.ko" | awk '{printf "       %s 字节\n", $5}'
