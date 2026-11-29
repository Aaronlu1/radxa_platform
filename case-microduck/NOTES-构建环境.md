# 环境指路

本目录**不放代码**。所有实质内容都在 WSL(Ubuntu-24.04)里,两个互不相干的目录。

Windows 资源管理器里访问:`\\wsl$\Ubuntu-24.04\home\k\...`

---

## 一、构建环境 —— `/home/k/microduck`

`Aaronlu1/microduck` 的完整检出 + 构建产物。分支 `main`,可以 `git fetch`/`push`(SSH key 已放进 WSL)。

| 路径 | 是什么 |
|---|---|
| `dist/daemon-0.13.3.zip` | 阶段一产物,14 个 aarch64 二进制 |
| `dist/openmd-radxa-zero3.img.xz` | 阶段二产物,本地构建的镜像 |
| `openmd-policies/` | 从 OpenMicroDuck 拉的 6 个策略 ONNX |
| `scripts/precheck-image.sh` | 镜像预检:挂载 + 在 chroot 里对每个 daemon 跑 `ldd` |

### 工具链

| 组件 | 版本 | 位置 |
|---|---|---|
| Rust | 1.99.1(含 rustfmt / clippy / aarch64 target) | `~/.cargo` `~/.rustup` |
| zig | 0.14.1 | `/opt/zig`,软链 `/usr/local/bin/zig` |
| cargo-zigbuild | 0.24.1 | `~/.cargo/bin` |
| aarch64 sysroot | 21 个 Debian trixie arm64 包 | `~/.cache/duck-sysroot` |
| qemu-user-static | 8.2.2 + binfmt 已注册 | 系统包 |
| 其它 | parted / gdisk / e2fsprogs / binfmt-support / pkg-config / build-essential | 系统包 |

> ⚠️ `cargo-zigbuild` **不要降到 0.20.x** —— 它没有链接参数过滤,aarch64 链接会挂:
> `error: unsupported linker arg: --fix-cortex-a53-843419`

### 构建(两阶段)

```bash
cd ~/microduck

# 阶段一:交叉编译 daemon
export DUCK_SYSROOT="$HOME/.cache/duck-sysroot"
sh scripts/cross-sysroot.sh | tee /tmp/sysroot.log
eval "$(grep '^export' /tmp/sysroot.log)"
export DUCK_BUILD_TIME="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
DUCK_REVISION=$(git rev-parse HEAD) cargo board --bins
sh scripts/pack-zip.sh                       # → dist/daemon-0.13.3.zip

# 阶段二:组装镜像
sudo bash image/build-image.sh \
  --base-url https://mirrors.nju.edu.cn/armbian-releases/radxa-zero3/archive/Armbian_26.8.1_Radxa-zero3_trixie_vendor_6.1.115_minimal.img.xz \
  --zip dist/daemon-0.13.3.zip \
  --policies openmd-policies \
  --out dist/openmd-radxa-zero3.img.xz
```

### 预检(不需要硬件)

```bash
sudo bash scripts/precheck-image.sh dist/openmd-radxa-zero3.img.xz
```

挂载镜像、对每个 daemon 跑 `ldd`、检查 unit / 策略路径 / overlay / 内核模块 / 身份。
**它抓到过 `mediad` 缺 5 个 GStreamer 库**(镜像里 `mediad.service` 是 enable 的,缺库就意味着开机 crash-loop)。

---

## 二、训练环境 —— `/home/k/work/microduck_rl`

**与构建环境完全独立**,Python 3.12 + uv,自带 `.venv`。

| 路径 | 是什么 |
|---|---|
| `/home/k/work/microduck_rl` | 训练仓(MuJoCo + PPO,`mjlab`) |
| `/home/k/work/gpucheck` | CUDA 环境自检 |
| `/home/k/work/*.onnx` | 训练产出的策略(`walk.onnx` 等 4 个) |
| `/home/k/work/train.log` | 训练日志(124 MB) |

产物形状必须是 **`obs[1,61] → actions[1,14]`**,否则 `robotd` 在**加载时**就拒绝:

```
policy unavailable: .../walking.onnx: observation width is 51, expected 61
```

快速试一个新策略**不需要发版**:改 `deploy/robotd.toml` 的 `[policy]` 指向绝对路径,然后
`sudo systemctl restart robotd`。加载失败会通过 `robot.health` 报出来,而回路继续跑、保持姿态。

