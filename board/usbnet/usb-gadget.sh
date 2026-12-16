#!/bin/sh
# 把 USB-C 那个口配成 **USB gadget 网卡** —— 这是"有线那条链路"。
#
#   usb-gadget.sh up      建起来（幂等：已经在就只补差的）
#   usb-gadget.sh down    拆掉（⭐ **可退**：出问题一条命令回原样）
#   usb-gadget.sh status  现在什么样
#
# ── 为什么要有它（和 WiFi 那条链路的关系）──────────────────────────
#   ⭐ **同一套 WebSocket 协议，跑在两个载体上**：
#        WiFi        `ws://192.168.71.63:8080/ws`
#        USB gadget  `ws://10.55.0.1:8080/ws`      ← 本脚本建的就是这条路
#   ⭐ 有线的好处：**没有 WiFi 的丢包和抖动**（🧪 WiFi 实测丢 0.8%、尾巴 63 ms～1 s），
#      而且**不烧射频的电**（合低功耗准则）。代价是**占一根线**。
#
# ── 内核支持（🧪 2026-12-03 在板上查过，都有，不用改内核）──────────
#   CONFIG_USB_GADGET=y · CONFIG_USB_CONFIGFS=y
#   CONFIG_USB_CONFIGFS_ECM/RNDIS/NCM = y · CONFIG_USB_DWC3_DUAL_ROLE=y
#   UDC: fcc00000.usb 在 · configfs 已挂载
#
# ── ⚠️ 宿主机认哪个功能（这一步**没法在板上验**）────────────────────
#   · **Windows** → 认 `rndis`（在盒驱动）· ⚠️ NCM 在新版 Windows 上更受支持，
#     但 RNDIS 兼容面更广 → **默认给 rndis + ecm 两个**，宿主机自己挑
#   · **Linux / macOS** → 认 `ecm`
#   如果宿主机犯糊涂（认成两个网卡 / 认不出来），用 USBNET_FUNCS 只留一个再试：
#        USBNET_FUNCS=rndis usb-gadget.sh down && USBNET_FUNCS=rndis usb-gadget.sh up
#
# ── ⚠️ 宿主机侧要手动配个 IP（板上不发 DHCP —— 那要常驻一个守护，费电）──
#   板子固定 **10.55.0.1/24**，宿主机那侧配 **10.55.0.2/24** 就行（一次性）。
#   ⭐ 故意**不做 DHCP**：低功耗是设计准则，为了一根调试线常驻一个守护不划算；
#      而且固定 IP 比 DHCP 更可复现。

set -eu

NAME=${USBNET_NAME:-radxa-usbnet}
G=/sys/kernel/config/usb_gadget/$NAME
IF=${USBNET_IF:-usb0}
CIDR=${USBNET_IP:-10.55.0.1/24}
FUNCS=${USBNET_FUNCS:-rndis}
#   ⚠️⚠️ **默认只给一个** —— 🧪 实测给两个（`rndis ecm`）会在板上出现**两张网卡**
#      （`usb0` + `usb1`），宿主机那边容易认糊涂。**一个功能 = 一张网卡**，干净。
#      换宿主机再换这个值：Windows → `rndis`（在盒驱动，兼容面最广）· Linux/macOS → `ecm`
# ⚠️ MAC 要**固定**：不然宿主机每次重插都当成一张新网卡（Windows 上尤其烦）
MAC_BASE=${USBNET_MAC:-02:11:22:33:44}
# ⭐ **这台机器叫什么** —— 宿主机看到的 USB 三个身份串就用它。
#    值来自 `board/machine.conf` 的 `machine.name`，经卡里的版本戳传下来
#    （**一处写、多处读** ✓ · [D-049]）。
#   ⚠️⚠️ **变量名不能用 `NAME`** —— 上面第 34 行已经有一个 `NAME`（那是**USB 网卡名**）✗
#   ⚠️ 而且**从文件里取字段**、不是 `source` 它：source 会把那份文件里的 `NAME` 一起灌进来（同上 ✗）
BOARD_NAME=$(sed -n 's/^NAME *= *//p' /etc/radxa-platform-release 2>/dev/null | head -1 | tr -d '"')

say() { printf '    %s\n' "$*"; }
die() { printf '❌ %s\n' "$*" >&2; exit 1; }

[ -d /sys/kernel/config/usb_gadget ] || {
    mount -t configfs none /sys/kernel/config 2>/dev/null || true
    [ -d /sys/kernel/config/usb_gadget ] || die "没有 configfs/usb_gadget（内核没编？）"
}

udc_list() { ls /sys/class/udc 2>/dev/null; }

do_down() {
    if [ -d "$G" ]; then
        # ⚠️ 先解绑 UDC 再删目录：反过来会 EBUSY
        echo "" > "$G/UDC" 2>/dev/null || true
        # 删掉 config 里的软链（不删的话 rmdir 会失败）
        for l in "$G"/configs/*/*.*; do
            [ -L "$l" ] && rm -f "$l"
        done
        rmdir "$G"/configs/*/strings/*/ "$G"/configs/*/ "$G"/functions/*/ "$G"/strings/*/ "$G" 2>/dev/null || true
        say "拆掉了 $G"
    else
        say "本来就没有 $G"
    fi
    # ⚠️ 结尾必须是"一定成功"的语句：`set -e` 下 `A && B` 整体失败会**直接退出**
    ip link show "$IF" >/dev/null 2>&1 && ip addr flush dev "$IF" 2>/dev/null || true
    return 0
}

