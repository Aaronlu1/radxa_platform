# board/ —— 板上跑的一切

> ⭐ **一个模块一个目录**。目录里通常放三样：**源码 / systemd unit / 部署脚本** ——
> 这样"删掉一个模块"是干净的（不用去别处找残留）。
>
> ⚠️ 但**不是所有模块都长一样**。下面是四类形状 —— **想加东西，先找到自己属于哪一类，照那一类抄。**

---

## 一、四种形状

### ① 守护类（daemon）—— "某个设备归我独占"

```
board/<模块>/
    <模块>.sh              源码（bash 或 C）
    <模块>.service         systemd unit
    deploy-<模块>.sh       从宿主机装上去（scp + install + 建用户 + 起服务 + 核验）
```

现有：`busd/`（串口总线）· `camd/`（摄像头）· `audio/`（声卡，含 mixer）· `tof/`（ToF，C）

**硬规矩（这几条是踩出来的）**：

| 规矩 | 为什么 |
|---|---|
| **一个设备只能有一个进程持有** | 两个进程抢同一条总线/设备，线上就是噪声。见架构文档"谁持有设备谁干活" |
| **不碰设备的进程不进任何设备组** | webd 就是这样：它只读 `/run` 下的文件 |
| **请求走"命令寄存器"**：`/run/<谁>/cmd`，`ts=<毫秒>` 当请求号 | ⭐ 于是**谁都不用删文件**，也就不必给对方目录写权限（权限模型一点不动） |
| **状态用【原子写】**：先写 `.tmp` 再 `mv` | 读者永远看不到写了一半的 |
| **采样率要能被配置**（`Environment=`） | 低功耗是设计准则：页面上 5 秒才刷一次，采太快是白耗电 |

⚠️ **`Environment=` 的值必须带引号**（`"VAR=a b c"`）—— systemd 按空格切分，
不引起来会被当成多个赋值，**只有第一个生效，而且不报错**。

### ② 内核模块类 —— "内核里没有，我们编一个"

```
board/<模块>/
    build.sh               ⚠️ **只放脚本，不放源码**
```

现有：`tlv320aic3x/`（Armbian 内核没编这个 codec）· `bmi088/`（主线 v6.1 连 I2C 版都没有，从 v6.12 回移）

⭐ **源码刻意不进仓库**：脚本去 GitHub **钉 tag** 拉到 `/tmp` 编，产物进 `cache/prebuilt/`。
好处是仓库干净、没有 vendor blob；代价是**编译要联网**（所以脚本里钉了 tag，别让它漂）。

### ③ 工具类 —— "不常驻，但要在板上跑"

```
board/<工具>/             Cargo 项目（Rust） 或 单个 .c
```

现有：`servoprobe/`（Rust：探活 / 读写寄存器 / 读 IMU / **出面板契约**）·
`tof/probe-tof.c` `tof/demo.c` · `npu/rknn-test.c`

⭐ **判据尽量放在这里**（Rust，`cargo test` 能在宿主机上跑）——
**判据不要放在 bash 守护里**：那边的逻辑上不了测试台，而"能离线验的就别上板"是这一路的规矩。

### ④ 数据类 —— "一个文件就是全部"

现有：`overlays/`（设备树：`.dts` 源码 + 编出来的 `.dtbo` 同目录）· `sysusers.d/`（系统用户声明）

---

## 二、加一个模块，一共要动几处？

| 步骤 | 动哪 |
|---|---|
| 1 | **建目录**，按上面四类挑一个形状抄 |
| 2 | 写源码 + unit + `deploy-<模块>.sh` |
| 3 | `board/sysusers.d/70-board.conf` 加用户/组（**unit 里的 `User=`/`Group=` 要和它对上**） |
| 4 | ⭐ **`board/machine.conf` 加一行** —— 服务名 / unit / 脚本 / 用户:组 / 机器特有的环境变量 |
| 5 | `webd`：`PROVIDERS` 注册表加一行（能自描述的话，**连代码都不用写**） |

⭐ **第 4 步只需要改那一份清单**：`make-image.sh`（组镜像）和各个 `deploy-*.sh` 都**从它读**。
以前这一步要在 make-image.sh 里写三处（清单 / 装脚本 / unit 的 case）——
而 2026-12-01 的教训正是"漏了一处 → 烧出来的卡少两个服务，老卡上完全看不出来"。

⚠️ 而且构建时会**检查三处是否一致**：`machine.conf` 的 `用户:组`、unit 里的
`User=`/`Group=`、`sysusers.d` 里的声明 —— 对不上就在**构建期**炸掉
（这个错在运行期只表现为"服务起不来"，很难倒查）。

---

## 四、机器事实放哪：`board/machine.conf`

**唯一一份"这台机器有什么"**。两类内容：

```
# 一、硬件开关（这块板要开哪些 overlay）
overlays.kernel = rk3568-uart2-m0 rk3568-i2c4-m0 radxa-zero3-rpi-camera-v2
overlays.user   = rk3566-i2c5-m0 rk3566-npu-enable rk3566-pihat-i2c3

# 二、要装的服务（`|` 分隔）
#   服务名 | unit | 脚本(源:目标) | 用户:组 | 环境变量 | 说明
busd|board/busd/busd.service|board/busd/busd.sh:/usr/local/bin/busd.sh|busd:dialout|BUS_SERVO_IDS=20 21 …|串口总线
```

⭐ **哪些算"机器事实"**：`BUS_SERVO_IDS`（这条腿拆没拆）· overlay（板子上有什么）·
"这台装了哪几个服务"。它们**不该写在模块自己的文件里** ——
机器特有的值由构建/部署写成 **systemd drop-in**（`<svc>.service.d/machine.conf`），
**模块的 unit 保持可移植**。

⛔ **不算机器事实的**：编译参数、总线速率、AE 目标亮度、mixer 设置 ——
那些换块板子照样成立，跟模块走。

---

## 三、`webd` 怎么看你的模块：两种来源

见 `board/webd/src/main.rs` 的 `PROVIDERS` 和"模块契约"那一节：

- `Source::Builtin` —— webd 自己读平台数据 + 判（判据在 Rust 里，能单测）
- `Source::Contract` —— **模块自描述**：模块按契约格式写一个文件，webd 通用渲染
  （样板：`servoprobe panel` → `busd` 写 `/run/busd/servo-panel` → webd 渲染）

⭐ **判据留在懂它、而且能单测的地方** —— 契约只解决"怎么描述"，不解决"怎么判"。
⛔ 不要把判据搬进配置文件：那会把可测的东西变成不可测的。
