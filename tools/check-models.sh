#!/bin/sh
# ⭐ **型号体检**：型号名（芯片/板子的型号）只许出现在**该出现的那一层**。
#
# ── 为什么要有它 ────────────────────────────────────────────────
#   仓库里已经有一条规矩（board/README 〇）：
#       **目录名 = 角色（这个设备是干什么的），型号写在里面。**
#       ✅ `audio/` `camera/` `imu/` `tof/`   ⛔ `tlv320aic3x/` `bmi088/`
#   理由：**换了那颗芯片，名字就开始说谎。**
#   而 09-软件架构 里同一件事又浮出来一次：
#       **能用【标准接口】自描述的，就不要进配置。**
#   🧪 2026-12-04 用户拿这条问了场景文件（`scenarios/*.conf` 里全是型号）——
#      查完发现：**目录名改了，服务名/场景文件漏了**。
#
# ── 哪一层【可以】有型号 ────────────────────────────────────────
#   · `board/<设备>/`       ✅ 这台机器特有的东西，型号本来就是它的事实
#   · `board/machine.conf`  ✅ "这台机器有什么" —— 型号**就是**这个问题的答案
#   · `board/overlays/`     ✅ 设备树，型号是它的语言
#   · 文档（cmemory/ docs/）✅ 讲事实的地方
#   ⛔ `core/` `device/` `services/` `board/scenarios/` —— **一个都不许有**
#      （前三个是"可移植"那一半；场景是"这张卡干什么用"，与型号无关）
#
# 用法：  sh tools/check-models.sh          # 全查（make check 里的那一段）
#         sh tools/check-models.sh -v       # 把命中的行也打出来
set -u
cd "$(dirname "$0")/.." || exit 2

# ⚠️ 型号清单要**手写**吗？—— 不。从【已经存在型号的地方】反推：
#    ① `board/<设备>/` 的目录名与文件名（那些是这台机器的设备）
#    ② `machine.conf` 里出现的型号字面量
#    ⭐ 这样"换一颗芯片"时，清单会**自己跟着变**，不用回来维护第二份。
#    （手写清单会漂 —— 这条这个仓库已经栽过好几次。）
#    ⚠️⚠️ **别改成"扫设备目录的内容"** —— 🧪 2026-12-04 试过，**两次都不行**：
#      ① 按"长相"（`字母+3位数字`）从内容里提 → 清单被污染成 30 个
#         （`sha256` `fcc00000` `x0000` `bmi088build` …）✗
#      ② 而且它**照样漏掉 `vl53l5cx`** —— 那个数字只有 **2 位**（`53`）✗
#         把门槛降到 2 位 → 假阳性爆炸 ✗
#    ⇒ **宁窄不滥**：只从"型号**本来就该在**的那几处"反推，**盲区如实写在下面** ✓
#      （盲区里那些，靠人 + board/README 三·六 的判据兜）
MODELS=$( {
    # ① machine.conf 里的型号（服务行 + 事实行都看）
    grep -oE '[a-z0-9]+[-_][a-z0-9]+' board/machine.conf 2>/dev/null
    # ② board/<设备>/ 的**文件名**（board/README 说允许："名字说得清就行"）
    ls board/*/ 2>/dev/null
    # ③ 内核模块名（.ko）—— 那是内核给的型号
    ls cache/prebuilt/*.ko 2>/dev/null | xargs -r -n1 basename
} | grep -oE '[a-z]+[0-9]{3,}[a-z0-9]*' | sort -u )

[ -n "$MODELS" ] || { echo "  ⚠️ 没推出任何型号（清单提取坏了？）"; exit 0; }

# 只查"可移植那一半" + 场景
SCOPE="core/src device/src services board/scenarios"
VERBOSE=${1:-}

# ⚠️⚠️ **放行测试**（照 check-layers 的规矩）：测试里那些型号是**假数据**
#    （🧪 `webd` 的测试要造一个 IIO 设备，名字就得写一个真的）。
#    实现同它：**从首个 `#[cfg(test)]` 起整段跳过** —— 前提是测试模块在文件末尾。
skip_tests() { # 读文件路径，吐"行号:内容"，测试段直接不吐
    awk '/#\[cfg\(test\)\]/ {exit} {print FILENAME":"FNR":"$0}' "$1"
}

bad=0
for m in $MODELS; do
    hits=""
    for f in $(find $SCOPE -type f \( -name '*.rs' -o -name '*.conf' -o -name '*.sh' -o -name '*.service' \) 2>/dev/null); do
        h=$(skip_tests "$f" | grep -iE "(^|[^a-z0-9])$m([^a-z0-9]|$)" \
            | grep -vE ':[[:space:]]*(#|//)')   # 注释放行（解释"为什么"是好习惯）
        [ -n "$h" ] && hits="$hits$h
"
    done
    [ -z "$hits" ] && continue
    bad=$((bad + 1))
    echo "  ⛔ 型号「$m」出现在不该出现的地方："
    printf '%s\n' "$hits" | grep . | sed 's/^/       /'
done

if [ "$bad" = 0 ]; then
    echo "  ✅ 干净：型号只出现在 board/machine.conf · board/<设备>/ · overlays · 文档里"
    echo "     ⭐ 型号清单是**反推**的（从上面那几处），共 $(printf '%s' "$MODELS" | wc -w) 个："
    printf '%s\n' "$MODELS" | grep . | tr '\n' ' ' | fold -s -w 100 | sed 's/^/       /'
    echo
    echo "     ⚠️ **盲区**：只在场景里出现、别处都没有的型号，这份清单抓不到 ——"
    echo "        所以「名字像不像型号」这件事**最终还得靠人**（判据见 board/README 三·六）。"
else
    echo "  ⛔ 有 $bad 个型号越层了"
    echo "     ⭐ 判据：「换掉它的时候，该改哪一层？」—— 带型号的都属【机器层】"
    echo "        场景只该挑【角色】（board/README 三·六）"
    exit 1
fi
