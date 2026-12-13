#!/bin/bash
# 这张卡**开机后是不是都对** —— 判据清单
#
# 用法（在宿主机上跑，脚本走 stdin 送到板上，**避免引号打架**）：
#     ssh k@<板子IP> 'bash -s' < tools/verify-card.sh
#     ssh k@<板子IP> 'RS_JSON=1 bash -s' < tools/verify-card.sh   # ⭐ 末尾多一行机器读的
#
# ⚠️ 它和 `verify-board.sh` 的分工（**别混**）：
#    · `verify-board.sh`  验【硬件事实】：CPU / I2C / 设备节点 / 加速器（附录 B.2 那八项）
#    · 本脚本            验【这张卡】：**版本戳 · 服务 · 设备所有权 · 数据在不在动**
#
# ⭐ 为什么必须有它：**"服务 enabled"不等于"东西在工作"**。
#    🧪 两次都是这么骗过去的：
#      · `audiod` enabled + 脚本没问题，却被 systemd 从**开机事务**里删掉了（ordering cycle）
#      · 烧出来的卡**少一个二进制**，服务起来就退，而构建期一声不吭
#    → 所以这里每条都问"**东西真的在动吗**"，不问"配置对不对"。
#
# ── ⭐ 每条判据都带【名字】（2026-12-05 加的）────────────────────────
#   ⛔ 以前只有一句给人看的话 ⇒ 上层（`make loop` / AI / CI）**只能从字里行间正则抠**
#      结论 —— 而那正是"抠错了不报错"那一类。⇒ 现在每条：**名字 + 结果 + 细节**，
#      `RS_JSON=1` 时**最后一行**印一个 `##RS-JSON##{…}`（宿主侧 `tools/verify.sh` 收它）。
#   ⚠️ 人看的那份**照旧**（只是多了"名字："这个前缀）—— 两个读者，两份输出。

export PATH=/usr/sbin:/sbin:$PATH      # ⚠️ 非交互 SSH 的 PATH 里没有 /usr/sbin
bad=0
VERD=""                                # ⭐ 判据数组（JSON 用）
RS_JSON="${RS_JSON:-}"

jesc() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }   # JSON 里的字符串转义

verdict() {   # verdict <pass|warn|fail> <名字> <细节>
    _p=$1; _n=$2; _d=${3:-}; _ok=true; _w=""
    case "$_p" in
        fail) _ok=false ;;
        warn) _w=',"warn":true' ;;
    esac
    _row="$(printf '{"name":"%s","pass":%s%s,"detail":"%s"}' \
        "$(jesc "$_n")" "$_ok" "$_w" "$(jesc "$_d")")"
    if [ -z "$VERD" ]; then VERD="$_row"; else VERD="$VERD,$_row"; fi
}

hdr() { printf '\n\033[1m=== %s\033[0m\n' "$*"; }
# ⚠️ 命名是**故意不变**的（AI/文档按名字对账）—— 改了名字等于换了判据
ok()  { printf '  ✅ %s：%s\n' "$1" "${2:-}"; verdict pass "$1" "${2:-}"; }
no()  { printf '  ❌ %s：%s\n' "$1" "${2:-}"; verdict fail "$1" "${2:-}"; bad=1; }
warn() { printf '  ⚠️  %s：%s\n' "$1" "${2:-}"; verdict warn "$1" "${2:-}"; }
note() { printf '      %s\n' "$*"; }
kv()  { printf '  %-22s %s\n' "$1" "$2"; }

emit_json() {
    [ "$RS_JSON" = 1 ] || return 0
    _ok=true; [ "$bad" = 0 ] || _ok=false
    printf '##RS-JSON##{"ok":%s,"card":{"version":"%s","commit":"%s","dirty":"%s","date":"%s"},"verdicts":[%s]}\n' \
        "$_ok" "$(jesc "${VERSION:-}")" "$(jesc "${BUILD_ID:-}")" \
        "$(jesc "${BUILD_DIRTY:-}")" "$(jesc "${BUILD_DATE:-}")" "$VERD"
}

hdr "0. ⭐ 这是哪张卡（版本戳）"
# ⭐ 先看版本再验别的：不然"验过了"到底是验的哪张卡，说不清。
if [ -f /etc/radxa-platform-release ]; then
    . /etc/radxa-platform-release
    kv "版本"   "${VERSION:-?}"
    kv "commit" "${BUILD_ID:-?}$( [ "${BUILD_DIRTY:-}" = yes ] && echo ' ⚠️ 脏 —— 这张卡不可复现')"
    kv "构建于" "${BUILD_DATE:-?}"
    kv "基镜像" "${BASE_IMAGE:-?}"
    # ⚠️⚠️ 那三行 `BIN_*` 记的是【组镜像那一刻】的账 —— **而 OTA 会换掉这些二进制**
    #     （场景包不在白名单里含版本戳 → 戳**不会**跟着变）。
    #     🧪 2026-12-04 真撞上：卡上 `webd` 早就是 `6dbcbde4…`（OTA 换过），
    #        戳里还写着 `56756ee0…` —— **照戳读会以为这张卡还是老的**，
    #        而那正是这个戳当初被做出来**要防**的那类误解。
    #  ⇒ 判据跟上真相优先级（同 cmemory/00）：**实时系统 > 配置文件** ——
    #     盘上那个文件在，就**现算一遍**跟戳对一眼；不一样也是**如实说**，不算错。
    for b in robotd servoprobe webd; do
        var="BIN_$b"; rec=$(printf '%s' "${!var}" | cut -d' ' -f1)
        p="/usr/local/bin/$b"; [ -f "$p" ] || p="/usr/local/sbin/$b"
        if [ ! -f "$p" ]; then
            [ -n "$rec" ] && kv "$b" "$rec  ⚠️ **文件不在**（戳里有、盘上没有）"
            continue
        fi
        # ⚠️ 戳里记的是**前 12 位**，所以要**按它的长度截**再比 ——
        #    🧪 我第一版拿现算的 16 位去比戳里的 12 位 → **永远"不一样"**
        #      （而打印出来两边**看着一模一样**，只有人会看出不对）。
        full=$(sha256sum "$p" 2>/dev/null | cut -d' ' -f1)
        short=$(printf '%s' "$full" | cut -c1-16)
        if [ -z "$rec" ]; then
            kv "$b" "$short   （戳里没记 —— 现算的）"
        elif [ "$(printf '%s' "$full" | cut -c1-${#rec})" = "$rec" ]; then
            kv "$b" "$rec   ✓ 和戳一致"
        else
            kv "$b" "$short   ⚠️ **和戳不一样** → 这台被 **OTA** 换过（戳记的仍是 $rec）"
        fi
    done
    [ "${BUILD_DIRTY:-}" = yes ] && no "版本戳" "这张卡是【脏工作区】编出来的 —— 同一个 commit 编不出它"
