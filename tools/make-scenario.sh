#!/bin/sh
# tools/make-scenario.sh —— 从一个场景定义打一个**场景包**
#
# 用法：  sh tools/make-scenario.sh <场景名> [输出目录]
#         sh tools/make-scenario.sh --list
#
# ── 为什么是"包"，不是"又一张 2.2 GB 镜像" ──────────────────────────
#   要"多个 demo"是对的，但**每换个 demo 就重烧 2.2 GB** 正是麻烦的来源。
#   拆成两层：
#     **基础镜像**（内核 / 设备树 / 根文件系统 / 驱动 / 免密 sudo / i2c-tools）—— 很少变
#     **场景包**（我们自己的那层：二进制 + .ko + unit + drop-in + 脚本）—— 常变，几 MB
#   ⭐ 同一份场景定义，两种用法：
#     · 盖上刚烧好的基础镜像 → 这张卡就是这个 demo（`make image S=<名字>`，待做）
#     · 推到一台已经在跑的板子上 → ⭐ **这就是 OTA 的载荷**（applier 待做）
#
# ── 包长什么样：**一棵要盖到根目录上的树** ──────────────────────────
#   ⭐ 刻意**不做**"每个文件一张映射表" —— **包里的路径就是板上的路径**。
#      于是"应用一个场景" = `tar -xzf 包 -C /`：一句话、没有解析、没有歧义；
#      而 `tar -tzf` 天然就是"这个场景动了哪些文件"的清单（⭐ OTA 回滚要用它）。
#
#   SCENARIO                                  元数据（名字 / 版本 / commit / 目标内核）
#   …/<svc>.service.d/10-machine.conf         机器事实（来自 machine.conf）
#   …/<svc>.service.d/20-scenario.conf        ⭐ **本场景的覆盖**（`env.<服务>`）—— 盖住 10-
#   SHA256SUMS                                包里每个文件的校验
#   usr/local/bin/… · usr/local/sbin/…        二进制与脚本
#   etc/systemd/system/<svc>.service
#   etc/systemd/system/<svc>.service.d/machine.conf          机器特有的值（drop-in）
#   etc/systemd/system/multi-user.target.wants/<svc>.service ← enable（软链）
#   etc/modules-load.d/board.conf
#   lib/modules/<内核版本>/updates/*.ko
#   etc/sysusers.d/70-board.conf · etc/udev/rules.d/*.rules
#
# ── 判据（本脚本自己查，错了**构建期就炸**）────────────────────────
#   ① 场景里每个服务名 **必须在 machine.conf 里**（不在 → 报错，**不去猜**）
#   ② 每个声明的二进制 / 内核模块 **必须在 cache/prebuilt/ 里**
#   ③ ⭐ **每个选中服务的 `ExecStart` 指向的文件，必须真的进了包** ——
#      防的是"选了 `audio-mixer` 却没选带脚本的 `audiod`"这类**组合漏**
#      （🧪 2026-12-01 那个"镜像里漏了 robotd"是同一个形状：
#        编译是好的、不报错，烧出来才少东西）
#
# ⭐ **可复现**：包的时间戳取 **commit 日期**，不是构建时的钟 ——
#    于是"同一个 commit 打两次"得到**逐字节一样**的包（sha256 也一样）。
#    OTA 要靠这个：**同一个版本必须是同一份东西**。

set -eu

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
SCEN_DIR="$ROOT/board/scenarios"
MACHINE="$ROOT/board/machine.conf"
PREBUILT="$ROOT/cache/prebuilt"
# ⚠️ 引号那条规则**只定义一处**（被踩过两次），见那个文件
. "$ROOT/tools/dropin-env.sh"

# ── 列出现有场景 ─────────────────────────────────────────────────
list_scenarios() {
    echo "现有场景（$SCEN_DIR/）："
    for f in "$SCEN_DIR"/*.conf; do
        [ -e "$f" ] || continue
        n="$(basename "$f" .conf)"
        d="$(sed -n 's/^desc *= *//p' "$f" | head -1)"
        printf '  %-12s %s\n' "$n" "$d"
    done
}

if [ "${1:-}" = "--list" ] || [ "${1:-}" = "-l" ]; then list_scenarios; exit 0; fi

