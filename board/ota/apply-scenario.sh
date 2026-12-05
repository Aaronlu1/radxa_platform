#!/bin/bash
# 在**板上**应用一个场景包（由 tools/apply-scenario.sh 送上来跑，root）
#
# ⚠️⚠️ **这个脚本会改板子**：换文件、停服务、起服务。
#    所以每一处改动之前都先备份，而且支持 `--rollback` 退回去。
# ⭐ 用语对照（MCU 那边）：这就是"**刷应用区**"——bootloader 不动、时钟树不动，
#    只换"我们自己的那层"，而且**换之前先把旧的存一份**（= 备份区）。
#
# 用法（板上，要 root）：
#   apply-scenario.sh <包.tar.gz> [--dry-run] [--prune]
#   apply-scenario.sh --rollback <备份目录>
#
#   --dry-run  只报告"会动什么"，**一个字节都不改**
#   --prune    ⭐ **让板子精确等于这个场景**：把"别的场景装过的、这个场景没有的"
#              也删掉。⚠️ 删的范围由宿主机算好送过来（`$BASE/prunable.list`）——
#              那是**所有已知场景包的并集**，所以**永远不会碰到基础镜像自带的文件**。
#
# ── 三条设计决定，每条都对应一个踩过的坑 ──────────────────────────
#   ① **先停服务**：解包**不是原子的**（几十个文件，中间任何一刻都是"半新半旧"），
#      而服务停着的时候**没人在读这些文件** → 把"非原子"挡住。
#      🔁 MCU 类比：改运行中的固件要先 halt。
#   ② **解开之前就预检**：包里任何"目录/软链"条目，如果板子上已经有了、
#      属性和它不一样 → **当场拒绝**，一个字节都不动。
#      🧪 2026-12-03 在组镜像那边踩到过：包里一个 `lib/` 条目能把 `/lib -> usr/lib`
#         换掉 → usrmerge 断 → **动态加载器没了、整张卡是砖**。那种事**改完再发现就晚了**。
#   ③ **换文件用 `tar -x` 而不是逐个 `install`**：包里有**软链**（`wants/*.service`），
#      而 `install` 会把软链**解引用成真文件** ✗。`tar` 才是保真的那个。
#      同理备份/恢复用 `cp -a`（保软链、保权限），不用 `install`。

set -eu

BASE=/var/tmp/radxa-scenario          # 暂存（重启就没）
BK=/var/backups/radxa-scenario        # 备份（要留着的）
STATE=/var/lib/radxa-scenario         # 记住"上一份装的是什么"
KVER="$(uname -r)"
SCEN=/etc/radxa-platform/scenario

say() { printf '    %s\n' "$*"; }
die() { printf '❌ %s\n' "$*" >&2; exit 1; }
svcs_of() { sed -n 's/^services=//p' "$1" 2>/dev/null | head -1 | tr ',' ' '; }

# ── 模式二：回滚 ──────────────────────────────────────────────────
if [ "${1:-}" = "--rollback" ]; then
    SRC="${2:-}"
    [ -n "$SRC" ] && [ -d "$SRC" ] || die "用法：$0 --rollback <备份目录>（可用的在 $BK/ 下）"
    [ -f "$SRC/MANIFEST" ] || die "$SRC 里没有 MANIFEST —— 这不是本脚本的备份"
    echo "==> 回滚到 $SRC"
    for s in $(svcs_of "$SCEN"); do systemctl stop "$s" 2>/dev/null || true; done
    # ① 上次"新增"的文件：回滚 = 让它们消失
    if [ -f "$SRC/ADDED" ]; then
        while IFS= read -r p; do
            [ -n "$p" ] || continue
            [ -e "/$p" ] && rm -f "/$p" && say "删掉（当初是新增）：/$p"
        done < "$SRC/ADDED"
    fi
    # ② 备份里的文件盖回去（`cp -a` 保软链/权限）
    if [ -d "$SRC/files" ]; then
        ( cd "$SRC/files" && find . \( -type f -o -type l \) -printf '%P\n' | while IFS= read -r p; do
            [ -n "$p" ] || continue
            cp -a --parents "$p" / && say "恢复：/$p"
        done )
    fi
    [ -f "$SRC/scenario" ] && cp -a "$SRC/scenario" "$SCEN"
    [ -f "$SRC/applied.files" ] && cp -a "$SRC/applied.files" "$STATE/applied.files"
    if [ -f "$SRC/had_modules" ]; then depmod -a "$KVER" 2>/dev/null || true; fi
    systemctl daemon-reload
    for s in $(svcs_of "$SCEN"); do
        systemctl enable "$s" >/dev/null 2>&1 || true
        systemctl start "$s" 2>/dev/null || true
    done
    echo "✅ 回滚完成 —— 现在的场景：$(sed -n 's/^scenario=//p' "$SCEN" 2>/dev/null | head -1)"
    exit 0