else
    no "版本戳" "没有 /etc/radxa-platform-release —— 这张卡**不是**我们组出来的（或是版本管控之前的老卡）"
fi

hdr "1. 服务（enabled 是"会拉起"，active 是"现在活着"）"
# ⚠️⚠️ **清单从【这张卡装的场景】读**（`/etc/radxa-platform/scenario` 的 `services=`），
#    ⛔ **不是写死六个** —— 🧪 2026-12-06 发现：原来那份写死的名单**漏了 `usbnet`**，
#    后来场景加到 8 个服务（又多了 `radxa-log-ram`），**那两个从来没被判过** ✗
#    （⭐ 同 [08-界面与面板] 那条：日志页的单元清单也从场景读，不再"见过谁列谁"）
#    读不到那份文件才退回老的固定名单（老卡上还有用）
svcs=$(sed -n 's/^services=//p' /etc/radxa-platform/scenario 2>/dev/null | head -1 | tr ',' ' ')
[ -n "$svcs" ] || svcs="audio-mixer usbnet tofd audiod robotd camd webd"
for s in $svcs; do
    en=$(systemctl is-enabled "$s" 2>&1); ac=$(systemctl is-active "$s" 2>&1)
    if [ "$en" = enabled ] && [ "$ac" = active ]; then ok "服务 $s" "enabled 且 active"
    else no "服务 $s" "enabled=$en  active=$ac"; fi
done

# ⭐ 日志**只有一份**：rsyslog 该被 mask 掉（`log.rsyslog = off`，见 board/machine.conf）
#    ⚠️ 判据为什么用 `is-enabled` 而不是 `is-active`：**mask 是"起不来"**（比 disable 硬），
#       它能挡住"以后被人拉起来"；而"现在没在跑"可能只是它刚挂 ✗
#    🧪 2026-12-05：网页和 CLI 都改读 journald 之后，rsyslog 那份**只剩重复**
#       （量过：4.7 MB RAM + 1.24 MB 的 /run/log/syslog + 每行多一遍处理）
rs_en=$(systemctl is-enabled rsyslog 2>&1)
if [ "$rs_en" = masked ]; then
    ok "日志只有一份" "rsyslog 被 mask（起不来）—— 网页/CLI 都读 journald"
else
    no "日志只有一份" "rsyslog 是 $rs_en —— 多一份内存日志（~4.7 MB）+ 每行多一遍处理（该 mask）"
fi

# ⭐ ⭐ **日志不许偷偷写 SD**（`log.sd = off`）：`/var/log.hdd` 该是 **tmpfs**
#    ⚠️ 这一条**当初特别容易漏**：`log.storage = volatile` 只管住 journald，
#       而 Armbian 的 ramlog（rsync）和 logrotate 的 `olddir` **还在往 SD 上写**
#       （🧪 2026-12-05 实测：每天 ~1 MB）。判据就看那个目录挂在什么上 ✓
# ⚠️⚠️ **别用 `findmnt` 判这个**：那个目录上**叠了两层**（Armbian bind 的 SD 那份 + 我们盖的
#    tmpfs），`findmnt <路径>` 会**打两行** —— 🧪 我第一版按一行判 ⇒ **误报 ❌**（它读到的是
#    底下那层 ext4，而实际生效的是上面那层）。`stat -f` 看的是**最上面**那层 ✓
hdd_fs=$(stat -f -c %T /var/log.hdd 2>/dev/null || true)
case "$hdd_fs" in
    tmpfs) ok "日志不写 SD" "/var/log.hdd 最上层是 tmpfs（ramlog/轮转写它都落在内存）" ;;
    "")    no "日志不写 SD" "/var/log.hdd 读不到类型" ;;
    *)     no "日志不写 SD" "/var/log.hdd 最上层是 $hdd_fs（在 SD 上）—— ramlog/轮转每天会写 ~1 MB" ;;
esac

# ⭐ 「**浏览器那条 WS 路**」：token 走查询串 + **百分号编码**
#    ⚠️ 这条判据是补出来的：🧪 2026-12-06 用户报 `/ws-test` 的「连接」一直失败（`code=1006`）——
#    根因是 token 从查询串拿来**没 `url_decode`**，而浏览器会 `encodeURIComponent`（`=` → `%3D`），
#    偏偏 base64 的 token **几乎总以 `=` 结尾** ⇒ **那条路从来没有通过** ✗
#    ⚠️ 而命令行工具全用 Basic 头（不经查询串）⇒ 它们一直是好的
#        🔁 教训：**"命令行测过"不等于"浏览器那条路也通"** —— 所以要在这儿钉一条
if sudo -n true 2>/dev/null && [ -f /etc/webd.auth ]; then
    tok=$(sudo cat /etc/webd.auth | tr -d '\n' | base64 -w0)
    if [ -z "$tok" ]; then
        warn "浏览器那条 WS 路" "拿不到 /etc/webd.auth —— 这条**没测**"
    else
        # ⭐ 模拟浏览器：把 `=` 编成 `%3D`
        # ⚠️ 用 **awk** 不用 sed —— 🧪 我第一版写 `sed 's/=/%%3D/g'`，
        #    在 sed 里 `%` 不特殊 ⇒ 发出去的是 **`%%3D`**（两个百分号）⇒ 判据自己 401 ✗
        #    （⭐ 讽刺的是：**判据犯的正是它在测的那类"编码写错"**）
        enc=$(printf '%s' "$tok" | awk '{gsub(/=/,"%3D"); print}')
        key=$(head -c 16 /dev/urandom | base64)
        resp=$( { exec 3<>/dev/tcp/127.0.0.1/8080 && \
            printf 'GET /ws?token=%s HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n\r\n' "$enc" "$key" >&3 && \
            timeout 5 head -1 <&3; exec 3<&- 3>&-; } 2>/dev/null )
        case "$resp" in
            *101*) ok "浏览器那条 WS 路" "带编码的 token 能握手（/ws?token=%3D…）" ;;
            *401*) no "浏览器那条 WS 路" "**401** —— 查询串里的 token 没解码（浏览器发的 %3D 被当字面量）" ;;
            *)     no "浏览器那条 WS 路" "没拿到 101：${resp:-（没有响应）}" ;;
        esac
    fi
