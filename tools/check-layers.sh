#!/bin/sh
# 分层体检：**事实对象只许出现在它该在的层**
#
#   sh tools/check-layers.sh
#
# ── 为什么要它 ──────────────────────────────────────────────────
#   分层的判据是【变化源】。而"变化源"守不守得住，取决于**事实有没有越层**：
#     · 芯片名住在 `core/`     → 换个传感器就得改 `core`
#     · 芯片名住在 `services/` → 换个摄像头就得改网页
#   ⚠️ 两条都是边界破了，而**"边界破没破"靠自觉守不住** —— 已经漏过：
#      `core/src/panel.rs` 里写着 "HAT（i2c-2 / i2c-3）" · "舵机总线（ttyS2）"，
#      `services/webd` 里写死 `bmi088-accel` / `bmg160` / `imx219`。
#   → 所以做成机械检查（同 `check-portability.sh` 那套思路）。
#
# ── 三条规矩 ────────────────────────────────────────────────────
#   A. `core/`     代码里**一个平台事实都不许有**（它要跨设备、跨平台）
#   B. `services/` 代码里不许有**芯片/型号/板名** —— 要读就**从配置读**
#   C. **依赖方向**：`core` ⊥ 一切 · `device` ⊥ `services` · `webd` ⊥ `device`
#
# ⚠️ 宽严：**注释和测试放行**（在注释里解释"为什么阈值是 60 °C"是好事，不是越层）。
#    实现：去掉行内注释 + 从首个 `#[cfg(test)]` 起整段跳过。
#    ⚠️ 前提是**测试模块在文件末尾**（本仓现在都满足；哪天放到中间会漏检）。
#
# 🔁 它和 `check-portability.sh` 的分工：
#    · `check-portability` 问"这个平台事实**可不可覆盖**"
#    · 本脚本问"这个事实**该不该出现在这一层**"

set -u
cd "$(dirname "$0")/.."

# 芯片 / 型号 / 板名 —— 换了硬件就变
FACTS="tlv320aic3x aic3104 aic8800 bmi088 bmg160 imx219 imx477
       vl53l5cx vl53l8cx rk3566 rk3568 rk3588 rockchip hd1910 fusb302 rk817 syr827"
# 平台特有的**设备名 / 总线名** —— `core` 里连这个都不许有（它压根不该碰 I/O）
PLATFORM="/dev/ttyS /dev/i2c- /dev/video /dev/snd/pcm ttyS i2c- plughw:"

bad=0

# $1=目录 $2=这条规矩叫什么 $3=token 列表（**按空格切**）
check_dir() {
    for tok in $3; do
        scan_dir "$1" "$2" "$tok"
    done
}

