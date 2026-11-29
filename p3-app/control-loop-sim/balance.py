#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
最小平衡仿真 —— 追问「控制环该多快？」

【第一版错在哪】
  第一版模型里没有任何持续扰动：控制器把 θ 压到 0 之后，就永远停在 0。
  于是所有 ≥20 Hz 的配置 RMS 都是 0.00000 —— 指标分辨不出差别。
  也就是说：**没有扰动时，20 Hz 都是过剩的。**

  这印证了一件事：**「该多快」不是从模型单独推出来的，而是由「要拒绝什么扰动」
  和「留多少余量」决定的。** 所以这一版加了两个东西：
     - 周期性外力矩扰动（像走路时的晃动 / 有人推）
     - 角度测量噪声

模型：力矩驱动的倒立摆（杆铰支在底部）
  θ̈ = A·sinθ + B·u − d·θ̇ + w        w = 扰动
  A = 3g/(2l)   B = 3/(ml²)          线性化后不稳定极点 p = √A

⚠️ 这个模型**故意很小**，它的局限（正因如此才必须上真机）：
   - 力矩模式；真舵机是位置模式，内部还有一层闭环
   - 没有腿的几何 / 脚踝 / 落地冲击 / 摩擦
   - 没有总线传输时间（真机上"写 15 个舵机"本身就要几百 µs ~ 毫秒）
   - 扰动是我**编的**，真机上的扰动谱要实测