else
    warn "浏览器那条 WS 路" "这条要读 /etc/webd.auth（sudo）—— 现在读不了，**没测**"
fi

hdr "2. ⭐ 谁占着舵机总线（只许有一个主人）"
# ⭐ **这一节也只在"装了 robotd"的场景里才判**（同第 3 节那条：判据跟着场景走）——
#    🧪 2026-12-06 在 `base`/`audio` 那两张卡上它报了 ❌「没人占」：
#       而那张卡**本来就没有总线守护** ⇒ 那不是故障，是**如实**。
#    🔁 P5：**拔掉模块 ⇒ 别处要如实说"没有"**，⛔ 不把"没装"报成"故障"。
if systemctl is-enabled robotd >/dev/null 2>&1; then
# ⚠️⚠️ `fuser` **不加 `sudo` 看不见别人家的进程**（`robotd` 跑在 `robotd` 用户下）。
#    🧪 踩过：脚本报"没人占"，而**同一份输出的第 3 节里 IMU 的 ts 明明在走** ——
#       自相矛盾。**一条自相矛盾的判据，比没有判据更糟。**
# ⚠️ 而**新卡上 `sudo` 是要密码的**（老卡免密，那是手工加的）→ `sudo fuser` 也用不了。
# → 所以分两条路：能 sudo 就直说"持有者是谁"（强判据）；
#   不能就**用效果反证**：数据在动 ⇒ 确实有人在读；再加上 `Bus::open` 那把**独占锁**
#   （机制，不是约定），主人只可能有一个。
if sudo -n true 2>/dev/null; then
    # ⚠️⚠️ **两个坑叠在一起，这条判据原来是"永远报错"的**（🧪 2026-12-04 抓到）：
    #   ① `fuser -v` 的**那张表是打到 `stderr` 的**（psmisc 的约定）——
    #      原文写 `2>/dev/null`，等于**把要解析的东西自己扔了** → 永远走到"没人占"那一支。
    #      （另外两处调用 —— `deploy-robotd.sh` / `deploy-servoprobe.sh` —— 写的都是 `2>&1`，
    #       只有这里漏了。）
    #   ② 表里**设备名只在第一行出现**，持有者不在固定那一列：
    #        <表头>            USER     PID ACCESS COMMAND
    #        /dev/ttyS2:       robotd   50422 F.... robotd      ← 第 1 列是设备名，名字在**第 2 列**
    #                          k        5678  F.... other       ← 续行第 1 列是空的，名字在**第 1 列**
    #      原文取 `$1` → 拿到 `/dev/ttyS2:` → 就算不扔 stderr，也会走到"不止一个"那一支。
    #    ⇒ 症状：同一份输出里第 2 节说"没人占"、第 3 节说"ts 在走" —— **自相矛盾**，
    #      而脚本自己的注释里就写着"一条自相矛盾的判据，比没有判据更糟"。
    # ⭐ 所以按**行首是不是设备名**分两种取法（这样"多个人持有"时也拿得到**用户名**，
    #    而那一支正是这条判据存在的理由）。
    users=$(sudo fuser -v /dev/ttyS2 2>&1 | awk '
        NR == 1        { next }              # 表头
        /^\/dev\//     { print $2; next }   # 第一行：设备名占了第 1 列
        NF             { print $1 }         # 续行：第 1 列就是持有者
    ' | sort -u | tr '\n' ' ')
    case "$users" in
        "robotd ") ok "舵机总线持有者" "/dev/ttyS2 上只有 robotd 一个（sudo fuser）" ;;
        "")        no "舵机总线持有者" "/dev/ttyS2 没人占 —— 总线守护没在跑？（页面会全空）" ;;
        *)         no "舵机总线持有者" "/dev/ttyS2 上不止一个：$users（半双工线上会互相踩）" ;;
    esac
else
    warn "舵机总线持有者" "**列不出**持有者：fuser 要 root，而这台机器的 sudo 要密码"
    note "→ 看第 3 节：ts 在走 = **确实有人在读这条线**；"
    note "  再加 Bus::open 那把独占锁（机制），**主人只可能有一个**。"
    note "⚠️ 想要「谁占着」这个直接证据：给这块卡配上免密 sudo（见待办）。"
fi

fi

hdr "3. ⭐ 数据在不在动（看 ts 走不走 —— 冻住和静止长得一模一样）"
# ⭐⭐ **判据跟着场景走**（2026-12-06，用户要"逐个模块搭场景"）：
#    每个模块一条，**只在"它在这个场景里"时才判** —— 一张"只装音频"的卡上，
#    ToF/摄像头那几条**不该报错**（它们本来就不在那张卡上）。
#    ⚠️ 判"在不在"**不解析场景文件、⛔ 也不认型号** —— 就看**那个守护在不在**
#       （⭐ 同面板那条"按 IIO 通道找，不认型号"：换颗芯片不该改这里）
#    🔁 这就是 P5 那条：**拔掉模块 ⇒ 别处要如实说"没有"**，⛔ 不把"没装"报成"故障"。
svc_on() { systemctl is-enabled "$1" >/dev/null 2>&1; }

