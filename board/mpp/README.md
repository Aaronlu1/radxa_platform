# mpp —— Rockchip 媒体处理库（VPU **用户态**）

> **这块板的事实**：`rk3566` 的硬编是 **`VEPU541`**（H.264/H.265），硬解是 `rkvdec2`。
> 内核那侧**已经全在**（`mpp_service` 驱动 probe 成功 ✓）—— 缺的从来只是**用户态那半边** ✓
> ⭐ 位置说明：它是**这台机器的外设事实**（换芯片族就得重做），所以按 [board/README](../README.md) 的规矩放这儿 ✓

## ⚠️ 两条这个仓库已经栽过（或差点栽）的前提

1. **权限**（⭐ 已经修好并进场景包 ✓）：
   `/dev/dma_heap/*` 和 `/dev/mpp_service` 在这套镜像上都是 **`crw------- root root`** ✗
   ⇒ 非 root 用户**打不开** ⇒ 见 [board/udev/99-dma-heap-group.rules](../udev/99-dma-heap-group.rules) ✓
   ⚠️ **它们是两个节点、两个子系统**（`dma_heap` / `mpp_class`）—— 修了一个会以**另一个错误**再出现 ✗
2. **这台板子拿不到源码**：`github.com` 从**板上**直接超时 ✗（`code=000`）
   ⇒ ⛔ 所以**不能**写成"板上 git clone"那种脚本 —— **必须两段式**：宿主机取、送上去编 ✓
   （🔁 同 `board/audio` `board/imu` 那条：**源码不在仓库里，脚本去钉 tag/sha 拉** ✓）

## 🧪 已经量到的事实（2026-14，都是真跑出来的）

| 问 | 答 |
|---|---|
| 版本 | 项目自称 **`1.3.10`** ⚠️ **但它不是 tag**（`refs/tags/1.3.10` = **404** ✗）⇒ 配方**只能钉 sha** |
| 用的那个 sha | ⭐ **`9b56348cc61393c84662e6d6dd78feae67773a36`**（`develop` 分支，2026-12-14 取的）|
| 编（板上 · 4 核）| cmake **一次过** ✓（识别 ARMv8 ✓ · ⭐ **连 libdrm 都不要** ✓）· `cmake --build -j4` **退出码 0** ✓ |
| 编出来什么 | `librockchip_mpp.so` / `.so.1` / `.so.0` + `mpi_enc_test` / `mpi_dec_test` + `rockchip_mpp.pc` ✓ |
| ⭐ **硬编 320×240 H.264** | **317–538 fps**（**1.8–3 ms/帧**）—— 对照「人看」那条软件 JPEG 的 **14.7 ms/张** ⇒ 快 ~5–8× ✓ |
| ⭐ **硬编 1080p H.264** | **39 fps**（**25.6 ms/帧**）✓ |
| 编码器是哪颗 | `hal_h264e_vepu541` ✓（日志里它自己报的 ✓）|
| ⚠️ 那两栏 `bps` / `psnr` | **没有意义** ✗ —— 输入是 `head -c … /dev/urandom`（**随机噪声** ⇒ 天然不可压 ✓）⇒ **只有帧率可信** ✓ |

## 怎么重建（**两段式** —— 照真跑过的那条，⛔ 别自己发明）

### ① 宿主机（WSL）取源码 + 钉 sha

```sh
git clone --depth 1 --branch develop https://github.com/rockchip-linux/mpp /tmp/mpp
git -C /tmp/mpp rev-parse HEAD          # ⭐ 把 sha 记下来 —— 配方钉的是它
tar czf cache/_scratch/mpp.tgz -C /tmp/mpp .
```

⚠️ **为什么用浅克隆、⛔ 不用 codeload 的 tarball**：tarball 里**没有 VCS 信息**，
编出来的库会把版本串成 **`"unknown mpp version for missing VCS info"`** ✗
（那个 `MPP_VERSION` 是运行时 `show_mpp_version()` 会报出来的东西 ✓ —— 别让它变成"unknown" ✓）
⚠️ **很慢**：🧪 4.06 MB 花了 **166 秒**（**25.6 kB/s** ✗）—— github 那条路本身就被限得很死 ✓

### ② 板上编 + 装

```sh
sudo apt-get install -y --no-install-recommends g++ cmake ninja-build pkg-config
cmake -S <源码目录> -B /home/k/mpp-build -DCMAKE_BUILD_TYPE=Release
cmake --build /home/k/mpp-build -j"$(nproc)"
# 装（⚠️ 目标目录还没定 —— 见下面"还没做的"）
```

## ⏳ 还没做的（**"进卡"那半**）

- ⚠️⚠️ **这个库还没进卡**：`cache/prebuilt/` 里**没有它** ✗
  （对照：`librknnrt.so` **在** `cache/prebuilt/` ✓ —— 但 ⭐ **没有任何场景的 `tools=` 列出它** ✗
   ⇒ 也就是说 **NPU 那套"第三方库怎么进卡"我还没找到现成机制** ✓ 这点我不编 ✓）
  ⇒ ② 本体做出来那一天，得先把"**第三方 `.so` 怎么进场景包**"这条定下来 ✓
- ⏳ **② 本体**（把这条硬编路接进 camd / webd 的对外形状）还没做 ✓
- ⚠️ 同一类还漏着的设备：**`/dev/rga` 仍是 `crw------- root root`** ✗
  （② 的**编码**不用它 ✓，但 **2.2 双流/缩放**要它 ✓）⇒ 到那一步再补一条规则 ✓