# ⭐ `--json`（或 make 传的 `JSON=1`）：**stdout 只留一个 JSON 对象**（见文件尾）
JSON="${JSON:-}"
if [ "${1:-}" = "--json" ]; then JSON=1; shift; fi
if [ -n "$JSON" ]; then
    # ⭐ 先把现在的 stdout 存到 **fd3**，再把 stdout 指到 stderr
    #    ⇒ 下面所有 echo 都自动进 stderr（不用一句句改），JSON 走 fd3 = 真 stdout ✓
    exec 3>&1 1>&2
fi

NAME="${1:-}"
OUTDIR="${2:-$ROOT/cache/scenarios}"
if [ -z "$NAME" ]; then
    echo "用法：sh $0 <场景名> [输出目录]" >&2
    echo >&2
    list_scenarios >&2
    exit 2
fi

# 名字 → board/scenarios/<名字>.conf；也可以直接给一个**路径**（临时场景用得上）
case "$NAME" in
    */*|*.conf) CONF="$NAME"; NAME="$(basename "$NAME" .conf)" ;;
    *)          CONF="$SCEN_DIR/$NAME.conf" ;;
esac
[ -f "$CONF" ] || { echo "❌ 没有场景 $NAME（$CONF）" >&2; echo >&2; list_scenarios >&2; exit 2; }
[ -f "$MACHINE" ] || { echo "❌ 缺 $MACHINE" >&2; exit 2; }

scen_get()  { sed -n "s/^$1 *= *//p" "$CONF" | head -1; }
mach_get()  { sed -n "s/^$1 *= *//p" "$MACHINE" | head -1; }
# 服务行 = 含 `|` 的行（`kernel.version = …` 那种事实行不算）
machine_lines() { grep '|' "$MACHINE" | grep -vE '^[[:space:]]*#'; }
svc_row()   { machine_lines | awk -F'|' -v n="$1" '$1==n {print; exit}'; }

# ⭐ 写一份 drop-in，并**立刻拿【真的 systemd 解析器】核**（规则见 tools/dropin-env.sh 开头）。
#    "什么算合法"是 systemd 说了算；我们自己照抄规则 = 照抄自己的误解。
write_dropin() { # $1=目标文件  $2=来源说明（写进文件头）  $3=环境变量串
    { echo "# 生成自 $2"
      echo "[Service]"
      dropin_environment "$3"
    } > "$1"
    if command -v systemd-analyze >/dev/null 2>&1; then
        _b="$(systemd-analyze verify "$1" 2>&1 \
              | grep -i 'Invalid environment assignment' || true)"
        if [ -n "$_b" ]; then
            echo "❌ $(basename "$1") 里有 systemd【不认】的赋值：" >&2
            printf '%s\n' "$_b" | sed 's/^/     /' >&2
            echo "     → 那几条会被**静默丢掉**（症状：比如舵机面板只剩 1 台）" >&2
            exit 1
        fi
    fi
}

DESC="$(scen_get desc)"
SERVICES="$(scen_get services)"
# ⭐ 「日志不许偷偷写 SD」那个服务是**机器事实**（`log.sd = off` ⇒ 要它）——
#    ⚠️ 所以**在这里自动加**，⛔ 不让每个场景的 `services` 都去写一遍
#    （那会让"换台机器不改场景"这条规矩破功：这条**不是**"这张卡干什么"）
if [ "$(mach_get log.sd)" = off ]; then
    SERVICES="$SERVICES radxa-log-ram"
