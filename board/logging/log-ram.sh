#!/bin/sh
# log-ram.sh —— 给 `/var/log.hdd` **盖一层 tmpfs**（「日志不许偷偷写 SD」，`log.sd = off`）
#
#   log-ram.sh up     盖上（幂等）
#   log-ram.sh down   揭开
#
# ── 为什么要有这个脚本，而不是让 unit 直接调 `mount` ────────────────
#   ⚠️ `make-scenario.sh` 有一条判据：**每个服务的 ExecStart 指向的文件必须真的进了包**
#      （防"选了服务却没选它的文件"那种组合漏）。
#   🧪 我第一版 unit 里写 `ExecStart=/bin/mount …` ⇒ **构建期就炸**（`/bin/mount` 是基镜像的，
#      不在我们包里）—— 那条判据是对的：**我们不该把系统工具当成"我们的东西"**。
#      ⇒ 套上我们自己的脚本（和 `audio-mixer.sh` / `usb-gadget.sh` 一个路子）✓
#
# ⚠️ 幂等：已经盖着 tmpfs 就什么都不做（OTA 会重复跑）✓
# ⚠️ `/var/log.hdd` 不在（Armbian 的 ramlog 没跑/换平台）⇒ **什么都不做并说明**，
#    ⛔ 不报错、也不去建它（那个目录是别人的责任）
set -u
D=/var/log.hdd
case "${1:-up}" in
    up)
        if [ ! -d "$D" ]; then
            echo "$D 不在（Armbian ramlog 没跑？）—— 不动它" >&2
            exit 0
        fi
        if [ "$(findmnt -no FSTYPE "$D" 2>/dev/null || true)" = tmpfs ]; then
            echo "$D 已经是 tmpfs（幂等，不重复挂）"
            exit 0
        fi
        # ⚠️ 盖在**已有挂载**上面是允许的（Armbian 那个 bind 会被这层遮住）✓
        mount -t tmpfs -o mode=0755,size=16M tmpfs "$D" \
            && echo "$D 盖上 tmpfs —— 往它写 = 写内存（不再动 SD）"
        ;;
    down)
        umount -l "$D" 2>/dev/null || true
        echo "$D 揭开了"
        ;;
    *)
        echo "用法：$0 up|down" >&2
        exit 2
        ;;
esac