if svc_on robotd; then
    t1=$(sed -n 's/^ts=\([0-9]*\).*/\1/p' /run/robotd/imu.txt 2>/dev/null | head -1)
    sleep 2
    t2=$(sed -n 's/^ts=\([0-9]*\).*/\1/p' /run/robotd/imu.txt 2>/dev/null | head -1)
    if [ -n "$t1" ] && [ -n "$t2" ] && [ "$t2" -gt "$t1" ]; then
        ok "机身 IMU 在动" "ts 在走（$t1 → $t2）"
    else
        no "机身 IMU 在动" "ts 没动（$t1 → $t2）—— 守护写了文件但没在更新？"
    fi

    sum=$(sed -n 's/^summary=//p' /run/robotd/servo-panel 2>/dev/null | head -1)
    case "$sum" in
        "")    no "舵机面板" "/run/robotd/servo-panel 是空的" ;;
        *缺*)  no "舵机面板" "$sum" ;;
        *)     ok "舵机面板" "$sum" ;;
    esac

    # ── ⭐ IMU 时间戳（0.1b）：和摄像头那条**成对** —— 两条判的都是"**同一把单调尺子**" ──
    #   ⚠️ 为什么这两条要紧："给算法用"那条路要**和 IMU/舵机/ToF 联动** ⇒ **时间对齐是地基**；
    #      而墙钟会被 NTP 跳 ⇒ ⛔ 不能用（🔁 trace 那条"绝不用墙钟" · [D-042]）
    #   ⭐ 判法同摄像头那条：**戳必须 ≤ 开机以来的秒数 + 60**（采集不可能在未来 ✓）
    #      —— 墙钟是 17 亿秒 ⇒ 必然超标 ⇒ 一眼逮住 ✓
    #   ⚠️ 而且 IMU **本来就该新鲜**（robotd 5 Hz 在写）⇒ 比相机（可能几小时没用）多判一道 ≤5 秒 ✓
    mus=$(sed -n 's/.*mono_us=\([0-9]*\).*/\1/p' /run/robotd/imu.txt 2>/dev/null | head -1)
    if [ -z "$mus" ]; then
        warn "IMU 时间戳" "imu.txt 里没有 mono_us（这版没带？）⇒ **这一条没测**"
    else
        mu=$(cut -d' ' -f1 /proc/uptime)
        if awk -v m="$mus" -v u="$mu" 'BEGIN{ exit !(m >= 0 && m/1000000 <= u + 60) }'; then
            mage=$(awk -v m="$mus" -v u="$mu" 'BEGIN{ printf "%.2f", u - m/1000000 }')
            if awk -v a="$mage" 'BEGIN{ exit !(a >= -1 && a <= 5) }'; then
                ok "IMU 时间戳" "⭐ 单调时基 ✓ 且**新鲜**（${mage} 秒前）—— 和摄像头帧戳**同一把尺子** ⇒ 可对齐"
            else
                no "IMU 时间戳" "单调时基 ✓ 但**不新鲜**（${mage} 秒前）—— 它不是 5 Hz 在写吗？"
            fi
        else
            no "IMU 时间戳" "⛔ 那个戳和系统**不是同一把单调尺子**（${mus}µs ≈ $((mus / 1000000)) 秒，而开机才 ${mu} 秒）—— 会不会是墙钟？"
        fi
    fi
else
    note "机身 IMU / 舵机总线：**本场景没装 robotd** —— 跳过（⛔ 这不是故障）"
fi