fi

PKG="${1:-}"; shift || true
DRY=0; PRUNE=0; JSON=0
for _a in "$@"; do
    case "$_a" in
        --dry-run) DRY=1 ;;
        --prune)   PRUNE=1 ;;
        --json)    JSON=1 ;;
        *) die "不认识的参数：$_a" ;;
    esac
done
[ -f "$PKG" ] || die "找不到包：$PKG"

# ⭐ `--json` 时**最后一行**印一份"这次到底动了什么"（宿主机 `tools/apply-scenario.sh`
#    把它转成 JSON）。⛔ 不在板上拼 JSON：少一层转义，而且人看的那份一行都不用改。
#    ⚠️ 用 if（⛔ 不用 `[ … ] && printf`）—— `set -e` 下那写法在 JSON=0 时会直接把脚本带停。
rs() { if [ "$JSON" = 1 ]; then printf 'RS %s\n' "$*"; fi; }

# ══ 1) 解到暂存区，核完整性 ═══════════════════════════════════════
echo "==> 1) 解到暂存区 + 核完整性"
TS="$(date +%Y%m%d-%H%M%S)"
STAGE="$BASE/stage-$TS"
rm -rf "$STAGE"; mkdir -p "$STAGE"
# ⚠️ `--keep-directory-symlink` 不能省（见文件头 ②）
# ⚠️ `--warning=no-timestamp`：板子**没有 RTC**，时钟停在镜像那天，
#    而包里的时间戳是构建那天 → tar 会为**每个文件**喊一句"时间戳在未来"（几十行噪音）。
#    那些时间戳本来也不重要 —— 我们要的是内容，不是 mtime。
tar -xzf "$PKG" -C "$STAGE" --keep-directory-symlink --warning=no-timestamp
[ -f "$STAGE/etc/radxa-platform/SHA256SUMS" ] || die "包里没有 /etc/radxa-platform/SHA256SUMS"
( cd "$STAGE" && sha256sum -c etc/radxa-platform/SHA256SUMS --quiet ) \
    || die "解开之后对不上 SHA256SUMS（包坏了）"
NEWSCEN="$(sed -n 's/^scenario=//p' "$STAGE/etc/radxa-platform/scenario" | head -1)"
NEWSVCS="$(svcs_of "$STAGE/etc/radxa-platform/scenario")"
say "场景「$NEWSCEN」· 服务：$NEWSVCS"
say "完整性核过（$(grep -c . "$STAGE/etc/radxa-platform/SHA256SUMS") 个文件）"

