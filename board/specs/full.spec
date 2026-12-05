# 场景 full（完整调试平台）的**时序判据** —— "跑起来要满足什么"
#
# ⚠️ 现在 robotd 是【监控模式】（200 ms/拍）⇒ 下面按 200 ms 写。
# ⭐ **控制模式落地那天，把 period 那条收紧成 min_us=18000 max_us=20000**（20 ms 预算）——
#    判据跟着代码一起改，别指望"记得当时说要 ≤20 ms"。
#
# ⚠️ 这一份**只判机器人自己**（不判板子/链路）；
#    板子那半在 `make verify`（13 条 · 见 tools/verify-card.sh）。

# ── 节拍 ──────────────────────────────────────────────────────────
exists          tick  min_count=10            name=拍数够（至少 10 拍）
period          tick  min_us=180000 max_us=220000  name=节拍在 180~220ms（监控模式 200ms）

# ── 每一拍的量（µs）——
#    ⭐ 单位是 µs：`max_us=100000` 就是"任何一段都不许超过 100 ms"
period          work_us min_us=0 max_us=100000  name=每拍干活不超过 100ms
period          read_us min_us=0 max_us=100000  name=每拍读总线不超过 100ms

# ── 状态（⭐ 这两条是"别把故障当正常"那条的落点）────────────────────
signal_at_event tick  all_missing equals=0    name=没有整拍失败
signal_at_event tick  release     equals=0    name=没有触发卸力（没有控制环时恒 0）

# ⚠️ 下面这些**现在不判**（结构上是 0，等控制模式落地再打开）：
#   sequence        tick  period_us within_us=100000 allow_truncated_tail=yes
#   signal_at_event tick  writes equals=10      # 每拍该下发 10 台