"""

import math
import random

# ── 物理参数（鸭子的量级：~0.8 kg，~0.25 m）────────────────────
m, l, g, d = 0.8, 0.25, 9.81, 0.5
A = 3 * g / (2 * l)
B = 3 / (m * l * l)
p_unstable = math.sqrt(A)
tau_ms = 1000.0 / p_unstable

# ── 控制器：PD + 力矩饱和 ─────────────────────────────────────
Kp, Kd = 4.0, 0.4
U_MAX = 0.6                 # 力矩上限 —— 有上限才谈得上"余量"

# ── 扰动：周期性外力矩 + 测量噪声 ─────────────────────────────
DIST_AMP, DIST_HZ = 0.50, 2.0     # 0.5 N·m 的晃动，2 Hz
NOISE = 0.004                     # 角度噪声 rad ≈ 0.23°

FALL_RAD = 0.6                    # 超过它算摔倒


def controller(theta_meas, omega):
    u = -(Kp * theta_meas + Kd * omega)
    return max(-U_MAX, min(U_MAX, u))


def run(T_ctrl, dt=0.0002, T_end=6.0, delay=0.0, jitter=0.0, seed=0):
    rnd = random.Random(seed)
    theta, omega, t, u = 0.05, 0.0, 0.0, 0.0
    next_ctrl = 0.0
    pending = []
    samples, mx = [], 0.0
    fell = False

    while t < T_end:
        # ① 到点就"算一次"，安排在 delay 之后生效
        if t >= next_ctrl - 1e-12:
            meas = theta + rnd.gauss(0.0, NOISE)
            pending.append((t + delay, controller(meas, omega)))
            period = T_ctrl + (rnd.gauss(0.0, jitter) if jitter else 0.0)
            next_ctrl += max(period, dt)

        # ② 让到点的计算结果生效
        while pending and pending[0][0] <= t:
            u = pending.pop(0)[1]

        # ③ 物理积分（含扰动 w）
        w = DIST_AMP * math.sin(2 * math.pi * DIST_HZ * t)
        alpha = A * math.sin(theta) + B * u - d * omega + B * w
        omega += alpha * dt
        theta += omega * dt
        t += dt

        if t > 1.5:                      # 跳过瞬态
            samples.append(abs(theta))
        mx = max(mx, abs(theta))
        if abs(theta) > FALL_RAD:
            fell = True
            break

    rms = math.sqrt(sum(s * s for s in samples) / len(samples)) if samples else float("nan")
    return fell, mx, rms


def row(label, fell, mx, rms):
    if fell:
        print(f"  {label:<26}{'摔倒 ✗':<10}{'—':>10}{'—':>12}")
    else:
        print(f"  {label:<26}{'稳住 ✓':<10}{mx:>10.4f}{rms:>12.5f}")


print("=" * 78)
print("物理与扰动")
print("=" * 78)
print(f"  不稳定极点 p = √A = {p_unstable:.2f} rad/s  → 自然时间常数 τ ≈ {tau_ms:.0f} ms")
print(f"  → 单靠物理只能推：控制周期应 ≲ {tau_ms/10:.0f} ms（量级下界）")
print(f"  扰动：周期性外力矩 {DIST_AMP} N·m @ {DIST_HZ} Hz + 测量噪声 {NOISE} rad")
print(f"  力矩上限 U_MAX = {U_MAX} N·m   ← 有上限才谈得上「余量」")
print(f"  ⚠️ 扰动是我编的。真机上要拒绝什么扰动，需要**实测**。")
print()

print("=" * 78)
print("实验 1 · 只改控制频率（扰动与噪声相同）")
print("=" * 78)
print(f"  {'控制频率':<26}{'结果':<10}{'最大|θ|':>10}{'稳态RMS':>12}")
for hz in [5, 10, 20, 50, 100, 250]:
    fell, mx, rms = run(1.0 / hz, seed=1)
    row(f"{hz} Hz  (周期 {1000/hz:.0f} ms)", fell, mx, rms)
print("  ↑ 这是「能看得出来」的曲线：太慢会摔，快到某个程度就不再明显改善")
print()

print("=" * 78)
print("实验 2 · 50 Hz 固定，只改【每次计算+发包耗时】")
print("=" * 78)
print(f"  {'每次计算耗时':<26}{'结果':<10}{'最大|θ|':>10}{'稳态RMS':>12}")
for delay_ms in [0, 2, 5, 8, 11, 14]:
    fell, mx, rms = run(0.020, delay=delay_ms / 1000.0, seed=1)
    row(f"{delay_ms} ms (占预算 {delay_ms/20*100:.0f}%)", fell, mx, rms)
print("  ↑ 同一个周期，算得越慢 → 反馈越晚 → 余量被吃掉")
print()

print("=" * 78)
print("实验 3 · 50 Hz 固定，只加【周期抖动 σ】")
print("=" * 78)
print(f"  {'周期抖动 σ':<26}{'结果':<10}{'最大|θ|':>10}{'稳态RMS':>12}")
for jit_ms in [0, 2, 4, 6, 8]:
    fell, mx, rms = run(0.020, jitter=jit_ms / 1000.0, seed=1)
    row(f"±{jit_ms} ms", fell, mx, rms)
print("  ↑ 平均周期没变，只是尾部变长 —— 这正是「平均好看，长尾吓人」")
print()

print("=" * 78)
print("这三个实验说明了什么、又说明不了什么")
print("=" * 78)
print("""
  说明了：
    · 频率太慢 → 拒绝不了扰动 → 摔。（这条物理上必然）
    · 同一个周期下，「计算耗时」和「抖动」是**从同一个预算里扣**的。
    · 所以真机上要保证的不是"平均 20 ms"，而是"**最坏那一拍还有多少余量**"。

  说明不了（这就是为什么必须上真机）：
    · 这里 20 ms 早就够用 —— 但我**编的扰动**只有 2 Hz。
      真机上要拒绝的扰动谱（落地冲击、地面不平、被推）**宽得多**，必须实测。
    · 这里是**力矩**模式；真舵机是**位置**模式 + 内部闭环，
      而且 15 个舵机的**总线时间**本身就占掉几百 µs ~ 毫秒。
    · 这里的算力是"模拟的延迟"；真机上的推理耗时、抖动、长尾都要**量**。

  真机上要量三个数：
    robotctl monitor  →  loop.hz（达成频率）、missed（漏拍）
    然后看**最大周期**和**抖动的尾巴**，而不是只看平均。
""")
