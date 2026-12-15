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

# ── ⭐⭐ 先**等首启那一步做完**（[D-048] ② 的第二次修正）──────────────
#   🧪 2026-15 实测：`After=armbian-firstrun.service` **没保住顺序** ✗
#      —— 证据是 PID：**我们的脚本 1437 < firstrun 1438** ✓ ⇒ 我们跑在它**前面** ✗，
#         于是我们放好的那把**又被 firstrun 顶掉** ✗（journal 里它自己还写着"已放回 ✓" 呢）
#      ⇒ 为什么没用：firstrun 是**由它自己的触发者**拉起的（那个 marker / Armbian 的机制 ✓），
#        **不在我们这条事务里** ✗ ⇒ `After=` 只管"**同一事务内**排后面"，跨事务**没有约束力** ✓
#        （🔁 这是一条通用教训：**排序字段不是"保证在它之后"，只是"同批的话排后面"** ✓）
#   ⭐ 所以改成**等事实**：`/etc/.not_logged_in_yet` 这个 marker 是 firstrun **做完才删**的 ✓
#      ⇒ 它不在了 ⇒ firstrun 已经做完 ⇒ 我们再放 ✓（**与事务无关** ✓）
#   ⚠️ 有**超时兜底**（默认 300 秒）⇒ 万一 marker 一直不消失也**不会卡死** ✓
#      （只是会"放早了 ✗"—— 所以那时**留一句话说清** ✓，⛔ 不假装成功 ✓）
MARKER=/etc/.not_logged_in_yet
WAIT_MAX="${HOSTKEYS_WAIT_MAX:-300}"
waited=0
while [ -e "$MARKER" ] && [ "$waited" -lt "$WAIT_MAX" ]; do
    sleep 2
    waited=$((waited + 2))
done
if [ -e "$MARKER" ]; then
    echo "⚠️ 等了 ${WAIT_MAX} 秒，首启的 marker 还在（$MARKER）⇒ 首启可能还没做完 —— 现在放**可能被顶掉** ✗"
else
    echo "    首启那一步做完了（marker 已消失 · 等了 ${waited} 秒 ✓）"
fi

if [ ! -f "$SRC/ssh_host_${t}_key" ]; then
    echo "⚠️ 没有 $SRC/ssh_host_${t}_key（这份待用的是组卡时放的）⇒ 什么都不做（⛔ 不现编 ✓）"
    exit 0
fi

install -m 600 "$SRC/ssh_host_${t}_key"     "$DST/ssh_host_${t}_key"
install -m 644 "$SRC/ssh_host_${t}_key.pub" "$DST/ssh_host_${t}_key.pub"

echo "✅ 主机密钥（$t）已放回：$(ssh-keygen -lf "$DST/ssh_host_${t}_key.pub" 2>/dev/null)"
systemctl restart ssh 2>/dev/null || systemctl restart sshd 2>/dev/null || true
echo "    ssh 重启了（$(systemctl is-active ssh 2>/dev/null || echo 未知)）"