if svc_on audiod; then
    lv=$(sed -n 's/.*dbfs=\([-0-9.]*\).*/\1/p' /run/audiod/level.txt 2>/dev/null | head -1)
    [ -n "$lv" ] && ok "麦克风电平" "${lv} dBFS" || no "麦克风电平" "/run/audiod/level.txt 没数据"

    # ── ⭐ 音频忙占比 / CPU 占比：这个模块的【时序 / 低功耗】那一栏 ──────────
    #   ⭐ 判的是什么：低功耗那条准则**在模块层的落点** ——
    #      占空比是**设计出来**的（录 0.2 秒 / 睡 0.8 秒 ⇒ 名义 20%），
    #      而这里判的是**量出来的那几个数**（🧪 2026-12-08 实测：**墙钟 30% / CPU 12%**）。
    #   ⭐⭐ **为什么要分开成两个数**（🧪 当天量出来才发现得分开）：
    #      · `busy_pct` = 这一圈有多少时间**没在睡**（墙钟口径）—— 占空比设计**直接控制**的那个
    #      · `cpu_pct`  = 真烧了多少 CPU（cgroup 口径，**含子进程**）—— ⭐ 低功耗要看的是它
    #      ⚠️ 差的那一截是 arecord **阻塞在驱动等音频**：墙钟上它"占着"，但几乎不烧 CPU。
    #      🔁 MCU 类比：MCU 上没有"阻塞"这回事 ⇒ 那两个数几乎相等；在 Linux 上会分开。
    #   ⚠️⚠️ **为什么这条判据住在这儿、而不是 board/specs/*.spec**：
    #      spec 走的是 **trace 信号**，而现在**只有 robotd 会记 trace**；
    #      audiod 是 bash 壳守护，**没有那个出口** ⇒ 它的时序判据暂时只能在这儿。
    #      ⭐ 这就是那条**裂缝**（写在 board/specs/README.md）——
    #      不是"忘了"，是**两个读者分开的**：spec 读信号，这条读状态文件。
    #   ⭐ 量不到时判 **warn（没测）**，⛔ 不是 pass、也不是 fail ——
    #      「没量到」和「量出来超标」是两件事（同那条"没测 ≠ 通过"）。
    bp=$(sed -n 's/.*busy_pct=\([0-9]*\).*/\1/p' /run/audiod/level.txt 2>/dev/null | head -1)
    cp=$(sed -n 's/.*cpu_pct=\([0-9]*\).*/\1/p' /run/audiod/level.txt 2>/dev/null | head -1)
    csrc=$(sed -n 's/.*cpu_src=\([^ ]*\).*/\1/p' /run/audiod/level.txt 2>/dev/null | head -1)
    pu=$(sed -n 's/.*period_us=\([0-9]*\).*/\1/p' /run/audiod/level.txt 2>/dev/null | head -1)
    wu=$(sed -n 's/.*work_us=\([0-9]*\).*/\1/p' /run/audiod/level.txt 2>/dev/null | head -1)
    if [ -z "$bp" ]; then
        warn "音频忙占比" "level.txt 里没有 busy_pct（刚起？时钟被跳了？）⇒ **这一条没测**"
    elif [ "$bp" -ge 50 ]; then
        no "音频忙占比" "墙钟 ${bp}% ≥ 50%（period=${pu}µs work=${wu}µs）—— 占空比设过头了"
    # ⚠️ **CPU 那一半没量到**（cgroup 读不到 / 两次相减算出来不合理 ⇒ 整块留空）——
    #    放在下面那两条【来源】判据**之前**：量都量不到，就没什么"信不信"可谈。
    elif [ -z "$cp" ]; then
        warn "音频忙占比" "墙钟 ${bp}% ✓ —— 但 **cpu_pct 没量到**（cgroup 读不到？算出来不合理？）⇒ CPU 那一半**没测**"
    # ⭐⭐ **先看"那数是从哪读的"**（**结构判据**，⛔ 不靠"数看着对不对"）——
    #    🧪 2026-12-08：路径推导一失败就**悄悄读成根 cgroup**，报出来的是**整机**的 CPU
    #    （29% vs 真值 11%）—— ⭐ **看着完全合理**，而且"差多少"还取决于机器当时有多忙
    #    ⇒ 所以不靠容差抓它：**要求那个来源就是它自己的 cgroup**（`/audiod.service`）✓
    #    ⚠️ 顺序要紧：**只要它写了个 cpu_pct，就必须说清来源** ——
    #      写了数、不给来源 ⇒ 那个数**谁都不许信** ⇒ 这是 ❌，⛔ 不是"没测"。
    #      （🧪 对着坏的那版跑红时正是这一支：它写了 cpu_pct=29，却**没写来源**）
    elif [ -z "$csrc" ]; then
        no "音频忙占比" "⛔ 它写了个 cpu_pct=${cp}，却**没说这个数是从哪读的** —— 这种数不许信"
    elif [ "${csrc##*/}" != "audiod.service" ]; then
        no "音频忙占比" "⛔ cpu_pct 是**从「$csrc」读的** —— 那不是这个服务自己的 cgroup（那是别人的账）"
    elif [ "$cp" -ge 50 ]; then
        no "音频忙占比" "CPU ${cp}% ≥ 50%（墙钟 ${bp}% · period=${pu}µs）—— 这个环烧得太多了"
    else
        # ⭐⭐ **同一个量，换条路再量一遍**（见 cmemory/10-决策日志.md 的 D-035）：
        #   ① audiod 自己报的 `cpu_pct`（每圈一个）② systemd 记的**整段** CPU 账（含子进程）
        #   ⚠️⚠️ 为什么要它：🧪 2026-12-08 我那条路径推导悄悄退化成**根 cgroup**，
        #     报出来的是**整机**的 CPU（22 小时）—— ⭐ **一个看着完全合理的假数**。
        #     救回来的唯一原因是**换一条路对不上**。⇒ 那就把这条对账**做成机械判据** ✓
        #   ⚠️ 窗口 4 秒 + 容差 10 个点：`cpu_pct` 是**每圈取整**的，窗户和圈不对齐；
        #     而真的坏掉时（退化成根 cgroup）差的是**几个数量级** ⇒ 容差宽一点照样抓得住。
        cu0=$(systemctl show -p CPUUsageNSec --value audiod 2>/dev/null | tr -d '\n')
        w0=$(cut -d' ' -f1 /proc/uptime)
        sleep 4
        cu1=$(systemctl show -p CPUUsageNSec --value audiod 2>/dev/null | tr -d '\n')
        w1=$(cut -d' ' -f1 /proc/uptime)
        two=$(awk -v a="$w0" -v b="$w1" -v x="$cu0" -v y="$cu1" 'BEGIN{
            w = b - a; c = (y - x) / 1e9
            if (w <= 0 || c < 0) { exit }            # 量不出来就**不打**（下面按"没测"判）
            printf "%d", 100 * c / w }')
        if [ -z "$two" ]; then
            warn "音频忙占比" "墙钟 ${bp}% · CPU ${cp}% ✓ —— 但**第二条路量不到**（两条路对账没做成）"
        else
            d=$((two > cp ? two - cp : cp - two))
            if [ "$d" -le 10 ]; then
                ok "音频忙占比" "墙钟 ${bp}% · CPU ${cp}%（period=${pu}µs work=${wu}µs）—— ⭐ 两条路对得上（systemd 那条说 ${two}%）"
            else
                no "音频忙占比" "⭐ **两条路对不上**：audiod 自报 CPU ${cp}%，systemd 那条说 ${two}% —— ⛔ 先别信任何一个，去查那把尺子"
            fi
        fi
    fi
else
    note "音频：**本场景没装 audiod** —— 跳过"
fi

if svc_on tofd; then
    [ -s /run/tofd/frame.txt ] && ok "ToF" "有帧" || no "ToF" "/run/tofd/frame.txt 没数据"
else
    note "ToF：**本场景没装 tofd** —— 跳过"
fi

