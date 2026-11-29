#!/bin/sh
# 镜像解剖 —— 拆开一个 .img，逐块说清「这是什么、放在哪、谁生成的」
#
# 用法：  sh tools/dissect-image.sh <image.img[.xz]>
#
# ⚠️ 设计前提：**不用 root、不用 mount**（本机 sudo 要密码）。
#      分区表  → sgdisk / fdisk
#      ext4    → debugfs · dumpe2fs（能读内容，不用挂载）
#      FAT     → file + strings（本机没装 mtools，只能这样）
#
# 之所以能做到免 root，是因为「读」一个镜像只需要**按偏移量取字节** ——
# 挂载是把内核的 VFS 接上去，读内容并不需要它。

set -u

IMG="${1:-}"
if [ -z "$IMG" ] || [ ! -f "$IMG" ]; then
    echo "用法：sh $0 <image.img[.xz]>" >&2
    exit 2
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

hdr() { printf '\n\033[1m=== %s\033[0m\n' "$*"; }
sub() { printf '\n\033[1m--- %s\033[0m\n' "$*"; }

# ── 0. 解压（如果要）─────────────────────────────────────────────
case "$IMG" in
    *.xz)  RAW="$WORK/image.img";  hdr "0. 解压（xz -d）"; xz -dc "$IMG" > "$RAW" ;;
    *)     RAW="$IMG" ;;
esac
[ -f "$RAW" ] || { echo "解压失败" >&2; exit 1; }

hdr "1. 这是什么文件"
file "$RAW"
printf '  大小  %s 字节 (%.1f MB)\n' "$(stat -c%s "$RAW")" \
    "$(echo "$(stat -c%s "$RAW")/1048576" | bc -l)"
sub "分区表类型"
fdisk -l "$RAW" 2>/dev/null | head -3 || echo "  (fdisk 读不出来)"

# ── 2. 分区表 ───────────────────────────────────────────────────
hdr "2. 分区表（谁放在哪）"
sgdisk -p "$RAW" 2>/dev/null || fdisk -l "$RAW"

# ── 3. ⭐ 分区【之外】的区域 ────────────────────────────────────
# Rockchip 的引导不是放在分区里的 —— 它按"扇区号"直接写在裸设备上。
# 这是 ARM 板和 x86 最不一样的地方之一：x86 有 EFI 分区，这里没有。
hdr "3. ⭐ 分区【之外】的裸区域（Rockchip 引导就藏在这）"
for sec in 64 128 512 1024 2048 4096 8192 16384; do
    off=$((sec * 512))
    [ "$off" -ge "$(stat -c%s "$RAW")" ] && continue
    sig=$(dd if="$RAW" bs=512 skip="$sec" count=4 2>/dev/null | strings -n 6 | head -2 | tr '\n' ' ')
    [ -n "$sig" ] && printf '  扇区 %-6s (偏移 0x%-8x)  %s\n' "$sec" "$off" "$sig"
done

# ── 4. 逐分区拆开 ───────────────────────────────────────────────
hdr "4. 每个分区里到底是什么"
NPART=$(sgdisk -p "$RAW" 2>/dev/null | awk '/^Number/{f=1;next} f&&/^[[:space:]]*[0-9]+/{n++} END{print n+0}')
[ "$NPART" -eq 0 ] && NPART=$(fdisk -l "$RAW" 2>/dev/null | grep -c "^$RAW")

i=1
while [ "$i" -le "${NPART:-0}" ]; do
    info=$(sgdisk -i "$i" "$RAW" 2>/dev/null)
    start=$(echo "$info" | awk '/First sector/ {print $3}')
    last=$(echo "$info"  | awk '/Last sector/  {print $3}')
    name=$(echo "$info"  | awk -F': ' '/Name:/ {print $2}')
    [ -z "$start" ] && { i=$((i+1)); continue; }
    cnt=$((last - start + 1))

    sub "分区 $i  「${name:-无名字}」  扇区 $start..$last  ($((cnt*512/1048576)) MB)"
    P="$WORK/p$i.img"
    dd if="$RAW" of="$P" bs=512 skip="$start" count="$cnt" 2>/dev/null
    file "$P" | sed 's/^/  /'

    case "$(file -b "$P")" in
        *ext2*|*ext3*|*ext4*|*"ext filesystem"*)
            echo "  ── 根目录 ──"
            debugfs -R "ls -l /" "$P" 2>/dev/null | head -25 | sed 's/^/    /'
            echo "  ── 文件系统信息 ──"
            dumpe2fs -h "$P" 2>/dev/null | grep -iE "Filesystem volume|Block count|Free blocks|Inode count" | sed 's/^/    /'
            ;;
        *FAT*|*fat*)
            echo "  ⚠️ 本机没有 mtools，只能用 strings 猜文件名："
            strings -n 5 "$P" | grep -iE "\.(txt|scr|dtb|img|itb|bin|elf)$|armbianEnv|boot" | sort -u | head -20 | sed 's/^/    /'
            ;;
        *)
            echo "  (认不出的文件系统，看前 256 字节：)"
            xxd -l 256 "$P" | head -8 | sed 's/^/    /'
            ;;
    esac
    i=$((i+1))
done

hdr "5. 汇总"
echo "  分区数        $NPART"
echo "  分区外的区域  从扇区 64 起（Rockchip 引导）"
echo "  ⚠️ 要真正读懂 rootfs，用：debugfs -R \"ls -l /etc\" <分区镜像>"