# 扫【一个】token —— ⚠️ 单独一个函数，因为**token 可以带空格**（例：`Radxa Zero 3w`）：
#   上面那层是按空格切的 ⇒ 一个带空格的名字会被切成三段、**每段单独去查** ✗（B2 那条要用它）
# $1=目录 $2=这条规矩叫什么 $3=**一个** token
scan_dir() {
    dir="$1"; label="$2"; tok="$3"
    files=$(find "$dir" -name '*.rs' 2>/dev/null)
    [ -n "$files" ] || return 0
    hits=$(printf '%s\n' $files | xargs awk -v tok="$tok" '
        # ⚠️⚠️ `FNR == 1` 这一行**不能少**：awk 的变量**跨文件不清零** ——
        #    少了它，第一个带 `#[cfg(test)]` 的文件会把**后面所有文件**都跳掉
        #    （🧪 踩过：core/src/lib.rs 里有测试 → panel.rs 整份被跳过 → 假"干净"）
        FNR == 1 { t = 0 }
        /#\[cfg\(test\)\]/ { t = 1 }
        t { next }
        {
            line = $0
            sub(/\/\/.*$/, "", line)          # 去掉注释（// · /// · //! 都算）
            if (index(tolower(line), tolower(tok)) > 0)
                printf "        %s:%d: %s\n", FILENAME, FNR, $0
        }')
    if [ -n "$hits" ]; then
        printf '  ⛔ %s 里出现了不许写死的「%s」：\n' "$label" "$tok"
        printf '%s\n' "$hits"
        bad=1
    fi
}

echo "== 分层体检：事实对象只许出现在它该在的层 =="
echo "   （注释与测试放行 —— 它们解释「为什么」，不算越层）"
echo

echo "── A · core/ 里一个平台事实都不许有 ──"
check_dir core/src "core" "$FACTS $PLATFORM"
[ "$bad" = 0 ] && echo "  ✅ 干净"

before=$bad
echo
echo "── B · services/ 里不许有芯片/型号/板名 ──"
echo "   （要读设备名就**从配置读** —— 见 board/machine.conf 的 drop-in 机制）"
check_dir services "services" "$FACTS"
[ "$bad" = "$before" ] && echo "  ✅ 干净"

before=$bad
echo
echo "── B2 · services/ 里也不许出现【这台机器的显示名】──"
echo "   （值从 board/machine.conf 的 machine.name 读 —— 一份数据两处用）"
#   ⚠️ 为什么单列一条：B 那条的 token 表是**芯片 / 型号** ⇒ ⛔ 它**抓不到"给人看的名字"** ✗
#      🧪 活证据：services/webd/src/render.rs 原先把板名「Radxa Zero 3w」**写死**在网页副标题上，
#         而 B 条一直是绿的 —— 2026-12-15 `SuperDuck` 的回传单把它抓出来（[D-049] §1.5）
MNAME="$(sed -n 's/^machine\.name *= *//p' board/machine.conf 2>/dev/null | head -1)"
if [ -z "$MNAME" ]; then
    echo "   ⚠️ machine.conf 里没有 machine.name ⇒ 这条**跳过**（⛔ 不编一个名字去查）"
else
    scan_dir services "services" "$MNAME"
    [ "$bad" = "$before" ] && echo "  ✅ 干净"
fi

echo
echo "── C · 依赖方向 ──"
# 打印某个 Cargo.toml 的 dependencies 段里的 path 依赖
deps_of() {
    awk '/^\[dependencies\]/{f=1;next} /^\[/{f=0} f' "$1" 2>/dev/null \
        | grep -o 'path *= *"[^"]*"' | sed 's/.*"\(.*\)".*/\1/'
}
dep_bad() { printf '  ⛔ %s\n' "$1"; bad=1; }

d_core=$(deps_of core/Cargo.toml)
[ -z "$d_core" ] || dep_bad "core 有依赖了（$d_core）—— 它必须是零依赖：它连设备都不该知道"

for c in device services/robotd services/servoprobe services/webd; do
    d=$(deps_of "$c/Cargo.toml")
    for x in $d; do
        case "$c:$x" in
            device:../core) ;;
            services/*:../../core|services/*:../../device) ;;
            *) dep_bad "$c 依赖了 $x —— 方向反了（允许的只有：device→core · services→core/device）" ;;
        esac
    done
done

# ⭐ 这条是分层做成了的**最硬证据**：网页控制台碰不到设备层
if deps_of services/webd/Cargo.toml | grep -q 'device'; then
    dep_bad "services/webd 依赖了 robot-device —— 它不该碰设备（只读 /run 和 /proc /sys）"
fi
[ "$bad" = 0 ] && echo "  ✅ 方向对：core ⊥ 一切 · device → core · services → core/device（而 webd 只到 core）"

echo
if [ "$bad" = 0 ]; then
    echo "  结论：✅ 三条都过"
else
    echo "  ⚠️ 有越层。修法："
    echo "     · core 里的显示名/标签 → 只给**抽象名**，具体总线号由**数据字段**带（面板里本来就有 bus=）"
    echo "     · services 里的设备名 → 走 **machine.conf 的 drop-in**（机制已经有，不用发明）"
    exit 1
fi
