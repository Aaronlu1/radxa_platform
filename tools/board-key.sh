#!/bin/sh
# ⭐ 把「**这块板子的** SSH 主机密钥」推上去（[D-048] ② —— **钥匙绑机器，不绑镜像**）
#
# ── 为什么是"推"，不是"镜像里带" ────────────────────────────────
#   🧪 走过一版"每张镜像一把" ⇒ ⚠️ **每次 `make image` 就换一把** ✗
#      ⇒ 客户端老要清 `known_hosts` ✗，而安全上**一点没多** ✓
#      （主机密钥的用途是**标识这块板子** ⇒ 就该绑机器 ✓，⛔ 不该绑构建产物 ✗）
#
# ── 用法 ────────────────────────────────────────────────────────
#   sh tools/board-key.sh <板子IP> [用户名]
#
#   ⭐ 私钥存在 `cache/board-ssh/`（**凭据区** ✓ `.gitignore` 里 ✓ 不进版本库 ✓）；
#      **第一次跑自动生成** ✓ ⇒ 以后**每烧一次卡跑一次，指纹不变** ✓✓
#
#   ⚠️ 要在**首启预置跑完之后**跑（那之前 ssh 可能还进不去 ✓）：
#      `ssh-keyscan -t ed25519 <板子> | ssh-keygen -lf -` 先看一眼它现在是谁 ✓
set -eu
IP="${1:-}"
U="${2:-k}"
[ -n "$IP" ] || { echo "用法：sh $0 <板子IP> [用户名]" >&2; exit 2; }
HERE="$(cd "$(dirname "$0")/.." && pwd)"
KEYDIR="$HERE/cache/board-ssh"
KEY="$KEYDIR/ssh_host_ed25519_key"

mkdir -p "$KEYDIR"
chmod 700 "$KEYDIR"
if [ ! -f "$KEY" ]; then
    echo "==> cache/board-ssh/ 里还没有钥匙 ⇒ **现生成一把【这块板专属】的** ✓（以后不再变 ✓）"
    ssh-keygen -q -t ed25519 -N '' -C 'board@radxa_platform' -f "$KEY"
fi
printf '    这块板的指纹：%s\n' "$(ssh-keygen -lf "$KEY.pub" | awk '{print $2}')"

echo "==> 送上去（⛔ 私钥只走这一趟 ssh ✓）"
scp -q -o BatchMode=yes "$KEY"     "$U@$IP:/tmp/ssh_host_ed25519_key"
scp -q -o BatchMode=yes "$KEY.pub" "$U@$IP:/tmp/ssh_host_ed25519_key.pub"

ssh -o BatchMode=yes "$U@$IP" "bash -s" <<'REMOTE'
set -e
sudo install -m 600 /tmp/ssh_host_ed25519_key     /etc/ssh/ssh_host_ed25519_key
sudo install -m 644 /tmp/ssh_host_ed25519_key.pub /etc/ssh/ssh_host_ed25519_key.pub
sudo rm -f /tmp/ssh_host_ed25519_key /tmp/ssh_host_ed25519_key.pub
sudo systemctl restart ssh 2>/dev/null || sudo systemctl restart sshd
printf '    板上现在是：'
ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
REMOTE

echo "==> 完"
echo "    ⭐ 客户端那边若抱怨「密钥变了」，**这次清一次** known_hosts 就行 ✓"
echo "       （以后再烧同一块板，指纹**不会变**了 ✓✓）"