fi
# ⭐ SSH 主机密钥那个单元也是**机器事实**（[D-048] ②）—— ⚠️ 同理**在这里自动加**，
#    ⛔ 不让每个场景的 `services` 都去写一遍 ✓（那会让"换台机器不改场景"这条规矩破功：
#      它**不是**"这张卡干什么"，而是"**每张卡的主机密钥都该是这张镜像专属的那把**" ✓）
#    ⚠️ 它**没有开关**（不像上面 `radxa-log-ram` 那样看 `log.sd`）：无条件加 ✓
#    🔁 为什么必须先有它：🧪 量到 **firstrun 会在卡上重新生成主机密钥** ✗ ⇒
#       组卡时生成的那把会被顶掉 ⇒ 同一张 .img 反复烧就换了钥匙 ✗（详见 board/hostkeys/）
SERVICES="$SERVICES hostkeys"
BINS="$(scen_get tools)"
LIBS="$(scen_get libs)"
# ⭐⭐ 场景写的是 **角色名**（`modules = audio head-imu`），
#    这里把它**展开成型号** —— `角色 → 型号` 的表在 machine.conf（`kernel.module.<角色>`）。
#    ⚠️ 为什么要这层：场景**不该知道型号**（型号属这台机器，见 board/README 〇）；
#       而"全都加载"也不行（最小卡会白带 .ko ✗ 低功耗）。
MODULES=""
for _role in $(scen_get kernel_modules); do
    _m="$(mach_get "kernel.module.$_role")"
    [ -n "$_m" ] || { echo "❌ 场景 $NAME 要模块角色「$_role」，但 machine.conf 里没有 kernel.module.$_role" >&2
                      echo "   → ⛔ 不去猜它是什么型号。要么改场景，要么在 machine.conf 里加一行映射。" >&2
                      exit 1; }
    # ⚠️ 别写成 `MODULES="$MODULES $_m"` —— 从空串起步会**留下一个前导空格**，
    #    于是元数据那行变成 `modules=,snd-…`（**第一个是空的**）。🧪 2026-12-04 抓到，
    #    ⚠️ 而且它**从做出场景包那天起就这样**（`6882703` 那张也有）—— 纯观感问题
    #    （applier 不看这行，它直接从包里找 `*.ko`），但看包的人会以为少了一个。
    MODULES="${MODULES:+$MODULES }$_m"
done
KVER="$(mach_get kernel.version)"
[ -n "$KVER" ] || { echo "❌ machine.conf 里没有 kernel.version" >&2; exit 2; }

# ⭐ 校验：`env.<服务>` 指的那个服务**必须在本场景的 `services` 里**。
#    ⚠️ 不查的话，写错一个名字（比如 `env.robotdd = …`）会**静默什么都不做** ——
#    而"覆盖没生效"是最难查的一类（你改了配置，行为没变，两边都没报错）。
#    （同 board/README 那条：**"没生效"和"没配"是两件事**。）
for _k in $(sed -n 's/^env\.\([A-Za-z0-9_-][A-Za-z0-9_-]*\) *=.*/\1/p' "$CONF"); do
    case " $SERVICES " in
        *" $_k "*) ;;
        *) echo "❌ 场景 $NAME 里有 env.$_k，但 services 里没有「$_k」" >&2
           echo "   → 覆盖只能给【这个场景装了】的服务写。" >&2
           echo "     照抄一份能用的：env.$_k = 键=值 键2=值2" >&2
           exit 1 ;;
    esac
done

VER="$(head -1 "$ROOT/VERSION" 2>/dev/null | tr -d '[:space:]')"
COMMIT="$(git -C "$ROOT" rev-parse --short HEAD 2>/dev/null || echo unknown)"
CDATE="$(git -C "$ROOT" log -1 --format=%cI 2>/dev/null || echo 1970-01-01T00:00:00+00:00)"
if [ -n "$(git -C "$ROOT" status --porcelain 2>/dev/null)" ]; then DIRTY=yes; else DIRTY=no; fi

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/usr/local/bin" "$STAGE/usr/local/sbin" \
         "$STAGE/etc/systemd/system" "$STAGE/etc/modules-load.d" \
         "$STAGE/etc/radxa-platform"

echo "==> 场景 $NAME · $DESC"
echo "    版本 $VER · commit $COMMIT（脏=$DIRTY）· 目标内核 $KVER"
echo

n_svc=0 n_file=0 n_mod=0

