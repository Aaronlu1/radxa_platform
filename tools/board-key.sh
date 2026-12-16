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
    # ⭐ 注释字段 = **这台机器的名字**（`board/machine.conf` 的 `machine.name` · [D-049]）——
    #    ⛔ 不再写死 `radxa_platform`（消费者那儿钥匙会写着别人的名字）
    #    ⚠️ 它**只在"这次生成"时生效** —— 已经生成的那把不会跟着变（要换就删掉 `cache/board-ssh/` 重新生成 ✓）
    KEYCOMMENT="${MACHINE_NAME:-$(sed -n 's/^machine\.name *= *//p' "$HERE/board/machine.conf" 2>/dev/null | head -1)}"
    [ -n "$KEYCOMMENT" ] || KEYCOMMENT=board@radxa_platform
    ssh-keygen -q -t ed25519 -N '' -C "$KEYCOMMENT" -f "$KEY"
fi
printf '    这块板的指纹：%s\n' "$(ssh-keygen -lf "$KEY.pub" | awk '{print $2}')"

# ⭐⭐ 上推之前**先自证这对钥匙配得上**（⚠️ 这道检查是拿"失联"换来的）：
#    sshd 若因为"私钥/.pub 配不上"而起不来 ⇒ **这块板子在远端 ⇒ 没有任何通道能进去了** ✗
#    （要人到机器旁边才救得回来 —— 所以这道自证必须在上推【之前】做 ✓）
PUB="$(ssh-keygen -y -f "$KEY" 2>/dev/null | awk '{print $1, $2}')" \
    || { echo "❌ 读不出私钥（$KEY）⇒ ⛔ 不推" >&2; exit 1; }
GEN="$(awk '{print $1, $2}' "$KEY.pub")"
[ "$PUB" = "$GEN" ] \
    || { echo "❌ 私钥和 $KEY.pub 配不上 ⇒ ⛔ 不推（推上去 sshd 起不来 = 这块板子失联 ✗）" >&2; exit 1; }
echo "    自证过：私钥 ↔ .pub 配得上 ✓（推上去 ssh 起得来的前提 ✓）"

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
