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

ssh -o BatchMode=yes "$USER@$IP" "bash -s" <<'REMOTE'
set -e
cd /tmp/tofbuild
CFLAGS="-O2 -I. -DTOF_PLATFORM=VL53L5CX_Platform"
gcc $CFLAGS vl53l5cx_api.c platform.c shim.c tofd.c -o tofd
gcc $CFLAGS vl53l5cx_api.c platform.c shim.c demo.c -o vl53l5cx-demo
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