# ── 服务：unit / drop-in / enable / 脚本；并从 ExecStart 反推二进制 ──
echo "==> 服务"
for s in $SERVICES; do
    row="$(svc_row "$s")"
    if [ -z "$row" ]; then
        echo "❌ 场景 $NAME 里有服务「$s」，但 board/machine.conf 里没有它" >&2
        echo "   → ⛔ 不去猜它是什么。要么改场景，要么先在 machine.conf 里加一行。" >&2
        exit 1
    fi
    unit="$(printf '%s' "$row" | cut -d'|' -f2)"
    scripts="$(printf '%s' "$row" | cut -d'|' -f3)"
    ug="$(printf '%s' "$row" | cut -d'|' -f4)"
    envs="$(printf '%s' "$row" | cut -d'|' -f5)"
    src="$ROOT/$unit"
    [ -f "$src" ] || { echo "❌ $s：machine.conf 指的 unit 不存在：$unit" >&2; exit 1; }

    # ⚠️ 核一条**很容易对不上、又很难倒查**的：`machine.conf` 的「用户:组」、
    #    unit 里的 `User=`/`Group=`、`sysusers.d` 里的声明 —— **三处必须一致**。
    #    对不上的症状是"服务起不来"（运行期才显形，很难倒查）→ 这里**构建期就炸**。
    if [ "$ug" != "-" ]; then
        _u="${ug%%:*}"; _g="${ug##*:}"
        grep -q "^User=$_u$" "$src" || { echo "❌ $s：unit 里没有 User=$_u（machine.conf 说应该是它）" >&2; exit 1; }
        grep -q "^Group=$_g$" "$src" || { echo "❌ $s：unit 里没有 Group=$_g" >&2; exit 1; }
        grep -q "^u $_u " "$ROOT/board/sysusers.d/70-board.conf" || {
            echo "❌ $s：sysusers.d/70-board.conf 里没声明用户 $_u" >&2; exit 1; }
    fi

    install -D -m 644 "$src" "$STAGE/etc/systemd/system/$s.service"
    # enable = 在 wants 目录里放个软链（就是 systemctl enable 干的事）
    mkdir -p "$STAGE/etc/systemd/system/multi-user.target.wants"
    ln -sf "/etc/systemd/system/$s.service" \
           "$STAGE/etc/systemd/system/multi-user.target.wants/$s.service"

    _d="$STAGE/etc/systemd/system/$s.service.d"
    # ── ① 机器事实（machine.conf）→ `10-machine.conf` ──
    #    ⚠️ 名字里那个 `10-` 不是随手加的：systemd 的 drop-in **按文件名字典序叠加**，
    #       所以 `10-` 是"机器那一层"、`20-` 是"这个场景那一层"——
    #       ⭐ **进目录一眼就能看出谁盖谁**（见下面 ②）。
    if [ -n "$envs" ] && [ "$envs" != "-" ]; then
        mkdir -p "$_d"
        write_dropin "$_d/10-machine.conf" \
            "board/machine.conf（这台机器有什么的唯一说法）" "$envs"
        n_file=$((n_file + 1))
    fi
    # ── ② ⭐ **本场景的覆盖**（`board/scenarios/$NAME.conf` 里的 `env.<服务>`）→ `20-scenario.conf` ──
    #    为什么要有这一层：同一个服务在不同场景下**可能要不一样**
    #    （例：`full` 那张要 5 Hz 让页面跟得上；`servo-bus` 是台架卡、没人看页面，1 Hz 更省电）。
    #    ⚠️ 它能表达的**只有两类**：**参数** 和 **模式开关**。
    #       ⛔ **"换一台状态机"不是配置能干的** —— 那是**另一个 app**（判据见 board/README 三·六）。
    _ov="$(scen_get "env.$s")"
    if [ -n "$_ov" ]; then
        mkdir -p "$_d"
        write_dropin "$_d/20-scenario.conf" \
            "board/scenarios/$NAME.conf —— 本场景对 $s 的覆盖（盖住 10-machine.conf）" "$_ov"
        n_file=$((n_file + 1))
    fi

    # 模块自己的脚本（machine.conf 的「源:目标」对，逗号分隔）
    # ⚠️⚠️ **必须 `printf '%s\n'`（带换行），不能 `printf '%s'`** ——
    #    `while read` 在**没有换行符的最后一行**上会读到了却不执行循环体，
    #    于是**最后一个脚本被静默丢掉** ✗
    #    🧪 2026-12-03 真踩到：`audio-mixer.sh` 丢了 → 被下面那条 ExecStart 判据抓住。
    if [ -n "$scripts" ]; then
        printf '%s\n' "$scripts" | tr ',' '\n' | while IFS=: read -r s_src s_dst; do
            [ -n "$s_src" ] || continue
            [ -f "$ROOT/$s_src" ] || { echo "❌ $s：machine.conf 指的脚本不存在：$s_src" >&2; exit 1; }
            install -D -m 755 "$ROOT/$s_src" "$STAGE$s_dst"
        done
    fi

    # ⭐ 二进制**从 unit 的 ExecStart 反推** —— 不再维护第二份"谁用哪个二进制"的清单
    ex="$(sed -n 's/^ExecStart=//p' "$src" | head -1 | awk '{print $1}')"
    case "$ex" in
        /*)
            bn="$(basename "$ex")"
            if [ -f "$PREBUILT/$bn" ]; then
                install -m 755 "$PREBUILT/$bn" "$STAGE$ex"
                n_file=$((n_file + 1))
            fi
            ;;
    esac
    n_svc=$((n_svc + 1))
    printf '    %-16s unit%s%s\n' "$s" \
        "$([ -n "$scripts" ] && printf ' + 脚本' || true)" \
        "$([ -n "$envs" ] && [ "$envs" != "-" ] && printf ' + drop-in' || true)"
done

# ⭐ 判据 ③：每个选中服务的 ExecStart，必须真的在包里
echo
echo "==> 判据：每个 ExecStart 指向的文件都在包里吗"
for s in $SERVICES; do
    unit="$(svc_row "$s" | cut -d'|' -f2)"
    ex="$(sed -n 's/^ExecStart=//p' "$ROOT/$unit" | head -1 | awk '{print $1}')"
    case "$ex" in
        /*) if [ -e "$STAGE$ex" ]; then
                printf '    ✅ %-16s %s\n' "$s" "$ex"
            else
                echo "    ❌ $s 的 ExecStart 是 $ex，但包里没有这个文件" >&2
                echo "       → ⛔ 这张卡装上去会是「服务 active 但什么都不出来」。" >&2
                echo "       两个可能，按可能性排：" >&2
                echo "         ① 那条服务行的 scripts 字段**没解析全**" >&2
                echo "            （⚠️ 经典坑：printf 不带换行符 → tr 出的最后一行没换行 →" >&2
                echo "             「while read」会**丢掉最后一行**。🧪 2026-12-03 真踩到）" >&2
                echo "         ② 组合漏：这个服务的脚本由**另一条服务行**装着" >&2
                echo "            （比如 audio-mixer 的脚本在 audiod 那行）→ 两条要一起选" >&2
                exit 1
            fi ;;
        *) printf '    ⚠️ %-16s ExecStart 不是绝对路径（%s）—— 跳过\n' "$s" "$ex" ;;
    esac
done

# ── 额外二进制 ────────────────────────────────────────────────────
echo
echo "==> 额外二进制（cache/prebuilt/）"
for b in $BINS; do
    if [ ! -f "$PREBUILT/$b" ]; then
        echo "❌ 场景 $NAME 声明了二进制「$b」，但 $PREBUILT/$b 不存在" >&2
        echo "   → 先在板上/宿主机编出来，或从场景里去掉。" >&2
        exit 1
    fi
    install -m 755 "$PREBUILT/$b" "$STAGE/usr/local/bin/$b"
    n_file=$((n_file + 1))
    printf '    %-24s → /usr/local/bin/\n' "$b"
done

# ── 第三方运行库（`libs =`）→ /usr/lib/ ────────────────────────────
#
#   ⭐ **为什么单开这一类**：`tools=` 那条路**硬绑死** `/usr/local/bin` + `755`
#      （见它上面那行 `install -m 755 … "$STAGE/usr/local/bin/$b"`）——
#      一个 `.so` 走那条路**会装错地方** ✗（动态链接器只在 /usr/lib 那些地方找 ✓）
#   ⭐ 源头仍走 **`cache/prebuilt/`**（同 `tools=` 那条纪律 ✓：**声明的必须在 prebuilt 里**，
#      不存在就当场失败 ✓）—— ⛔ **不在这里编东西**（那是 `make build` 的活 ✓）
#   ⚠️⚠️ **文件名 ≠ 运行时找的那个名字**（🧪 2026-14 实测过）：
#      真文件叫 `librockchip_mpp.so.0`，而它的 **SONAME 是 `librockchip_mpp.so.1`**
#      （程序 `NEEDED` 要的也是 `.so.1` ✗）⇒ **只装 `.so.0` 的话运行时找不到** ✗
#      ⇒ 所以场景里要**明写出那条软链**（两个名字并列写在一格里 ✓）
#   ⭐ 写法（空格分隔多项 · 每项 `源文件名[=运行时要找的名字]` —— 照 `env.<服务>` 的 `K=V` 习惯 ✓）：
#        libs = librockchip_mpp.so.0=librockchip_mpp.so.1
echo
echo "==> 第三方运行库（cache/prebuilt/ → /usr/lib/）"
for l in $LIBS; do
    src="${l%%=*}"; link=""
    case "$l" in *=*) link="${l#*=}" ;; esac
    if [ ! -f "$PREBUILT/$src" ]; then
        echo "❌ 场景 $NAME 声明了运行库「$src」，但 $PREBUILT/$src 不存在" >&2
        echo "   → 先把编好的库放进 cache/prebuilt/（配方见 board/mpp/README.md），或从场景里去掉。" >&2
        exit 1
    fi
    # ⚠️ 用 `-D`（它会建好上级目录 ✓）：🧪 第一版没写 ⇒ 当场报
    #    `install: cannot create regular file '…/usr/lib/…': No such file or directory` ✗
    #    （`/usr/local/bin` 那条路之所以不用，是因为它在更早的步骤里已经被建好了 ✓）
    install -D -m 644 "$PREBUILT/$src" "$STAGE/usr/lib/$src"
    n_file=$((n_file + 1))
    if [ -n "$link" ]; then
        ln -sf "$src" "$STAGE/usr/lib/$link"
        printf '    %-28s → /usr/lib/ ＋软链 %s\n' "$src" "$link"
    else
        printf '    %-28s → /usr/lib/\n' "$src"
    fi
done

# ── 内核模块 ──────────────────────────────────────────────────────
echo
echo "==> 内核模块（→ /lib/modules/$KVER/updates/）"
if [ -n "$MODULES" ]; then
    mkdir -p "$STAGE/lib/modules/$KVER/updates"
    for m in $MODULES; do
        if [ ! -f "$PREBUILT/$m.ko" ]; then
            echo "❌ 场景 $NAME 声明了模块「$m」，但 $PREBUILT/$m.ko 不存在" >&2
            exit 1
        fi
        install -m 644 "$PREBUILT/$m.ko" "$STAGE/lib/modules/$KVER/updates/$m.ko"
        n_mod=$((n_mod + 1))
    done
    printf '%s\n' $MODULES > "$STAGE/etc/modules-load.d/board.conf"
    printf '    %s\n' "$MODULES"
else
    echo "    （这个场景一个内核模块都不要）"
fi

# ── 系统用户声明 + udev 规则（小，且和"有没有服务"无关，一律带上）──
install -D -m 644 "$ROOT/board/sysusers.d/70-board.conf" "$STAGE/etc/sysusers.d/70-board.conf"
for r in "$ROOT"/board/udev/*.rules; do
    [ -e "$r" ] || continue
    install -D -m 644 "$r" "$STAGE/etc/udev/rules.d/$(basename "$r")"
done

# ── ⭐ 关掉 rsyslog（`log.rsyslog = off`，见 board/machine.conf 里那段为什么）──
#    ⚠️ 做法是 **mask**：`<unit> -> /dev/null` 的软链住 `/etc/systemd/system/`，
#       于是它**永远起不来**（比 disable 更硬 —— disable 只挡"自动启动"，别人还能拉它）。
#    ⚠️ 两个都要 mask：`rsyslog.service` 与它 `Requires=` 的 `syslog.socket`
#       （光挡 service 的话，journald 的 `ForwardToSyslog` 往那个 socket 塞数据 →
#        socket 激活去拉一个被 mask 的服务 → **失败单元**、日志里多噪音）。
#    ⭐ 这两条路径在板子上**本来是空的**（unit 在 `/lib/systemd/system/`）⇒ 不覆盖任何东西。
if [ "$(mach_get log.rsyslog)" = off ]; then
    mkdir -p "$STAGE/etc/systemd/system"
    for u in rsyslog.service syslog.socket; do
        ln -sfn /dev/null "$STAGE/etc/systemd/system/$u"
    done
    echo "    rsyslog：**mask 掉**（log.rsyslog=off）—— 那份日志和 journald 重复，已无人读它"
else
    echo "    rsyslog：留着（log.rsyslog 不是 off）"
fi

# ── ⭐ 日志不许偷偷写 SD（`log.sd = off`，见 board/machine.conf 里那段为什么）──
#    ⭐⭐ **一个挂载点盖住两路**：Armbian 的 ramlog 会 rsync `/var/log` 过去，
#       logrotate 还有好几条 `olddir` 直接指到那儿 —— 把**那个目录**挂成 tmpfs，
#       不管谁写，写到的都是内存 ✓（⛔ 不用去逐个关那些服务/规则，也**关不动**：
#       `/etc/logrotate.d/` 和 Armbian 的脚本**都不在**场景包白名单里）
#    ⭐ `Before=local-fs.target` + `WantedBy=local-fs.target`：开机就把 mount 建起来，
#       于是后面跑的 `armbian-ramlog.service`（After=local-fs.target）写的是内存 ✓
#    ⚠️ 挂载点**必须已存在**（`/var/log.hdd` 是镜像里就有的目录 ✓）；⛔ 不建、不自作主张删文件
if [ "$(mach_get log.sd)" = off ]; then
    # 那个 tmpfs 覆盖层由**服务表那一行**（`radxa-log-ram`）+ 上面 SERVICES 自动加进来 ✓
    echo "    日志写 SD：**关掉**（log.sd=off）—— 装了 radxa-log-ram（给 /var/log.hdd 盖 tmpfs）"
    # ⭐ 再补一刀：把 Armbian ramlog 的"**往 SD 同步**"那两个入口清掉
    #    （`ExecStop` = 关机时同步、`ExecReload` = 被 logrotate 触发时同步）
    #    ⚠️ 光靠上面那层 tmpfs 也行（它就盖在目的地），但**关机顺序不由我们定**：
    #       万一 tmpfs 先被收掉再跑 ExecStop，就会**写回底层那个 bind**（= SD）✗
    #    ⇒ 所以这两条**直接清空**（drop-in 的路径在场景包白名单里 ✓，而且**得写它、只能这么改**）
    #    ⭐ 开机那一步（`armbian-ramlog start`：bind + 挂 zram + **从** SD 恢复日志）**留着** ——
    #       它是**读** SD（不算写），而且 `/var/log` 的 zram 就靠它 ✓
    mkdir -p "$STAGE/etc/systemd/system/armbian-ramlog.service.d"
    cat > "$STAGE/etc/systemd/system/armbian-ramlog.service.d/10-no-sd.conf" <<'DROPIN'
# ⭐ `log.sd = off`：**把"往 SD 同步"那两个入口清掉**（由 tools/make-scenario.sh 生成）
#   `ExecStop` = 关机时 rsync 回 /var/log.hdd；`ExecReload` = logrotate 之后同步一次
#   ⚠️ `ExecStart`（bind + 挂 zram + **从** SD 恢复）**留着** —— 那一步是读，不是写，
#      而且 `/var/log` 挂内存全靠它。
[Service]
ExecStop=
ExecReload=
DROPIN
else
    echo "    ⚠️ 日志写 SD：**开着**（log.sd=$(mach_get log.sd)）—— logrotate/ramlog 会往 /var/log.hdd 写"
fi

# ── 元数据 + 校验 ────────────────────────────────────────────────
{
    echo "# 场景包 —— 由 tools/make-scenario.sh 生成，别手改"
    echo "scenario=$NAME"
    echo "desc=$DESC"
    echo "version=$VER"
    echo "commit=$COMMIT"
    echo "commit_date=$CDATE"
    echo "dirty=$DIRTY"
    echo "kernel=$KVER"
    echo "services=$(printf '%s' "$SERVICES" | tr ' ' ',')"
    echo "modules=$(printf '%s' "$MODULES" | tr ' ' ',')"
} > "$STAGE/etc/radxa-platform/scenario"
# ⭐ 元数据和校验都放在 **`/etc/radxa-platform/`** —— 一个固定位置，
#    于是**镜像里**（`check-image.sh` 读）和**板上**（applier 读）都能找到它。

# ⚠️ 校验要**在写 SHA256SUMS 之前**算（不然会把自己也算进去）
( cd "$STAGE" && find . -type f ! -name SHA256SUMS | sort | sed 's|^\./||' \
    | xargs -r sha256sum > etc/radxa-platform/SHA256SUMS )

mkdir -p "$OUTDIR"
OUT="$OUTDIR/${NAME}-${VER}-${COMMIT}.tar.gz"
# ⚠️⚠️ **打包前必须把 stage 根目录的权限正过来**（`chmod 755`）——
#    `mktemp -d` 建出来是 **700**，而 `tar -C "$STAGE" .` 会把**根目录自己**也打成一个
#    `./` 条目。解开的时候（`tar -xzf … -C $MNT`）它会**把目的地的根目录改成 700** ✗✗
#
#    🧪 2026-12-03 真踩到：组出来的镜像 `/` 变成 `drwx------ root root`，
#       而**镜像级的检查全是 root 跑的，一个都没看出来**（root 不受影响）。
#       后果是致命的：**任何非 root 进程都没法遍历 `/`** —— robotd 以 `robotd` 用户跑，
#       连 `/dev/ttyS2` 都打不开 → 整个平台在这种卡上跑不起来。
#    ⭐ 教训："解一个包"这个动作**会碰到目的地的权限**，不是纯加文件。
chmod 755 "$STAGE"
# ⭐ **逐字节可复现**：排序 + 属主归零 + 时间戳取 **commit 日期**（不是构建时的钟），
#    而且 gzip 用 `-n`（不写文件名和时间）→ 同一个 commit 打两次，**sha256 一样**。
#    OTA 要靠这个：**同一个版本必须是同一份东西**（不然没法判断"板上是哪个版本"）。
MT="$(date -d "$CDATE" '+%Y-%m-%d %H:%M:%S' 2>/dev/null || echo '1970-01-01 00:00:00')"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="$MT" \
    -cf - -C "$STAGE" . | gzip -n > "$OUT"

sha256sum "$OUT" | sed 's| .*/| |' > "$OUT.sha256"

