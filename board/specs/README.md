# `board/specs/` —— **时序判据**（一张卡"跑起来要满足什么"）

> ⭐ 一句话分工：**`board/scenarios/<名字>.conf` 说"这张卡装什么" ·
> 本目录 `<名字>.spec` 说"装完了要满足什么"**。
>
> ⛔ **为什么必须两边一起改**：需求变了（比如"控制拍要 ≤20 ms"），
>    **判据也得跟着变** —— 放在一起，改的时候**看得见它**；
>    散在别处就会变成"我记得当时说要 ≤20 ms"（同 [11-当前焦点] 那条：
>    **过期的手写状态比没有更坏**）。

## 怎么用

```bash
make loop S=full          # ⭐ 闭环入口：静态 → 出包 → OTA → 真机 → 时序（拿的就是这份 spec）
# 或者只跑时序那一段：
python3 tools/trace-pull.py <板子> --out /tmp/t.words
cargo run -p robot-core --example trace-dump -- /tmp/t.words /tmp/t.vcd board/specs/full.spec
#   ↑ 退出码：0 全过 · 1 有判据不过 · 2 用法错 · 3 判据拆不出来
```

## 判据文件怎么写（四种，`#` 是注释）

```text
exists          <信号> [min_count=N]          出现过至少 N 次
period          <信号> min_us=A max_us=B      周期落在 A~B
sequence        <何时> <应当出现> within_us=N [allow_truncated_tail=yes]
signal_at_event <事件> <信号> equals=V        事件那一刻，那根信号等于 V
```
⚠️ `name=` **吃掉这一行剩下的全部**（它是给人看的标签，**放最后**）。

## 信号名怎么找

⭐ **叶名和全路径都认**：`tick` ＝ `loop.ts.tick` ＝ `robotd.loop.ts.tick`
（现在有哪些信号：`tick` · `period_us`/`work_us`/`read_us`/`calc_us`/`write_us`/`idle_us` ·
`all_missing`/`release`/`suspended` · `writes`/`missed` · `suspend_ms` —— 见 [方案 §3.1]）

⛔ **信号名写错 ⇒ 判「失败」**（不是跳过）—— **"没测"和"通过"是两件事**。

## ⚠️⚠️ 一条裂缝：**本目录只吃【trace 信号】**—— 而**不是每个守护都出得了 trace**

（2026-12-08 写下来的。⛔ 不是"忘了"，是**现在只能这样**：两个读者，两份数据。）

| 谁 | 出 trace 吗 | 它的**时序**判据现在住哪 |
|---|---|---|
| `robotd` | ✅ 会记（`core::trace` 那 13 根 + VCD 出口）| **本目录的 `*.spec`** |
| `audiod` · `tofd` · `camd`（bash 壳守护）| ⛔ **没有那个出口** | `tools/verify-card.sh`（读它们的**状态文件**）|

⭐ **判据分成两处的道理**（不是随手放）——看它**需要什么样的数据**：

| 要看什么 | 需要的数据 | 住哪 |
|---|---|---|
| 周期 /**抖动** / **最坏那一拍** | **一拍一拍**的一串 | `.spec`（trace 是逐拍的）|
| **忙占比**这种"**每圈一个数**" | 状态文件里那一行 | `verify-card.sh` |

⇒ **两条出路**（选一条，⛔ 别让它烂着）：
1. ⭐ 给壳守护**开 trace 出口**（写同一套 12 字节记录）⇒ 判据搬回本目录，和 robotd 一套；
2. 或者**承认这个分工**：凡"只看一个数"的住 `verify-card.sh`，凡"要看一拍一拍"的住这儿 ——
   那**每加一条判据就得说清它为什么住那边**。

⚠️ **顺带一条纪律**：判据**条数**别抄文档（🧪 那几个数（12/13/16/17）已经互相打架过）——
   数以板上那次 `RS_JSON=1` 的输出为准（2026-12-08 实测 `full` 那张卡 = **19 条**）。