if svc_on camd; then
    cs=$(head -1 /run/camd/status.txt 2>/dev/null)
    # ⭐ 「抓一帧花了多久」——`snap_us` 是 2026-12-08 加的（量不到就什么都不加，⛔ 不编数）
    snapus=$(printf '%s\n' "$cs" | sed -n 's/.*snap_us=\([0-9]*\).*/\1/p')
    snaptxt=""; [ -n "$snapus" ] && snaptxt=" · 抓一帧 $(( snapus / 1000 )) ms"
    case "$cs" in
        *state=never*) ok "摄像头" "还没抓过帧（页面上该是「未接入」—— **那是对的**）" ;;
        *ok=1*)        ok "摄像头" "抓过帧了（$(echo "$cs" | grep -o 'var=[0-9.]*')${snaptxt}）" ;;
        "")            no "摄像头" "/run/camd/status.txt 不存在" ;;
        *)             kv "摄像头" "$cs" ;;
    esac
    # ── ⭐ 帧时间戳（0.1a）：**判它和系统是不是同一把【单调】尺子** ──────────
    #   ⚠️ 为什么这条要紧："给算法用"那条路要**和 IMU/舵机/ToF 联动** ⇒ **时间对齐是地基**；
    #      而墙钟（SystemTime）会被 NTP 跳 ⇒ ⛔ 不能用（🔁 同 trace 那条"绝不用墙钟"）
    #   🧪 判法 = "**两条路对一眼**"：帧的戳 vs `/proc/uptime`
    #   ⚠️ **不能**拿"帧有多旧"当判据（相机放两小时没用，帧当然旧 ✗ 那不是故障）
    #      ⇒ 判的是：**它必须 ≤ 开机以来的秒数 + 60**（采集只可能在开机之后、不可能在未来 ✓）
    #        而墙钟是 17 亿秒 ✗ 远大于 uptime(几十万) ⇒ **一眼逮住** ✓
    fts=$(sed -n 's/.*frame_ts_us=\([0-9]*\).*/\1/p' /run/camd/status.txt 2>/dev/null | head -1)
    if [ -z "$fts" ]; then
        warn "摄像头帧时间戳" "status.txt 里没有 frame_ts_us（这版没带？）⇒ **这一条没测**"
    else
        fu=$(cut -d' ' -f1 /proc/uptime)
        if awk -v f="$fts" -v u="$fu" 'BEGIN{ exit !(f >= 0 && f/1000000 <= u + 60) }'; then
            age=$(awk -v f="$fts" -v u="$fu" 'BEGIN{ printf "%.1f", u - f/1000000 }')
            ok "摄像头帧时间戳" "⭐ 单调时基 ✓（帧比"开机以来"晚/早都在合理范围）· 最近那帧是 ${age} 秒前的"
        else
            no "摄像头帧时间戳" "⛔ 那个戳和系统**不是同一把单调尺子**（${fts}µs ≈ $((fts / 1000000)) 秒，而开机才 ${fu} 秒）—— 会不会是墙钟？"
        fi
    fi

    # ── ⭐ 摄像头【模式】（0.3）：**这台相机现在归谁用** · 降级顺序写着没有 ──────
    #   ⭐ 模式 ∈ {human, algo, both}；⚠️ **降级顺序**是**策略**（不够用时先舍哪条）
    #      —— ⛔ 策略不能空着：空着就等于"到时候随便舍" ✗
    mf=/run/camd/mode.txt
    ms=$(head -1 "$mf" 2>/dev/null)
    if [ -z "$ms" ]; then
        warn "摄像头模式" "没有 mode.txt（这版没带？）⇒ **这一条没测**"
    else
        mmode=$(printf '%s\n' "$ms" | sed -n 's/.* mode=\([a-z]*\).*/\1/p')
        mdeg=$(printf '%s\n' "$ms" | sed -n 's/.* degrade=\([a-z,]*\).*/\1/p')
        msrc=$(printf '%s\n' "$ms" | sed -n 's/.* source=\([a-z]*\).*/\1/p')
        case "$mmode" in
            human|algo|both)
                case "$mdeg" in
                    human,algo|algo,human)
                        ok "摄像头模式" "模式=${mmode}（谁定的：${msrc}）· 降级顺序=${mdeg}（⭐ 不够用时先舍哪个）" ;;
                    *) no "摄像头模式" "⛔ **降级顺序没写/不认识**：${mdeg:-（空）} —— 它是策略，⛔ 不能空着" ;;
                esac ;;
            *) no "摄像头模式" "⛔ 模式不认识：${mmode:-（空）}（只认 human / algo / both）" ;;
        esac
    fi

    # ── ⭐ 摄像头 JPEG（「人看」那条的**成品**，1.1b）─────────────────────
    #   ⚠️ 它是**按需产出**的：开机后没人用过相机 ⇒ 就没有这张图
    #      ⇒ 那时判 **warn（没测）**，⛔ 不是故障（同 P5：拔掉模块要如实说"没有"）
    jf=/run/camd/frame.jpg
    if [ ! -s "$jf" ]; then
        warn "摄像头 JPEG" "还没有 /run/camd/frame.jpg（开机后没人用过相机？）⇒ **这一条没测**"
    else
        jb=$(stat -c %s "$jf")
        jh=$(od -An -tx1 -N2 "$jf" 2>/dev/null | tr -d ' \n')
        je=$(tail -c 2 "$jf" 2>/dev/null | od -An -tx1 | tr -d ' \n')
        jus=$(sed -n 's/.*jpg_us=\([0-9]*\).*/\1/p' /run/camd/status.txt 2>/dev/null | head -1)
        if [ "$jh" = ffd8 ] && [ "$je" = ffd9 ]; then
            if [ -n "$jus" ] && [ "$jus" -gt 100000 ]; then
                no "摄像头 JPEG" "编码 ${jus}µs 超了 100 ms 预算 —— 软件编码不该这么慢（定点 DCT？更小的 scale？）"
            elif [ -n "$jus" ]; then
                ok "摄像头 JPEG" "${jb} 字节（SOI/EOI ✓）· 编码 $((jus / 1000)) ms（预算 100 ms）"
            else
                ok "摄像头 JPEG" "${jb} 字节（SOI/EOI ✓）—— ⚠️ 编码耗时这一栏没读到"
            fi
        else
            no "摄像头 JPEG" "头尾标记不对（${jh}…${je}）—— 这**不是**一张完整 JPEG"
        fi
    fi

    # ── ⭐ 摄像头【待机】那一栏：这个环的账 ─────────────────────────────
    #   ⭐ 判的是什么：低功耗那条准则在模块层的落点。camd 是**按需**守护 ⇒
    #      它 99% 的时间**没人用它** ⇒ **待机时烧多少**才是这个模块的主要账
    #      （P4 那条：「**待机那一条最值钱**」）。
    #   🧪 2026-12-08 实测：**待机 ~6% 的一个核** —— 而且**几乎全是「起进程」的开销**：
    #      · 每 0.5 秒一次 sed（看一眼请求文件有没有新请求）
    #      · 每 0.5 秒一次 sleep（它自己也是 fork+exec，实测 ~13 ms）
    #      ⭐ 这正是 [09-软件架构 · 五] 那条「**能阻塞就别轮询**」的形状：
    #        换成 FIFO/unix socket 上阻塞的 read ⇒ 这两样都没了，待机能到近 0。
    #   ⚠️⚠️ **为什么这条判据住这儿而不是 board/specs/*.spec**：同 audiod ——
    #      spec 吃的是 **trace 信号**，而这几个壳守护没有那个出口（裂缝写在 specs/README）。
    #   ⚠️ `snap=1` 那个标记：**抓帧那一圈的账天然高**（要好几秒）⇒ 不能当待机判 ✓
    lp=$(sed -n 's/.*busy_pct=\([0-9]*\).*/\1/p' /run/camd/loop.txt 2>/dev/null | head -1)
    lcp=$(sed -n 's/.*cpu_pct=\([0-9]*\).*/\1/p' /run/camd/loop.txt 2>/dev/null | head -1)
    lsrc=$(sed -n 's/.*cpu_src=\([^ ]*\).*/\1/p' /run/camd/loop.txt 2>/dev/null | head -1)
    lsnap=$(sed -n 's/.*snap=\([0-9]*\).*/\1/p' /run/camd/loop.txt 2>/dev/null | head -1)
    lw=$(sed -n 's/.*work_us=\([0-9]*\).*/\1/p' /run/camd/loop.txt 2>/dev/null | head -1)
    lper=$(sed -n 's/.*period_us=\([0-9]*\).*/\1/p' /run/camd/loop.txt 2>/dev/null | head -1)
    if [ -z "$lp" ]; then
        warn "摄像头待机占空比" "loop.txt 里没有 busy_pct（刚起？还没到第一次落盘？）⇒ **这一条没测**"
    elif [ "$lsnap" = 1 ]; then
        warn "摄像头待机占空比" "loop.txt 里那一圈**正在抓帧**（账天然高）⇒ 待机那栏**这一回没测到**"
    elif [ "$lp" -ge 50 ]; then
        no "摄像头待机占空比" "墙钟 ${lp}% ≥ 50%（period=${lper}µs work=${lw}µs）—— 待机烧得不正常"
    elif [ -z "$lcp" ]; then
        warn "摄像头待机占空比" "墙钟 ${lp}% ✓ —— 但 **cpu_pct 没量到**（cgroup 读不到？）⇒ CPU 那一半**没测**"
    elif [ -z "$lsrc" ]; then
        no "摄像头待机占空比" "⛔ 它写了个 cpu_pct=${lcp}，却**没说这个数是从哪读的** —— 这种数不许信"
    elif [ "${lsrc##*/}" != "camd.service" ]; then
        no "摄像头待机占空比" "⛔ cpu_pct 是**从「$lsrc」读的** —— 那不是这个服务自己的 cgroup（那是别人的账）"
    elif [ "$lcp" -ge 50 ]; then
        no "摄像头待机占空比" "CPU ${lcp}% ≥ 50%（墙钟 ${lp}% · work=${lw}µs）—— 待机烧得太多了"
    else
        # ⭐⭐ 同一个量换条路再量一遍（同 audiod 那条：见 cmemory/10-决策日志.md 的 D-035）
        cu0=$(systemctl show -p CPUUsageNSec --value camd 2>/dev/null | tr -d '\n')
        w0=$(cut -d' ' -f1 /proc/uptime)
        sleep 4
        cu1=$(systemctl show -p CPUUsageNSec --value camd 2>/dev/null | tr -d '\n')
        w1=$(cut -d' ' -f1 /proc/uptime)
        two=$(awk -v a="$w0" -v b="$w1" -v x="$cu0" -v y="$cu1" 'BEGIN{
            w = b - a; c = (y - x) / 1e9
            if (w <= 0 || c < 0) { exit }
            printf "%d", 100 * c / w }')
        if [ -z "$two" ]; then
            warn "摄像头待机占空比" "墙钟 ${lp}% · CPU ${lcp}% ✓ —— 但**第二条路量不到**（对账没做成）"
        else
            ldiff=$((two > lcp ? two - lcp : lcp - two))
            if [ "$ldiff" -le 10 ]; then
                ok "摄像头待机占空比" "墙钟 ${lp}% · CPU ${lcp}%（period=${lper}µs work=${lw}µs · 一圈的活就是那一两次「起进程」）—— ⭐ 两条路对得上（systemd 那条说 ${two}%）"
            else
                no "摄像头待机占空比" "⭐ **两条路对不上**：自报 CPU ${lcp}%，systemd 那条说 ${two}% —— ⛔ 先别信任何一个，去查那把尺子"
            fi
        fi
    fi
    # ── ⭐ 「盯着看（租约）」这条路径（D-037 第一批）：文件在不在 · 会不会自停 · 帧数对不对 ──
    #   ⭐ 这条路径的两条准则：**事件优先**（有人要才开始）+ **超时兜底**（一定自停）
    #   ⛔ 判的**不是**"服务 active"，是**这一程真的按节奏抓了、而且到点自己停了** ✓
    wf=/run/camd/watch.txt
    ws=$(head -1 "$wf" 2>/dev/null)
    # ⚠️⚠️ **按键【整词】取**（先 `tr ' ' '\n'`，再按**整行**精确匹配）——
    #    原来那种 `sed 's/.*frames=\([0-9]*\).*'` 是**贪婪**的：同一行里只要有
    #    `stream_frames=60`，它就把前面的 `frames=7` **覆盖掉** ⇒ 读成 60 ✗
    #    （🧪 2026-12-08 判据里真栽过一次：报"交付 60 幅"，其实是 7）
    wtok=$(printf '%s\n' "$ws" | tr ' ' '\n')
    wval() { printf '%s\n' "$wtok" | sed -n "s/^$1=//p" | head -1; }
    wfps=$(wval fps); wsecs=$(wval secs); wframes=$(wval frames)
    wleft=$(wval ends_in_s); wreason=$(wval reason)
    case "$ws" in
        "")        warn "摄像头盯着看(租约)" "没有 /run/camd/watch.txt（这条路径没被跑过）⇒ **这一条没测**" ;;
        *reason=never*) warn "摄像头盯着看(租约)" "还没跑过租约 ⇒ **这一条没测**" ;;
        *state=watching*)
            # ⭐ **该停没停**：租约是有期限的，`ends_in_s` 明显过了点还在 watching ⇒ ❌
            #    （⚠️ 留 5 秒余量：判据可能正巧在到期那一刻读）
            # ⚠️⚠️ 两道都要有（🧪 我给自己找的坏版本就是第 1 道溜过去的那种）：
            #   ① **"还剩"不可能大于"总时长"** —— 🧪 坏版本把期限设成"永不"（天文数），
            #      于是它永远在 watching，而 `ends_in_s` 是个巨大的**正数** ⇒ 只看"过期"是抓不到的 ✗
            #   ② 明显过了点还在 watching
            if [ -n "$wleft" ] && [ -n "$wsecs" ] && [ "$wleft" -gt "$wsecs" ]; then
                no "摄像头盯着看(租约)" "⛔ **期限不对**：ends_in_s=${wleft} > secs=${wsecs} —— 还剩比总时长还长，等于**不会自停**"
            elif [ -n "$wleft" ] && [ "$wleft" -lt -5 ]; then
                no "摄像头盯着看(租约)" "⛔ **该自停没自停**：还在 watching，而 ends_in_s=${wleft}（已过期 ${wleft} 秒）"
            else
                ok "摄像头盯着看(租约)" "租约在跑：fps=${wfps} · 已抓 ${wframes} 帧 · 还剩 ${wleft} 秒（⭐ 到点会自停）"
            fi
            ;;
        *reason=timeout*)
            wmode=$(wval mode); wsfps=$(wval stream_fps); wstream=$(wval stream_frames)
            if [ "$wmode" = stream ] && [ -n "$wsfps" ]; then
                # ⭐ **流**那条：判"**真的流起来了**" —— 用**实测到的有效 fps**，
                #    ⛔ 不是请求里那个 fps（对流没有意义）· 下限 5 fps（保守，预期 ~12–17）
                # ⚠️ 下限 **12**：🧪 2026-12-13 实测（每段 50 帧）**16.5–16.8 fps** ⇒ 留余量当回归哨兵
                #    ⛔ 别把它读成"承诺 20" —— 分段设计的**边际上限约 18**（再高要换"整段流"那条路）
                if awk -v f="$wsfps" 'BEGIN{ exit !(f >= 12) }'; then
                    ok "摄像头盯着看(租约)" "⭐ **流起来了**：有效 ${wsfps} fps（原始 ${wstream} 帧档 · 交付 ${wframes} 幅）"
                else
                    no "摄像头盯着看(租约)" "⚠️ **流没流起来**：有效只有 ${wsfps} fps（下限 12）—— 去查那一段"
                fi
            # ⭐ 数帧：期望 ≈ secs × fps（⚠️ 只有"超时自停"才数 —— 人按停本来就该早停）
            else
            wexp=$(awk -v s="$wsecs" -v f="$wfps" 'BEGIN{ printf "%d", s * f }')
            if [ -n "$wexp" ] && [ "$wexp" -gt 0 ] && [ "$wframes" -lt $(( wexp * 7 / 10 )) ]; then
                no "摄像头盯着看(租约)" "自停了，但**抓得太少**：抓了 ${wframes} 帧，期望约 ${wexp}（$(( wexp * 7 / 10 )) 是下限）"
            else
                ok "摄像头盯着看(租约)" "⭐ **到点自停了**：${wsecs} 秒 · ${wfps} fps · 抓了 ${wframes} 帧（期望约 ${wexp}）"
            fi
            fi
            ;;
        *reason=manual*) ok "摄像头盯着看(租约)" "人按停过（抓了 ${wframes} 帧）—— ⚠️ 早停是**对的**，所以不数帧" ;;
        *)               kv "摄像头盯着看(租约)" "$ws" ;;
    esac
