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
