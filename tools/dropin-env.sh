# tools/dropin-env.sh —— 把 machine.conf 的「环境变量列」变成 systemd 的 `Environment=` 行
#
# ⭐ **这条规则被踩过两次**，所以单独成文、一处定义（`sh` 里 `. 它` 就能用）。
#
# ── 为什么它不平凡 ────────────────────────────────────────────────
#   machine.conf 里写成 `K=V K2=V2 …`（空格分隔），但两头的需求**正好相反**：
#
#   · **多变量**（`A=1 B=2`）→ 必须【逐条】加引号。
#     整条只加一对引号 `Environment="A=1 B=2"` 会被 systemd 当成**一个**赋值
#     （引号保护里面的空格）→ A 的值变成 `1 B=2` ✗
#     🧪 2026-12-02 在 tofd 上实测栽过：4 个变量被并成一个，bus 拿到了整串
#
#   · **单变量但值里有空格**（`IDS=20 21 22`）→ 必须【整条】只加一对引号。
#     逐条加引号 `Environment="IDS=20" "21" "22"` 里，后三个**不是合法赋值**
#     → systemd **只认第一个，其余静默丢掉** ✗
#     🧪 2026-12-03 在**真卡**上抓到：新烧的卡舵机面板只剩 **1 台**
#     ⚠️⚠️ 而它**只在 journal 里抱怨一句**（`Invalid environment assignment`）——
#        没人看 → 表面上"一切正常"（那条记录见 cmemory/16-待你验证.md）
#
#   ⭐ 一条规则同时满足两种：**含 `=` 的词开始一条新赋值；不含 `=` 的是上一条值的延续。**
#      → `IDS=20 21 22` 是一条；`A=1 B=2` 是两条。
#
# ⛔ **别图省事写成** `printf "$(printf … | sed 's/…/" "\1/g')"` ——
#    **双引号里嵌 `$( )`、`$( )` 里再带引号的 sed 脚本**，dash **解析不了**
#    （🧪 实测 `Unterminated quoted string`）。展开成 for/case 最稳。
#
# ── 用法 ────────────────────────────────────────────────────────
#   . "$ROOT/tools/dropin-env.sh"
#   dropin_environment "$ENVS"        # → 打一整行 `Environment="…" "…"`

dropin_environment() {
    printf 'Environment='
    _o=''
    for _kv in $1; do
        case "$_kv" in
            *=*) [ -n "$_o" ] && printf '"%s" ' "$_o"; _o="$_kv" ;;
            *)   _o="$_o $_kv" ;;
        esac
    done
    [ -n "$_o" ] && printf '"%s" ' "$_o"
    printf '\n'
}