do_status() {
    if [ ! -d "$G" ]; then
        echo "    gadget：没建"
    else
        echo "    gadget：$G"
        echo "      UDC     = $(cat "$G/UDC" 2>/dev/null || echo '（没绑）')"
        echo "      功能    = $(ls "$G/functions" 2>/dev/null | tr '\n' ' ')"
        echo "      已挂载的= $(ls "$G/configs"/*/ 2>/dev/null | grep -v ':' | tr '\n' ' ')"
    fi
    echo "    接口 $IF：$(ip -br addr show "$IF" 2>/dev/null || echo '（没有）')"
    echo "    可用 UDC：$(udc_list | tr '\n' ' ')"
}

do_up() {
    mkdir -p "$G"
    echo 0x1d6b > "$G/idVendor"   # Linux Foundation
    echo 0x0104 > "$G/idProduct"  # Multifunction Composite Gadget
    echo 0x0100 > "$G/bcdDevice"
    echo 0x0200 > "$G/bcdUSB"

    mkdir -p "$G/strings/0x409"
    # ⭐ 三个身份串 = **这台机器的名字**（从上面那个 BOARD_NAME 来）——
    #    ⛔ 不再各写一份字面量（那三个值原先三处不一致：`radxa-zero3w` / `radxa_platform` / `radxa-platform`）
    #    ⚠️ 各自都留一个 `${…:-}` 覆盖位：消费者想区分（比如 manufacturer 写自己公司）不必改代码 ✓
    echo "${USBNET_SERIAL:-${BOARD_NAME:-radxa-zero3w}}"        > "$G/strings/0x409/serialnumber"
    echo "${USBNET_MFR:-${BOARD_NAME:-radxa_platform}}"         > "$G/strings/0x409/manufacturer"
    echo "${USBNET_PRODUCT:-${BOARD_NAME:-radxa-platform} net}" > "$G/strings/0x409/product"

    mkdir -p "$G/configs/c.1/strings/0x409"
    echo "net"  > "$G/configs/c.1/strings/0x409/configuration"
    echo 250    > "$G/configs/c.1/MaxPower"

    i=0
    for f in $FUNCS; do
        case "$f" in
            rndis) d="$G/functions/rndis.usb0" ;;
            ecm)   d="$G/functions/ecm.usb0" ;;
            ncm)   d="$G/functions/ncm.usb0" ;;
            *)     die "不认识的功能：$f（只认 rndis / ecm / ncm）" ;;
        esac
        mkdir -p "$d"
        # 板子这侧的 MAC（宿主那侧由它自己定）
        if [ -e "$d/dev_addr" ]; then
            printf '%s:%02x\n' "$MAC_BASE" "$((i + 1))" > "$d/dev_addr"
        fi
        # ⚠️ `set -e` 下条件为假会**直接退出** —— 所以 `&&` 之后要 `|| true`
        [ -e "$d/host_addr" ] && printf '%s:%02x\n' "$MAC_BASE" "$((i + 0x10))" > "$d/host_addr" || true
        ln -sfn "$d" "$G/configs/c.1/$(basename "$d")"
        # ⚠️ configfs 读出来带 NUL，`$( )` 会警告 → 洗掉再显示
        _mac=$(tr -d '\0' < "$d/dev_addr" 2>/dev/null || echo '—')
        say "功能 $f 加上了（MAC $_mac）"
        i=$((i + 1))
    done

    # ── 绑 UDC：这一步之后宿主机才会看到设备 ──
    udc=$(udc_list | head -1)
    [ -n "$udc" ] || die "没有可用的 UDC（USB 控制器没就绪？）"
    if [ "$(cat "$G/UDC" 2>/dev/null || true)" != "$udc" ]; then
        echo "$udc" > "$G/UDC"
        say "绑到 UDC $udc"
    fi

    # ── 给接口配 IP（⭐ 宿主机那侧要自己配 10.55.0.2/24）──
    # ⚠️ 接口名是 **内核按顺序起的**，不一定是 usb0 —— 等它出现，再认出来
    n=0
    while [ ! -e "/sys/class/net/$IF" ] && [ "$n" -lt 20 ]; do
        sleep 0.25; n=$((n + 1))
    done
    if [ -e "/sys/class/net/$IF" ]; then
        ip addr replace "$CIDR" dev "$IF" 2>/dev/null || ip addr add "$CIDR" dev "$IF" 2>/dev/null || true
        ip link set "$IF" up
        say "$IF = $CIDR（宿主机那侧配 10.55.0.2/24）"
    else
        say "⚠️ 接口 $IF 还没出现 —— 先插线（宿主机那边一认，它就有了）"
    fi
    say "好了。宿主机插上 USB-C 之后：配 10.55.0.2/24，然后 ws://10.55.0.1:8080/ws"
}

case "${1:-}" in
    up)     do_up ;;
    down)   do_down ;;
    status) do_status ;;
    *)      echo "用法：$0 up|down|status" >&2; exit 2 ;;
esac