else
    note "摄像头：**本场景没装 camd** —— 跳过"
fi

# ⭐ **头部 IMU 没有守护**（读数就在 sysfs 里）⇒ 判据按 **IIO 标准通道**找，⛔ 不认型号
if ls /sys/bus/iio/devices/iio:device*/in_accel_* >/dev/null 2>&1; then
    chan=$(ls /sys/bus/iio/devices/iio:device*/in_accel_x_raw 2>/dev/null | head -1)
    a=$(cat "$chan" 2>/dev/null); sleep 1; b=$(cat "$chan" 2>/dev/null)
    if [ -n "$a" ] && [ -n "$b" ] && [ "$a" != "$b" ]; then
        ok "头部 IMU" "有数且在变（$a → $b）"
    else
        # ⚠️ **不许把"没变"判成故障** —— 板子静止时读数本来就不变，
        #    而"冻住"和"静止"长得一模一样（这一节标题那句话）。
        #    ⇒ 如实说"这条判不了"，⛔ 不猜。
        warn "头部 IMU" "读数是 $a → $b（**没变**）—— 静止和冻住长得一样，这条**判不了**"
    fi
else
    note "头部 IMU：**没有 IIO 加速度通道** —— 本场景没装那个 .ko（跳过）"
fi


hdr "完"
if [ "$bad" = 0 ]; then
    printf '  \033[1m✅ 这张卡起来了，判据全过\033[0m\n'
    echo "  ⚠️ 但——【重启后仍然成立】这条本脚本测不了，要真的重启一次（架构第五节判据 3）"
else
    printf '  \033[1m❌ 有没过的（上面标 ❌ 的）\033[0m\n'
fi
emit_json
exit "$bad"
