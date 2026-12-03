#!/bin/sh
# 编译 tofd（带 ST 的 ULD）→ 装成常驻服务 → 让它往 /run/tof.txt 写
#
# 用法：  sh board/tof/deploy.sh <板子IP> [用户名]
#
# ⚠️ 源码策略同 build.sh：ST 的 ULD 和那 552 KB 固件【不从我们仓库 vendor】，
#    编译时从本地参考仓（~/microduck/tof/vendor/）取。

set -eu

IP="${1:-}"
USER="${2:-k}"
REF="${REF:-$HOME/microduck/tof/vendor}"
HERE="$(cd "$(dirname "$0")" && pwd)"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }
[ -d "$REF/vl53l5cx" ] || { echo "❌ 缺 $REF/vl53l5cx（参考仓不在？）" >&2; exit 2; }

# ⭐ **这台机器特有**的值（总线 / 地址 / 频率 / 输出路径）从 machine.conf 读 ——
#    它是"这台机器有什么"的**唯一一份说法**（和 deploy-robotd.sh 一个做法）。
#    ⚠️ 读不到就明确退出：**宁可不出，也别装一个"不知道挂在哪"的守护**。
TOFD_ENVS="$(grep '^tofd|' "$HERE/../machine.conf" 2>/dev/null | awk -F'|' '{print $5}')"
[ -n "$TOFD_ENVS" ] || { echo "❌ 从 board/machine.conf 里读不到 tofd 的环境变量列" >&2; exit 2; }
echo "    （机器清单说它的值是：$TOFD_ENVS）"

echo "==> 1/3  收集源码"
cp "$REF/platform.c" "$STAGE/"
for f in vl53l5cx_api.c vl53l5cx_api.h vl53l5cx_buffers.h platform.h shim.c; do
    cp "$REF/vl53l5cx/$f" "$STAGE/"
done
cp "$HERE/tofd.c"     "$STAGE/"
cp "$HERE/demo.c"     "$STAGE/"
echo "    $(ls "$STAGE" | tr '\n' ' ')"

