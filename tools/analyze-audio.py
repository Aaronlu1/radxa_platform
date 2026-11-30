#!/usr/bin/env python3
"""在【宿主机】上分析一段 WAV：电平和"某个频率上有没有东西"。

    python3 tools/analyze-audio.py probe-loop.wav 880

为什么要有它：**听不见的时候，"有没有那根谱线"是可以算出来的。**
这正是本项目反复用的那类判据 —— 「已知答案 / 已知因果」，而不是"看起来在跑"。

算的是 **Goertzel**（单个频率的 DFT）：只要一个频点的幅度，不必做整段 FFT。
⭐ 顺便这也是以后"回环自检按钮"要用的同一个算法 —— 所以它是个前哨，不是一次性脚本。

⚠️ 它是**零依赖**的（只用标准库 wave + math）——
   和 webd"零外部依赖"是同一个取舍：**别为了一个频点去引 numpy。**

判读（脚本会把结论直接打出来，不用你自己算）：
  · 回环录音里 880 Hz 的幅度 **远高于** 邻近频点 → 扬声器确实出声了
  · 两者差不多 → **这次没测到**（⚠️ 不等于扬声器坏了 —— 机器人是拆开的，
    喇叭可能没接/被挡住）
"""

import math
import struct
import sys
import wave


def read_wav_mono(path: str):
    """读 WAV，返回 (采样率, 单声道浮点样本)。

    ⚠️ 立体声要**先混成单声道**：这块 HAT 的 mic 只接在**右声道**上
       （见架构文档 F.12），只看左声道会录到一片 0 —— 那是"看着有文件、其实没信号"。
    """
    with wave.open(path, "rb") as w:
        rate = w.getframerate()
        ch = w.getnchannels()
        width = w.getsampwidth()
        raw = w.readframes(w.getnframes())
    if width != 2:
        raise SystemExit(f"只支持 16 位 WAV，这个是 {width * 8} 位")
    n = len(raw) // 2
    vals = struct.unpack("<%dh" % n, raw[: n * 2])
    if ch == 1:
        return rate, [float(v) for v in vals]
    # 多声道 → 取平均（不是取某一个声道）
    mono = []
    for i in range(0, n - ch + 1, ch):
        mono.append(sum(vals[i : i + ch]) / ch)
    return rate, mono


def goertzel(samples, rate: int, freq: float) -> float:
    """单个频点的幅度（等效于 DFT 那一个 bin 的模）。"""
    n = len(samples)
    if n == 0:
        return 0.0
    k = 2.0 * math.pi * freq / rate
    coeff = 2.0 * math.cos(k)
    s0 = s1 = s2 = 0.0
    for x in samples:
        s0 = x + coeff * s1 - s2
        s2, s1 = s1, s0
    real = s1 - s2 * math.cos(k)
    imag = s2 * math.sin(k)
    return math.hypot(real, imag) / (n / 2.0)


def rms(samples) -> float:
    if not samples:
        return 0.0
    return math.sqrt(sum(x * x for x in samples) / len(samples))


def dbfs(v: float) -> float:
    return 20.0 * math.log10(v / 32768.0) if v > 0 else -99.0


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    path = sys.argv[1]
    freq = float(sys.argv[2]) if len(sys.argv) > 2 else 880.0

    rate, mono = read_wav_mono(path)
    secs = len(mono) / rate if rate else 0.0
    print(f"文件：{path}")
    print(f"采样率 {rate} Hz · {len(mono)} 个样本 · {secs:.1f} 秒")
    print()

    r = rms(mono)
    peak = max((abs(x) for x in mono), default=0.0)
    print("── 整体电平 ──")
    print(f"  RMS  {r:8.1f}  ({dbfs(r):+.1f} dBFS)")
    print(f"  峰值 {peak:8.1f}  ({dbfs(peak):+.1f} dBFS)")
    if r < 1.0:
        print("  ⚠️ 几乎是直流/静音 —— 这个文件里没有可听的东西")
    print()

    # 目标频点 vs 邻近频点（±55 Hz 和 ±110 Hz）—— 邻近的当"本底"
    print(f"── {freq:.0f} Hz 上有没有东西 ──")
    target = goertzel(mono, rate, freq)
    neigh = [
        goertzel(mono, rate, freq + d) for d in (-110.0, -55.0, 55.0, 110.0)
    ]
    base = sum(neigh) / len(neigh)
    print(f"  {freq:.0f} Hz 幅度   {target:9.1f}")
    print(f"  邻近频点本底      {base:9.1f}")
    if base > 0:
        ratio = target / base
        print(f"  高出本底          {ratio:9.2f} 倍")
        if ratio > 20:
            print(f"  ✅ **听到了 {freq:.0f} Hz** —— 扬声器确实出声了（高出本底 {ratio:.0f} 倍）")
        elif ratio > 3:
            print(f"  ⚠️ 有一点，但不多（{ratio:.1f} 倍）—— 可能很轻，或者只是噪声里碰巧")
        else:
            print(f"  ❌ **这次没测到 {freq:.0f} Hz** —— 注意：这【不等于扬声器坏了】")
            print("     （机器人是拆开的，喇叭可能没接 / 被挡住 / 音量被静音开关关着 ——")
            print("      见架构文档 F.11：LOP 那个静音开关会【静默地】把声音关掉）")
    return 0


if __name__ == "__main__":
    sys.exit(main())