# ══ 2) 白名单：这个包只许碰"我们自己的那层" ═══════════════════════
echo "==> 2) 白名单检查"
allowed() {
    case "$1" in
        usr/local/bin/*|usr/local/sbin/*) return 0 ;;
        etc/systemd/system/*)             return 0 ;;
        etc/modules-load.d/*)             return 0 ;;
        etc/sysusers.d/*)                 return 0 ;;
        etc/udev/rules.d/*)               return 0 ;;
        etc/radxa-platform/*)             return 0 ;;
        lib/modules/*/updates/*)          return 0 ;;
    esac
    return 1
}
n_bad=0
while IFS= read -r e; do
    [ -n "$e" ] || continue
    allowed "$e" || { printf '    ⛔ 越界：%s\n' "$e" >&2; n_bad=$((n_bad + 1)); }
done <<EOF2
$(tar -tzf "$PKG" | sed 's|^\./||' | grep -v '/$')
EOF2
[ "$n_bad" = 0 ] || die "包里有 $n_bad 个路径**不在白名单里** —— 拒绝应用（它能把系统搞坏）"
say "路径全部在白名单内"

# ══ 3) 预检：包里的"目录/软链"会不会改到板子上已有的东西 ═══════════
#    ⭐ **在动任何东西之前**查。改完再发现就晚了（usrmerge 那种是不可逆的）。
#    ⚠️ 判据要和"解包时用的那个 `--keep-directory-symlink`"**对齐** ——
#       不然会把安全的情况误报（🧪 第一版就是这样：包里的 `lib` 目录 vs 板上
#       `/lib -> usr/lib` 软链，其实**软链会保住**，却被拦下来了）。
echo "==> 3) 预检：会不会改到板子上已有的目录/软链"
n_attr=0
while IFS=' ' read -r ty mo rel; do
    [ -n "${rel:-}" ] || continue
    if [ -L "/$rel" ]; then
        # 板上这儿是**软链**
        if [ "$ty" = d ]; then
            # 包里要放目录进去：`--keep-directory-symlink` 会让软链**保住**、文件落到它指向的去处 ✓
            # ⚠️ 这只在"软链确实指向目录"时成立（usrmerge 的 `/lib -> usr/lib` 就是）
            [ -d "/$rel" ] && continue
            echo "    ⛔ /$rel 是软链但**指向的不是目录** —— 解包会出问题" >&2
            n_attr=$((n_attr + 1)); continue
        fi
        cur="$(readlink "/$rel")"; new="$(readlink "$STAGE/$rel" 2>/dev/null || echo '?')"
        [ "$cur" = "$new" ] && continue
        echo "    ⛔ 软链 /$rel 会被换掉（$cur → $new）" >&2
        n_attr=$((n_attr + 1)); continue
    fi
    if [ -d "/$rel" ]; then
        if [ "$ty" != d ]; then
            echo "    ⛔ 包里的软链 $rel 会盖掉板子上的**目录**" >&2
            n_attr=$((n_attr + 1)); continue
        fi
        cur="$(stat -c %a "/$rel")"
        [ "$cur" = "$mo" ] && continue
        echo "    ⛔ 目录 $rel 的权限会被改（$cur → $mo）—— 非 root 进程可能因此遍历不了" >&2
        n_attr=$((n_attr + 1)); continue
    fi
    if [ -e "/$rel" ]; then
        echo "    ⛔ /$rel 是普通文件，包里却要放目录/软链" >&2
        n_attr=$((n_attr + 1))
    fi
done <<EOF3
$(cd "$STAGE" && find . \( -type d -o -type l \) -printf '%y %m %P\n' | sort)
EOF3
[ "$n_attr" = 0 ] || die "有 $n_attr 处会改到板子已有的目录/软链 —— 拒绝（那种改动可能是不可逆的）"
say "不会改到任何已有目录/软链（usrmerge 的软链会被保住）"

# ══ 4) 算出这次要 增 / 改 / 删 什么 ═══════════════════════════════
echo "==> 4) 这次会动到什么"
NEWLIST="$BASE/new-$TS.list"
tar -tzf "$PKG" | sed 's|^\./||' | grep -v '/$' | sort > "$NEWLIST"
: > /tmp/rs-added; : > /tmp/rs-changed; : > /tmp/rs-removed
while IFS= read -r p; do
    [ -n "$p" ] || continue
    case "$p" in etc/radxa-platform/SHA256SUMS|etc/radxa-platform/scenario) continue ;; esac
    if [ ! -e "/$p" ] && [ ! -L "/$p" ]; then echo "$p" >> /tmp/rs-added
    elif [ -f "/$p" ] && [ -f "$STAGE/$p" ] && ! cmp -s "$STAGE/$p" "/$p"; then echo "$p" >> /tmp/rs-changed
    fi
done < "$NEWLIST"
if [ -f "$STATE/applied.files" ]; then
    while IFS= read -r p; do
        [ -n "$p" ] || continue
        grep -qxF "$p" "$NEWLIST" || echo "$p" >> /tmp/rs-removed
    done < "$STATE/applied.files"
fi
# ⭐ `--prune`：**让板子精确等于这个场景** —— 把"别的场景装过、这个场景没有的"也删掉。
#    ⚠️ 删的范围**由宿主机算好送来**（`prunable.list` = 所有已知场景包的并集），
#       所以**永远不会碰到基础镜像自带的文件**（`/etc/systemd/system/ssh.service` 之类）。
#    ⚠️ 而"上次装的是什么"那份记录（`applied.files`）**只有一条** ——
#       第一次 apply 到陌生板子上时它是空的，光靠它删不干净 → 这就是 `--prune` 补的洞。
if [ "$PRUNE" = 1 ]; then
    if [ -f "$BASE/prunable.list" ]; then
        n_prune=0
        while IFS= read -r p; do
            [ -n "$p" ] || continue
            grep -qxF "$p" "$NEWLIST" && continue
            { [ -e "/$p" ] || [ -L "/$p" ]; } || continue
            echo "$p" >> /tmp/rs-removed
            n_prune=$((n_prune + 1))
        done < "$BASE/prunable.list"
        sort -u -o /tmp/rs-removed /tmp/rs-removed
        say "prune：另有 $n_prune 个路径属于别的场景，会被删掉"
    else
        echo "    ⚠️ --prune 但没收到 prunable.list（宿主机没送？）—— **只删上一份记过的**" >&2
    fi
fi
N_ADD=$(grep -c . /tmp/rs-added || true)
N_CHG=$(grep -c . /tmp/rs-changed || true)
N_REM=$(grep -c . /tmp/rs-removed || true)
printf '    新增 %s 个 · 覆盖 %s 个 · 删除 %s 个\n' "$N_ADD" "$N_CHG" "$N_REM"
[ -s /tmp/rs-changed ] && { echo "      ~ 覆盖："; head -12 /tmp/rs-changed | sed 's/^/        /'; }
[ -s /tmp/rs-added ]   && { echo "      + 新增："; head -12 /tmp/rs-added   | sed 's/^/        /'; }
[ -s /tmp/rs-removed ] && { echo "      - 删除："; head -12 /tmp/rs-removed | sed 's/^/        /'; }

if [ "$DRY" = 1 ]; then
    echo
    echo "✅ --dry-run：**板子一个字节都没改**（上面就是真跑会做的事）。"
    echo "   去掉 --dry-run 才会真的停服务、换文件、起服务。"
    rs "dry_run=yes added=$N_ADD changed=$N_CHG removed=$N_REM rollback_dir= ok=yes scenario=$NEWSCEN"
    exit 0
fi

# ══ 5) 备份（回滚点）═══════════════════════════════════════════════
echo "==> 5) 备份（回滚点）"
B="$BK/$TS"; mkdir -p "$B/files"
{ cat /tmp/rs-changed; cat /tmp/rs-removed; } | while IFS= read -r p; do
    [ -n "$p" ] || continue
    [ -e "/$p" ] || [ -L "/$p" ] || continue
    ( cd / && cp -a --parents "$p" "$B/files/" )
done
cp -a /tmp/rs-added "$B/ADDED"
cp -a "$NEWLIST" "$B/applied.files"
[ -f "$SCEN" ] && cp -a "$SCEN" "$B/scenario"
if tar -tzf "$PKG" | grep -q '^\./lib/modules/.*\.ko$'; then echo yes > "$B/had_modules"; fi
{ echo "# 这次应用动了哪些路径（回滚用）"; echo "scenario=$NEWSCEN"; echo "ts=$TS"; } > "$B/MANIFEST"
say "备份在 $B"

# ══ 6) 停掉"这次会动到的服务"（新旧并集）═══════════════════════════
echo "==> 6) 停服务（挡住"半新半旧"）"
OLDSVCS="$(svcs_of "$SCEN")"
STOPPED=""
for s in $OLDSVCS $NEWSVCS; do
    case " $STOPPED " in *" $s "*) continue ;; esac
    STOPPED="$STOPPED $s"
    systemctl stop "$s" 2>/dev/null && say "停了 $s" || true
done

# ══ 7) 换文件（⭐ 用 tar，保软链；不是逐个 install）═══════════════
echo "==> 7) 换文件"
# ⚠️ 先删"这次要删掉的"，再解包 —— 不然解包会把它们又带回来
while IFS= read -r p; do
    [ -n "$p" ] || continue
    rm -f "/$p"; say "删除 /$p"
done < /tmp/rs-removed
tar -xzf "$PKG" -C / --keep-directory-symlink --warning=no-timestamp
say "解包完成（$(grep -c . "$NEWLIST") 个路径）"
# ⚠️⚠️ **迁移：drop-in 改过名**（`machine.conf` → `10-machine.conf`，2026-12-04）。
#    老卡上那份**旧名字的**不在新包里 → **光解包删不掉它** → 它和 `10-` 会**同时生效**
#    （值一样时无害，但脏，而且以后"哪层盖哪层"就说不清了）→ 这里显式删一遍（幂等）。
for s in $NEWSVCS; do
    [ -e "/etc/systemd/system/$s.service.d/machine.conf" ] && {
        rm -f "/etc/systemd/system/$s.service.d/machine.conf"
        say "迁移：删掉旧的 $s.service.d/machine.conf（已由 10-machine.conf 接管）"
    }
done

# ══ 8) 内核模块：depmod ══════════════════════════════════════════
if [ -f "$B/had_modules" ]; then
    echo "==> 8) depmod（装了 .ko 就必须做，否则 modprobe 找不到）"
    depmod -a "$KVER" && say "depmod 完成"
fi

# ══ 9) 起服务 ════════════════════════════════════════════════════
echo "==> 9) 起服务"
systemctl daemon-reload

# ⭐⭐ **包里带 mask 的（`<unit> -> /dev/null`）：把正在跑的那个停掉**
#    ⚠️⚠️ **mask 只挡"以后再启动"，它不碰已经跑着的进程** ——
#       不停的话，这一圈 OTA 会**看着成功**（文件都换了、daemon-reload 也做了），
#       而那个服务**还在跑** ✗ —— 正是"配置对了、现实没变"那一类假象。
#    ⭐ 通用做法：包里任何 mask 都这么处理（现在的用处是 rsyslog + syslog.socket）。
#    ⚠️ 单元可能是 `.service` 也可能是 `.socket` —— `systemctl is-active` 两种都认 ✓
for f in "$STAGE"/etc/systemd/system/*; do
    { [ -L "$f" ] && [ "$(readlink "$f")" = /dev/null ]; } || continue
    u="$(basename "$f")"
    if systemctl is-active --quiet "$u" 2>/dev/null; then
        systemctl stop "$u" && say "停掉（这一版把它 mask 了）$u" || say "⚠️ $u 停不掉"
    else
        say "mask 了 $u（它本来就停着）"
    fi
done

for s in $NEWSVCS; do
    systemctl enable "$s" >/dev/null 2>&1 || true
    systemctl start "$s" 2>/dev/null && say "起了 $s" || say "⚠️ $s 起不来"
done
for s in $OLDSVCS; do
    case " $NEWSVCS " in *" $s "*) continue ;; esac
    systemctl disable --now "$s" >/dev/null 2>&1 && say "停并禁用（不在这个场景里了）$s" || true
done

# ══ 10) 健康检查（不过就自动回滚）═════════════════════════════════
echo "==> 10) 健康检查（等 10 秒再问）"
sleep 10
bad=""
for s in $NEWSVCS; do
    st="$(systemctl is-active "$s" 2>/dev/null || true)"
    printf '    %-18s %s\n' "$s" "$st"
    [ "$st" = active ] || bad="$bad $s"
done
if [ -n "$bad" ]; then
    echo "❌ 这些服务没起来：$bad" >&2
    echo "   → ⭐ **自动回滚**到 $B" >&2
    rs "dry_run=no added=$N_ADD changed=$N_CHG removed=$N_REM rollback_dir=$B ok=no scenario=$NEWSCEN bad_services=$(printf '%s' "$bad" | tr -d ' ')"
    bash "$0" --rollback "$B"
    echo "⛔ 已回滚。查：journalctl -u <服务> -n 50" >&2
    exit 1
fi

# ══ 11) 记住"这份装的是什么" ═════════════════════════════════════
mkdir -p "$STATE"
cp -a "$NEWLIST" "$STATE/applied.files"
echo
echo "✅ 场景「$NEWSCEN」应用完成"
echo "   回滚点：$B      （退回：bash $0 --rollback $B）"
rs "dry_run=no added=$N_ADD changed=$N_CHG removed=$N_REM rollback_dir=$B ok=yes scenario=$NEWSCEN"