echo
echo "==> 2/3  送上去并在板上编译"
ssh -o BatchMode=yes "$USER@$IP" "rm -rf /tmp/tofbuild && mkdir -p /tmp/tofbuild"
scp -q -o BatchMode=yes "$STAGE"/* "$USER@$IP:/tmp/tofbuild/"
scp -q -o BatchMode=yes "$HERE/tofd.service" "$USER@$IP:/tmp/tofd.service"
scp -q -o BatchMode=yes "$HERE/../udev/99-i2c-group.rules" "$USER@$IP:/tmp/99-i2c-group.rules"

ssh -o BatchMode=yes "$USER@$IP" "bash -s" <<REMOTE
set -e
cd /tmp/tofbuild
CFLAGS="-O2 -I. -DTOF_PLATFORM=VL53L5CX_Platform"
gcc \$CFLAGS vl53l5cx_api.c platform.c shim.c tofd.c -o tofd
gcc \$CFLAGS vl53l5cx_api.c platform.c shim.c demo.c -o vl53l5cx-demo
ls -la tofd vl53l5cx-demo | sed 's/^/    /'

echo
echo "    --- 装 ---"
sudo install -m 755 tofd /usr/local/sbin/tofd
sudo install -m 755 vl53l5cx-demo /usr/local/bin/vl53l5cx-demo

# 专用用户（进 i2c 组，够读 /dev/i2c-*）
if ! id tofd >/dev/null 2>&1; then
    sudo useradd --system --no-create-home --shell /usr/sbin/nologin tofd
fi
sudo usermod -aG i2c tofd

sudo install -m 644 /tmp/tofd.service /etc/systemd/system/tofd.service

# ⭐ **给 /dev/i2c-* 补一条 udev 规则**（属组 i2c、0660）——
#    ⚠️ 这套镜像上它的默认权限是 **0600 root:root** ✗ → 以 `tofd` 用户**打不开** ✗，
#       而症状是"服务 active 但每轮写一行 error"（页面还显示着上一个冻住的帧）✗✗。
sudo install -m 644 /tmp/99-i2c-group.rules /etc/udev/rules.d/99-i2c-group.rules
sudo udevadm control --reload
sudo udevadm trigger --subsystem-match=i2c-dev
sleep 1
ls -l /dev/i2c-3 | sed 's/^/    /' 

# ⭐ **机器特有的值走 drop-in**（总线 / 地址 / 频率 / 输出路径）——
#    这样 unit 保持可移植，机器事实只有 board/machine.conf 一处。
#
# ⚠️⚠️ **两种形状对引号的要求正好相反**（🧪 两次都栽过）：
#   · **多变量**（A=1 B=2）→ 必须【逐条】加引号；写成 Environment="A=1 B=2" 会被当成
#     **一个**赋值 → A 的值变成 "1 B=2" ✗。🧪 2026-12-02 在 tofd 上实测栽过（4 个变量被并成一个）
#   · **单变量但值里有空格**（IDS=20 21 22）→ 必须**整条**只加一对引号；写成
#     "IDS=20" "21" "22" → systemd **只认第一个**，其余当垃圾丢掉 ✗（2026-12-03 在真卡上抓到）
# ⭐ 一条规则同时满足两种：**含 = 的词开始一条新赋值；不含 = 的是上一条值的延续。**
# ⛔⛔ **这个 heredoc 是 `<<REMOTE`（不加引号），本地会先展开它** —— 两条纪律：
#     ① **不许出现反引号**（会被当真命令执行 ✗，🧪 刚栽过：报一串 A: not found）
#     ② **远程求值的变量必须写 `\$`**（`\$_kv` / `\$_o`），**本地求值的不要写**（`$TOFD_ENVS`）
# ⛔ 也别写成 `printf "$(printf … | sed '…')"` —— dash 解析不了（🧪 `Unterminated quoted string`）
if [ -n "$TOFD_ENVS" ] && [ "$TOFD_ENVS" != "-" ]; then
    sudo install -d -m 755 /etc/systemd/system/tofd.service.d
    {
        echo '[Service]'
        printf 'Environment='
        _o=''
        for _kv in $TOFD_ENVS; do
            case "\$_kv" in
                *=*) [ -n "\$_o" ] && printf '"%s" ' "\$_o"; _o="\$_kv" ;;
                *)   _o="\$_o \$_kv" ;;
            esac
        done
        [ -n "\$_o" ] && printf '"%s" ' "\$_o"
        echo
    } | sudo tee /etc/systemd/system/tofd.service.d/10-machine.conf >/dev/null
# ⚠️ **迁移**：老卡上那份叫 machine.conf（没序号）→ 不删的话它和 10- 会**同时生效**（脏）
sudo rm -f /etc/systemd/system/tofd.service.d/machine.conf
    echo "    drop-in: \$TOFD_ENVS"
fi
sudo systemctl daemon-reload
sudo systemctl enable tofd >/dev/null 2>&1
sudo systemctl restart tofd
sleep 12      # ⚠️ 灌固件要几秒，给它时间

echo
echo "    --- 状态 ---"
printf '    enabled: %s   active: %s\n' "$(systemctl is-enabled tofd 2>&1)" "$(systemctl is-active tofd 2>&1)"
echo "    --- /run/tofd/ ---"
ls -la /run/tofd/ 2>&1 | sed 's/^/    /'
echo "    --- frame.txt 的字段汇总（前 120 字符）---"
sudo head -c 120 /run/tofd/frame.txt 2>/dev/null | sed 's/^/    /' || echo "    ⚠️ 还没写出来"
echo
echo "    --- ⭐ webd 那个用户读得到吗（它要读这个文件画热图）---"
sudo -u webd head -c 40 /run/tofd/frame.txt >/dev/null 2>&1 \
  && echo "    ✅ webd 能读" || echo "    ⚠️ webd 读不到（权限）"
echo
echo "    --- tofd 日志 ---"
sudo journalctl -u tofd -n 8 --no-pager 2>/dev/null | sed 's/^/    /'
REMOTE

echo
echo "==> 3/4  ⭐ 把编好的二进制取回宿主机"
# ⚠️ 为什么必须取回来：镜像在【宿主机】上做（losetup + mount），
#    而 tofd 只能在【板上】编（要 ST 的 ULD + 板上的 gcc）。
#    取回 cache/prebuilt/，make-image.sh 会把它们装进镜像。
DEST="$(cd "$HERE/../.." && pwd)/cache/prebuilt"
mkdir -p "$DEST"
for b in tofd vl53l5cx-demo; do
    src="/usr/local/sbin/$b"; [ "$b" = "vl53l5cx-demo" ] && src="/usr/local/bin/$b"
    scp -q -o BatchMode=yes "$USER@$IP:$src" "$DEST/" \
      && printf '    ✅ %s → cache/prebuilt/\n' "$b" \
      || printf '    ❌ %s 取回失败\n' "$b"
done
ls -la "$DEST"/tofd "$DEST"/vl53l5cx-demo 2>/dev/null | awk '{printf "       %-20s %s 字节\n", $9, $5}'

echo
echo "==> 4/4  完"
echo "    ⭐ webd 读 /run/tofd/frame.txt 画热图（它不碰硬件，只读文件）。"
