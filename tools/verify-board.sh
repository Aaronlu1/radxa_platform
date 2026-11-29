#!/bin/bash
# 上板验证 —— 对着架构文档 附录 B.2 那八步，把"事实"全量出来
#
# 用法（在宿主机上跑，脚本本身走 stdin 送到板上，**避免引号打架**）：
#     ssh k@<板子IP> 'bash -s' < tools/verify-board.sh
#
# ⚠️ 为什么用 `bash -s` + stdin：
#     ssh 的远程命令里凡是有引号、$、括号，都要过【三层】解析
#     （Git Bash → wsl bash -lc → 远程 shell），必炸。
#     走 stdin 就只剩一层，所见即所得。

export PATH=/usr/sbin:/sbin:$PATH      # ⚠️ 非交互 SSH 的 PATH 里没有 /usr/sbin

hdr() { printf '\n\033[1m=== %s\033[0m\n' "$*"; }
kv()  { printf '  %-22s %s\n' "$1" "$2"; }

hdr "1. 身份与事实（B.2 第 1 步）"
kv "主机名"   "$(hostname)"
kv "发行版"   "$(. /etc/os-release; echo "$PRETTY_NAME")"
kv "内核"     "$(uname -r)"
kv "架构"     "$(uname -m)"
kv "model"    "$(tr -d '\0' < /proc/device-tree/model)"
kv "compatible" "$(tr '\0' ' ' < /proc/device-tree/compatible)"
kv "序列号"   "$(tr -d '\0' < /proc/device-tree/serial-number)"
kv "CPU"      "$(grep -c ^processor /proc/cpuinfo) 核 · $(grep -m1 'CPU part' /proc/cpuinfo | awk '{print $NF}')"
kv "glibc"    "$(ldd --version | head -1)"

hdr "2. 资源"
free -h | sed 's/^/  /'
echo
lsblk | sed 's/^/  /'
echo
df -h / /boot 2>/dev/null | sed 's/^/  /'

hdr "3. 启动耗时（⭐ 喂给"配网超时"那个设计）"
systemd-analyze 2>/dev/null | sed 's/^/  /'

hdr "4. 网络"
kv "IP"     "$(ip -4 -o a show wlan0 2>/dev/null | awk '{print $4}')"
kv "网关"   "$(ip route | awk '/^default/{print $3; exit}')"
kv "SSID"   "$(iw dev wlan0 link 2>/dev/null | awk -F: '/SSID/{gsub(/^ /,"",$2); print $2}')"
kv "频段"   "$(iw dev wlan0 link 2>/dev/null | awk '/freq/{print $2" MHz"}')"
kv "信号"   "$(iw dev wlan0 link 2>/dev/null | awk '/signal/{print $2" "$3}')"
kv "管理方式" "$(systemctl is-active NetworkManager 2>/dev/null || echo -n '')$(systemctl is-active systemd-networkd 2>/dev/null) $(systemctl is-active wpa_supplicant 2>/dev/null)"

hdr "5. ⭐ 无线能力（AP 那件事）"
iw list 2>/dev/null | grep -A 9 'Supported interface modes' | sed 's/^/  /'
echo "  -- 并发组合 --"
iw list 2>/dev/null | grep -A 4 'valid interface combinations' | sed 's/^/  /'
echo "  -- 频段 --"
iw list 2>/dev/null | grep -E '^\s*Band [0-9]' | sed 's/^/  /'

hdr "6. 总线与设备"
echo "  -- I2C 总线 --"
i2cdetect -l 2>/dev/null | sed 's/^/    /' || ls /sys/bus/i2c/devices/ | sed 's/^/    /'
echo "  -- I2C 上挂了什么 --"
for d in /sys/bus/i2c/devices/*; do
    n=$(cat "$d/name" 2>/dev/null); [ -n "$n" ] && printf '    %-10s %s\n' "$(basename "$d")" "$n"
done
echo "  -- 设备节点 --"
ls /dev/i2c* /dev/spidev* /dev/ttyS* /dev/gpiochip* /dev/video* /dev/media* 2>/dev/null | tr '\n' ' ' | sed 's/^/    /'; echo
echo "  -- 加速器 --"
ls /dev/ 2>/dev/null | grep -iE 'rga|mpp|npu|dri|dma_heap' | tr '\n' ' ' | sed 's/^/    /'; echo
echo "  -- IIO 传感器 --"
for d in /sys/bus/iio/devices/iio:device*; do
    [ -e "$d" ] && printf '    %s -> %s\n' "$(basename "$d")" "$(cat "$d/name" 2>/dev/null)"
done

hdr "7. 服务（重启后还在的才算数）"
systemctl list-units --type=service --state=running --no-legend 2>/dev/null | awk '{print "  " $1}' | head -20
echo "  -- 监听端口 --"
ss -tulpn 2>/dev/null | tail -n +2 | sed 's/^/  /'

hdr "8. ssh 与首启"
kv "sshd"      "$(systemctl is-enabled ssh 2>/dev/null)/$(systemctl is-active ssh 2>/dev/null)"
# ⚠️ /root 是 700 —— 以普通用户读它只会得到"不存在"，那是【假象】，不是结论。
#    所以这里走 sudo，读不到就明说读不到。
R() { sudo -n cat "$1" 2>/dev/null; }
if sudo -n true 2>/dev/null; then
    kv "首启标记"  "$([ -n "$(sudo -n ls /root/.not_logged_in_yet 2>/dev/null)" ] && echo '还在（预置没跑完）' || echo '已消除（预置跑过了）')"
    kv "provisioned" "$(R /root/.provisioned || echo '（没这个文件）')"
else
    kv "首启标记"  "⚠️ 读不到 —— 当前用户没有免密 sudo，/root 是 700，看不见不等于没有"
fi

hdr "完"
echo "  ⚠️ 提醒：'重启后仍然成立' 这一条，本脚本测不了 —— 要真的重启一次才算数（见架构文档第五节判据）"