# ⭐ **OTA 清单**（`<场景>-latest.env`）—— 远端只要放这三样，板子就能自己更新：
#      <场景>-latest.env · <场景>-<版本>-<commit>.tar.gz · 上面那个 .sha256
#    🔁 就是 MCU 那套"固件包 + 版本文件"：板子读清单、比版本、下包、核哈希、应用。
#    ⚠️ 清单和包**同源** → 里面的 sha256 只防**传输损坏**，不防**恶意替换**。
#       要防那个，用 `radxa-ota --sha <从另一条路拿到的哈希>`（见 board/ota/radxa-ota.sh）。
LATEST="$OUTDIR/${NAME}-latest.env"
{
    echo "# 由 tools/make-scenario.sh 生成 —— OTA 的清单（板子照着它去下包）"
    echo "# ⚠️ 和包同源：sha256 只防传输损坏，不防恶意替换"
    echo "scenario=$NAME"
    echo "version=$VER"
    echo "commit=$COMMIT"
    echo "file=$(basename "$OUT")"
    echo "sha256=$(cut -d' ' -f1 "$OUT.sha256")"
} > "$LATEST"

echo
echo "==> 打好了"
printf '    %s\n' "$OUT"
awk -v b="$(wc -c < "$OUT")" -v s="$n_svc" -v m="$n_mod" \
    -v f="$(find "$STAGE" -type f | wc -l)" \
    'BEGIN { printf "    大小 %.1f KB · 服务 %d 个 · 进包文件 %d 个 · 内核模块 %d 个\n", b/1024, s, f, m }'
