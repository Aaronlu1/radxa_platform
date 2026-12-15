#!/bin/bash
# ⭐ 把**这块板的 SSH 主机密钥**放回（[D-048] ②）—— 跑在 `armbian-firstrun` **之后**
#
# ── 为什么需要它 ⚠️⚠️ ────────────────────────────────────────────
#   🧪 2026-15 量到的：**首启那一步（armbian-firstrun）会在卡上重新生成主机密钥** ✗
#     （把**镜像里那份**与**卡上跑起来之后那份**对指纹 ⇒ **不一样** ✓ 坐实；
#      注释字段分别写着 `root@7537e8a5b975`（= **构建容器** ✗）与 `root@radxa-zero3`（= **板子自己** ✓）
#      ⇒ 一个是在构建容器里生成的、一个是在卡上生成的 ✓）
#   ⚠️ 后果：组卡时生成的"**这张镜像专属**"那把会被顶掉 ⇒
#     **同一张 `.img` 反复烧就换了钥匙** ✗ ⇒ 客户端每次都分不清"重烧"还是"被冒充" ✗
#     ⇒ 这个保护**退化成噪音**（还会训练人忽略警告 ✗）
#
# ── 它做什么 ─────────────────────────────────────────────────────
#   把 `/usr/local/share/board-ssh-host-keys/` 里那份（**组卡时生成**、随镜像来的 ✓）放回 `/etc/ssh/` ✓，
#   然后重启 ssh 让新密钥生效 ✓（⛔ 不需要、也不去改 sshd 配置 ✗）
#
# ⚠️ 只做 **ed25519** —— 因为那是客户端**优先协商**的那一种 ✓
#    （🧪 实测：我们连上去拿到的就是 ed25519 ✓；ecdsa/rsa 那两把换不换不影响这件事 ✓）
# ⛔ **取不到那份待用的就什么都不做**（⛔ 不在这里现编一把 ✗）：那样至少行为可预期、
#    而且"没生效"是**看得见**的（日志里有话说 ✓）。
set -u
SRC=/usr/local/share/board-ssh-host-keys
DST=/etc/ssh
t=ed25519

if [ ! -f "$SRC/ssh_host_${t}_key" ]; then
    echo "⚠️ 没有 $SRC/ssh_host_${t}_key（这份待用的是组卡时放的）⇒ 什么都不做（⛔ 不现编 ✓）"
    exit 0
fi

install -m 600 "$SRC/ssh_host_${t}_key"     "$DST/ssh_host_${t}_key"
install -m 644 "$SRC/ssh_host_${t}_key.pub" "$DST/ssh_host_${t}_key.pub"

echo "✅ 主机密钥（$t）已放回：$(ssh-keygen -lf "$DST/ssh_host_${t}_key.pub" 2>/dev/null)"
systemctl restart ssh 2>/dev/null || systemctl restart sshd 2>/dev/null || true
echo "    ssh 重启了（$(systemctl is-active ssh 2>/dev/null || echo 未知)）"