---

## 三、网络:本地构建的主要障碍

这台机器到 GitHub 各 host 的可达性**差异极大**,而且是时变的:

| 目标 | 直连 | 经代理(`172.18.32.1:7890`) |
|---|---|---|
| `github.com` + release CDN | ✅ ~1.9 MB/s | ❌ 不通 |
| `raw.githubusercontent.com` | ❌ 0/6 | ⚠️ 2/6(且只解析到 IPv6) |
| `deb.debian.org` | ✅ | ✅ |
| `mirrors.nju.edu.cn` | ✅ 快 | — |

**小文件能过,大文件会被掐**(53 KB 的 deb 能下,2.78 MB 的挂起)。
⚠️ **这一句 2026-11-27 复核时不再成立** —— 见下。

`image/build-image.sh` 的 `.curlrc` 生成块设了 `retry` + `ipv4`,以及按**速率**放弃:
`speed-limit = 512` / `speed-time = 90`(只有掉到 512 B/s 以下**并持续 90 秒**才放弃),
`max-time = 1800` 只作兜底。也就是说**慢但在动的传输会被放它跑完**。代理开关是:

- 设 `DUCK_CHROOT_PROXY` → **全部走代理**(除非另设 `DUCK_CHROOT_NOPROXY` 挖洞)
- 不设 → 完全不代理(CI 上就是这样,走直连)

> ⚠️ 这里**曾经**有一份硬编码的 `noproxy` 名单(把 `github.com` 排除出代理),**已经被删掉**。
> 原因就写在脚本注释里:*"a measurement taken that afternoon — and the measurement was wrong
> by the next day … **A host list here is a snapshot of a network, and this file outlives it.**"*
> 所以别再按「`noproxy` 排除 github.com」去理解这个脚本。

### 2026-11-27 复核

| 目标 | 结果 |
|---|---|
| `mirrors.nju.edu.cn` / `deb.debian.org` / `github.com` | ✅ HTTP 200 |
| `radxa-repo.github.io` | 根路径 404(正常);**两个 deb 都能下** |

**当初判定「两条路都拿不到」的那个 2.78 MB 文件(`camera_engine_rkaiq`),现在两条路都能过:**

| 路径 | 结果 |
|---|---|
| **经代理** `172.18.32.1:7890` | ✅ **完整 2,781,508 字节 / 19.3 秒** |
| 直连 | ⚠️ 慢(实测约 **11 KB/s** → 约 4 分钟),但**远高于 512 B/s 下限**,`.curlrc` 会让它跑完 |

所以 **「这类东西交给 CI 构建」这条结论可以放宽** —— 本地带上代理就行:

```bash
sudo DUCK_CHROOT_PROXY=http://172.18.32.1:7890 bash image/build-image.sh …
```

(用 `sudo VAR=val cmd` 的写法,裸 `sudo` 会清掉环境变量。)

⚠️ 这仍是一次**点测**。本页开头那句「时变,别信一次测量」对这次复核同样适用 ——
只是这次过期的是「墙」和「排除名单」这两个判断,不是网络本身。

---

## 四、CI

`openmd-image` 是手动触发的工作流(`workflow_dispatch`):

```bash
gh workflow run openmd-image -f tag=openmd-image-test -f tolerant=false
```

或用 API(见仓库历史)。**`tolerant` 默认已是 `false`** —— 任何一步失败都会让 run 红掉,
而不是像以前那样静默产出一个缺子系统的镜像。

产物发布成 Release 资产(1.5–1.8 GB 会撑爆私有仓库的 artifact 配额)。

---

## 五、已知未完成

- `build-image.sh` 的 `ORG/duck-daemon` 占位符修好了,但**同一段替换逻辑在 `install.sh` 里还有一份**。
  等 OTA 通道可用后,应该让 `build-image.sh` 改调 `install.sh` 统一掉。
- `build-image.sh` 里 provisioning 的辅助文件仍从 `JoyandAI/microduck@71c6303b` 联网拉,
  **不是**从本地 `deploy/`。在本地改了那些 DKMS 源码或 overlay 不会进镜像 —— 这是个静默分歧点。
- `ci.yml` 的 `check` job 死在 `cargo fmt --all --check`(11 个文件),`board`/`coverage`
  死在 `mediad/src/pipeline.rs:1266` 的 `fetch_update` 弃用。两者都与镜像无关,尚未处理。