printf '    sha256 %s\n' "$(cut -d' ' -f1 "$OUT.sha256")"
echo
echo "    包里都有什么（tar -tzf）："
tar -tzf "$OUT" | sed 's/^\.\///' | grep -v '/$' | sed 's/^/      /'

# ⭐ `--json`：**一个对象，就这一行**（⛔ 别的什么都不许混进 stdout）
#    ⚠️ 字段和 docs/闭环流程-方案.md 第四节② 那张表对齐（那是"至少要有"）
#    ⚠️ 值**按参数传**给 python，⛔ 不用"把 shell 变量嵌进 python 源码"那种写法
#       （引号/转义两层，本项目在这上面栽过 —— 见 01-准则与工作方式 那条）
if [ -n "$JSON" ]; then
    python3 - "$NAME" "$VER" "$COMMIT" "$DIRTY" "$OUT" \
              "$(cut -d' ' -f1 "$OUT.sha256")" "$(wc -c < "$OUT")" \
              "$SERVICES" "$MODULES" "$(find "$STAGE" -type f | wc -l)" "$LATEST" >&3 <<'PY'
import json, sys
(name, ver, commit, dirty, out, sha, size, svcs, mods, files, manifest) = sys.argv[1:12]
print(json.dumps({
    "scenario": name, "version": ver, "commit": commit, "dirty": dirty,
    "file": out, "sha256": sha, "bytes": int(size),
    "services": svcs.split(), "modules": mods.split(),
    "files": int(files), "manifest": manifest,
}, ensure_ascii=False))
PY
fi
