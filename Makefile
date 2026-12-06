# radxa_platform —— **一个入口**
#
# ⭐ 为什么要有它：以前"编译 / 测 / 组镜像 / 部署"散在一堆 `deploy-*.sh` 和各自的 `cargo` 里，
#    没有一个"总开关"。**这里只做编排** —— 每个目标就是一条命令，逻辑仍在各脚本里
#    （所以改脚本不用改这里）。
#
# ⚠️ **凭据**：从 `cache/provision.env` 读（不进版本库）。
#    Makefile 默认会**回显每一行命令** —— 所以带凭据的行前面都加了 `@`（不回显）。
#    密码只在内存里传，不打印。
#
# 用法：`make` 或 `make help` 看全部。

SHELL := /bin/bash
ENVFILE := cache/provision.env
# ⚠️⚠️ **别让 make 往 stdout 打 `Entering/Leaving directory`**（🧪 2026-12-05 抓到的）：
#    闭环是被 `make loop` 拉起来的，`MAKELEVEL` 会传给子进程 ⇒ 里面再调 `make scenario JSON=1`
#    时它自认是**子 make**，默认就往 **stdout** 打那两行 ⇒ 把"stdout 只有一个 JSON 对象"
#    这条契约**打破**（而单独手敲 `make scenario JSON=1` 时是干净的 —— 所以只有**真在闭环里**
#    跑才会现形）。MAKEFLAGS 会传给子 make，所以这一句就够。
MAKEFLAGS += --no-print-directory
# 板子地址：临时换板子用 `make deploy BOARD=192.168.1.50`
BOARD ?=
# ⚠️ 两件事分开：**编译时**要带 glibc 地板（.2.31），**产物目录**不带那个后缀
#    （cargo-zigbuild 把 .2.31 当链接参数，不放进路径）—— 混了就会"编得出来但找不到文件"
TARGET := aarch64-unknown-linux-gnu.2.31
OUTDIR := aarch64-unknown-linux-gnu

.DEFAULT_GOAL := help

# ⭐⭐ **板上要编的二进制 = 从 workspace 成员反推**，不手写清单。
#    ⚠️ 原来是手写的（`-p robotd -p servoprobe -p webd`）→ 加一个**应用**（比如 `balance`）
#       就会漏掉它：`make build` 不编它、`prebuilt` 不装它 → 最后由 `make scenario`
#       报「声明的二进制不存在」——**报错的地方离病根很远**。
#       （同 2026-12-01 那个「镜像里漏了 robotd」是同一类：**手写清单会漂**。）
#    ⭐ 取每个成员的 `package.name`（**不是目录名** —— 两者不一定一样）。
#    ⭐ `core` / `device` 是库、没有二进制 → 后面按「文件在不在」自然跳过。
BOARD_PKGS := $(shell sed -n '/^members *= *\[/,/^\]/p' Cargo.toml | grep -oE '"[^"]+"' | tr -d '"' | while read d; do sed -n 's/^name *= *"\([^"]*\)".*/\1/p' $$d/Cargo.toml | head -1; done | tr '\n' ' ')

# 读凭据（**不回显**）；BOARD 没给就用 provision.env 里的 STATIC_IP
define board_ip
	@IP="$(BOARD)"; if [ -z "$$IP" ] && [ -f $(ENVFILE) ]; then \
	   IP=$$(. ./$(ENVFILE) >/dev/null 2>&1; echo $$STATIC_IP); fi; \
	 if [ -z "$$IP" ]; then echo "❌ 不知道板子地址：给 BOARD= 或用 $(ENVFILE)" >&2; exit 2; fi; \
	 echo $$IP
endef

.PHONY: help version check test build image check-image drift drift deploy deploy-webd deploy-robotd deploy-servoprobe deploy-camd \
        deploy-audio deploy-tof verify sim portability dissect profile clean scenarios scenario apply

help:  ## 显示所有命令
	@echo "radxa_platform —— 命令一览"
	@echo
	@grep -E '^[a-zA-Z_-]+:.*?## .*$$' $(MAKEFILE_LIST) \
	  | awk 'BEGIN {FS = ":.*?## "}; {printf "  \033[36m%-18s\033[0m %s\n", $$1, $$2}'
	@echo
	@echo "  板子地址：默认从 $(ENVFILE) 取，临时换用 BOARD=<ip>"
	@echo "  起点：docs/从0到1-构建文档.md"

check:  ## 全部检查（九段）：工具链 · 测试 · 脚本语法（shell+python+面板） · 可移植性 · 分层 · 文档 · 引号 · 型号 · 跨节指代（CI 跑的就是这个）
	@echo "== 工具链自检 =="
	@sh tools/selfcheck.sh
	@echo
	@echo "== Rust 测试（宿主机，不上板）=="
	@$(MAKE) --no-print-directory test
	@echo
	@echo "== 脚本语法（shell + python）=="
	@bad=0; for f in $$(git ls-files '*.sh' '*.c' 2>/dev/null | grep -v '\.c$$'); do \
	   if head -1 "$$f" | grep -q '^#!.*bash'; then bash -n "$$f" || bad=1; else sh -n "$$f" || bad=1; fi; \
	 done; [ $$bad = 0 ] && echo "  全部语法 OK" || { echo "  ⚠️ 有语法错误"; exit 1; }
	@echo "  ── python（工具与仿真那批 .py）──"
	@python3 -m py_compile $$(git ls-files '*.py'); rc=$$?; rm -rf __pycache__ tools/__pycache__ sim/__pycache__; \
	 [ $$rc = 0 ] && echo "  语法 OK" || { echo "  ⚠️ 有语法错误"; exit 1; }
	@echo "  ── 面板那行状态（六种回话各走一遍，脱机）──"
	@python3 tools/test-trace-view.py || exit 1
	@sh tools/check-shell.sh || exit 1
	@echo
	@echo "== 可移植性体检（事实【可不可覆盖】）=="
	@out=$$(sh tools/check-portability.sh 2>&1); rc=$$?; printf %s\n "$$out" | tail -12; exit $$rc
	@echo
	@echo "== 分层体检（事实【该不该在这一层】）=="
	@out=$$(sh tools/check-layers.sh 2>&1); rc=$$?; printf %s\n "$$out" | tail -22; exit $$rc
	@echo
	@echo "== 文档体检（索引指向的文件真的存在吗）=="
	@out=$$(sh tools/check-docs.sh 2>&1); rc=$$?; printf %s\n "$$out" | tail -12; exit $$rc
	@echo
	@echo "== 引号体检（双引号里的反引号会被当命令执行）=="
	@out=$$(sh tools/check-quotes.sh 2>&1); rc=$$?; printf %s\n "$$out" | tail -10; exit $$rc
	@echo
	@echo "== 型号体检（型号只许出现在【机器那一层】）=="
	@out=$$(sh tools/check-models.sh 2>&1); rc=$$?; printf %s\n "$$out" | tail -14; exit $$rc
	@echo
	@echo "== 跨节指代体检（引用的节在本文件里吗）=="
	@out=$$(sh tools/check-refs.sh 2>&1); rc=$$?; printf %s\n "$$out" | tail -12; exit $$rc

test:  ## 跑所有 Rust 测试（宿主机上，不用板子）
	@command -v cargo >/dev/null || { echo "  ❌ 找不到 cargo —— 先 source env.sh（见 CLAUDE.md「环境速用」）"; exit 1; }
	@set -o pipefail; cargo test --workspace 2>&1 | grep -E '^(running|test result)' | paste - -

build:  ## 交叉编译板上二进制（清单从 workspace 成员反推，见 BOARD_PKGS）
	@echo "== 从 workspace 根编（产物在根 target/）· 目标：$(BOARD_PKGS)=="
	@cargo zigbuild --release --target $(TARGET) $(foreach p,$(BOARD_PKGS),-p $(p)) 2>&1 | tail -2
	@for p in $(BOARD_PKGS); do \
	    [ -f target/$(OUTDIR)/release/$$p ] && ls -l target/$(OUTDIR)/release/$$p; \
	done; true

version:  ## 这个仓库现在是什么版本（VERSION + git 状态）
	@printf '  VERSION : %s\n' "$$(head -1 VERSION)"
	@printf '  commit  : %s\n' "$$(git rev-parse --short HEAD)"
	@printf '  脏      : %s\n' "$$( [ -n "$$(git status --porcelain)" ] && echo 'yes（这张卡不可复现）' || echo no )"
	@echo '  ⭐ 组镜像时这份信息会写进卡里：/etc/radxa-platform-release（网页页脚也显示）'

image:  ## 出卡：make image [S=场景] [OUT=目录]（默认场景 full · ⚠️ 要 sudo）
	@echo "⭐ 组镜像前先刷新预编译产物（否则烧出来的是老功能，而且不报错）"
	@$(MAKE) --no-print-directory prebuilt
	@echo "⭐ 场景：$(if $(S),$(S),full)（现有场景见 make scenarios）"
	@sudo sh tools/make-image.sh "$(S)" "$(OUT)"

loop:  ## ⭐ 闭环：静态 → 出包 → OTA(先干跑) → 真机 → 时序判据 → 日志（make loop [S=场景] [SPEC=判据]）
# ⚠️ 它**不建镜像**（那要 20 分钟）；OTA 走的是**场景包**（秒级）⇒ 一会儿就能跑完一圈
# ⭐ **第一个失败就停**，退出码 = 那一步的 —— 这是给 AI/CI 用的入口（见 docs/闭环流程-方案.md）
	@sh tools/loop.sh $(if $(S),$(S),full) $(SPEC)

scenarios:  ## 列出所有场景（board/scenarios/*.conf）
	@sh tools/make-scenario.sh --list

scenario: prebuilt  ## 打一个场景包：make scenario S=servo-bus [OUT=目录] [JSON=1]（默认 cache/scenarios/）
# ⚠️ **`prebuilt` 这个前置不能省**（和 `image` 那条同一个道理，同样一句话）：
#    `make-scenario.sh` 是**从 `cache/prebuilt/` 取二进制**的 →
#    不先刷新，打出来的包里会是**上一轮的二进制**（"新功能没进去，而且不报错"）。
#    🧪 2026-12-04：为了让 OTA 包带上**刚编好的**改动，必须先把 `prebuilt` 刷新一遍。
	@[ -n "$(S)" ] || { echo "用法：make scenario S=<场景名>  （现有场景见 make scenarios）" >&2; exit 2; }
	@JSON="$(JSON)" sh tools/make-scenario.sh "$(S)" $(if $(OUT),$(OUT),)

apply:  ## ⭐ 把场景包应用到**正在跑的**板子：make apply S=servo-bus [DRY=1] [PRUNE=1] [JSON=1]
	@[ -n "$(S)" ] || { echo "用法：make apply S=<场景名> [DRY=1] [PRUNE=1]  （现有场景见 make scenarios）" >&2; exit 2; }
	@JSON="$(JSON)" sh tools/apply-scenario.sh "$(S)" $(if $(DRY),--dry-run,) $(if $(PRUNE),--prune,)

prebuilt:  ## 把刚编出来的二进制放进 cache/prebuilt/（组镜像会用）
# ⚠️ 进展那两句**走 stderr**：`make scenario JSON=1` 时 stdout 要**只留 JSON** 那一个对象
	@for p in $(BOARD_PKGS); do \
	    if [ -f target/$(OUTDIR)/release/$$p ]; then \
	        install -m 755 target/$(OUTDIR)/release/$$p cache/prebuilt/$$p; echo "    已刷新 $$p" >&2; \
	    fi; \
	done; true
	@echo "  （清单从 workspace 成员反推 —— 加一个应用不用回来改这里）" >&2

panel:  ## ⭐ 起/重启本机那个**时序面板**（板子页面左菜单「时序」嵌的就是它）
# ⚠️ 参数（板子 IP / 凭据 / 端口）从 cache/provision.env 和默认值来，⛔ 不用手敲
# ⭐ 面板起来时会**自己把地址报给板子**（写 /run/webd/trace-url）⇒ WSL 换了 IP 也不用改配置
	@sh tools/panel-run.sh

panel-stop:  ## 停掉本机那个时序面板
	@sh tools/panel-run.sh --stop

panel-install:  ## ⭐ 装成【WSL 一起来就自动起】的用户服务（一次性）
	@sh tools/panel-install.sh

panel-uninstall:  ## 卸掉自起（退回 make panel 手动起）
	@sh tools/panel-install.sh --uninstall

resource:  ## ⭐ 一张卡的**资源基线**：CPU/内存/唤醒/中断/SD 写/温度/频率（make resource [SECS=30] [JSON=1]）
# ⚠️ **它不量功耗**（那要 PPK 硬件）—— 功耗那一栏留空，⛔ 不编数
# ⭐ 要"某个模块自己的账"：拿这张卡减掉 `base` 那张卡的数（见 docs/场景搭建-原则.md）
	@sh tools/resource-baseline.sh $(if $(SECS),--secs=$(SECS),) $(if $(JSON),--json,) $(BOARD)

log:  ## 取板上日志：make log [SRC=journal] [U=robotd] [M=warning] [OUT=文件]
# ⚠️ 默认 `SRC=syslog` = **网页那个日志页的同一个源**；
#    ⭐ 想看**我们自己的服务**（robotd/webd…）必须 `SRC=journal` —— 它们打在 journald，
#    syslog 里**没有它们**（🧪 实测 grep = 0）⇒ 那会让 `U=robotd` **静默 0 行**（见 D-029）
	@python3 tools/log-pull.py $(if $(SRC),--src $(SRC),) $(if $(U),-u $(U),) $(if $(M),-m $(M),) $(if $(OUT),--out $(OUT),)

drift:  ## ⭐ 漂移检查：**板上有什么是镜像里没有的**（⚠️ 刚烧完、没动过时跑最准）
# ⚠️⚠️ **`bash` 不是 `sh`** —— 🧪 2026-12-04：这里原来写的是 `sh tools/drift.sh`，
#    而这个脚本头一行是 `#!/bin/bash`（里面用了 `<(...)` 进程替换）→
#    **dash 解析到那个 `(` 就报 `Syntax error: "(" unexpected`** → `make drift` 根本跑不起来。
#    ⭐ 而"脚本语法"那段判据**抓不到**：它是**按 shebang 分派**的（声明 bash 就用 `bash -n`）
#      → 两件事各自都合法，**合起来是坏的**。⇒ 新增 `tools/check-shell.sh` 专盯这个。
	@bash tools/drift.sh $(IMG)

check-image:  ## 核一张组好的镜像（sha256 + 挂起来看里面有什么）
# ⚠️ 同上：这个脚本也是 `#!/bin/bash`（现在是靠"没用上 bash 独有的东西"侥幸跑得动）——
#    **别等它哪天用到 `<( )` 再炸**，直接按 shebang 用 bash。
	@bash tools/check-image.sh $(IMG)

deploy: deploy-robotd deploy-webd deploy-camd deploy-audio verify  ## 部署全部并核验
	@echo "✅ 全部部署完（tofd 只能在板上编，见 board/tof/deploy.sh）"

deploy-webd:  ## 只部署网页控制台
	@. ./$(ENVFILE) 2>/dev/null; IP="$(BOARD)"; IP=$${IP:-$$STATIC_IP}; \
	 ENVV=$$(grep '^webd|' board/machine.conf | awk -F'|' '{print $$5}'); \
	 scp -q target/$(OUTDIR)/release/webd $$USER_NAME@$$IP:/tmp/webd && \
	 cd services/webd && \
	 scp -q webd.service $$USER_NAME@$$IP:/tmp/webd.service && \
	 ssh $$USER_NAME@$$IP "bash -s -- $$USER_NAME:$$USER_PASSWORD '$$ENVV'" < deploy.sh | tail -10

deploy-robotd:  ## 部署总线守护（⭐ 带一次交班：busd → robotd）
	@. ./$(ENVFILE) 2>/dev/null; IP="$(BOARD)"; IP=$${IP:-$$STATIC_IP}; \
	 sh services/robotd/deploy-robotd.sh $$IP $$USER_NAME | tail -30

deploy-servoprobe:  ## 只部署总线调试工具（servoprobe）—— ⚠️ 要先停 robotd 才敲得动
	@. ./$(ENVFILE) 2>/dev/null; IP="$(BOARD)"; IP=$${IP:-$$STATIC_IP}; \
	 sh services/servoprobe/deploy-servoprobe.sh $$IP $$USER_NAME | tail -10

deploy-camd:  ## 只部署摄像头守护
	@. ./$(ENVFILE) 2>/dev/null; IP="$(BOARD)"; IP=$${IP:-$$STATIC_IP}; \
	 sh board/camera/deploy-camd.sh $$IP $$USER_NAME | tail -6

deploy-audio:  ## 只部署声卡（audiod + mixer）
	@. ./$(ENVFILE) 2>/dev/null; IP="$(BOARD)"; IP=$${IP:-$$STATIC_IP}; \
	 sh board/audio/deploy-audiod.sh $$IP $$USER_NAME | tail -8

deploy-tof:  ## 部署 ToF 守护（⚠️ 二进制只能在板上编）
	@. ./$(ENVFILE) 2>/dev/null; IP="$(BOARD)"; IP=$${IP:-$$STATIC_IP}; \
	 sh board/tof/deploy.sh $$IP

verify:  ## 上板逐项核验：**这张卡** + **硬件事实**（make verify [JSON=1]）· 逐条判据带名字
# ⚠️ 那两段**都在板上跑** —— 道理和踩过的坑，写在 `tools/verify.sh` 的文件头里
#    （🧪 这里原来写的是 `sh tools/verify-board.sh $$IP` = **在宿主机上跑**：
#     验的是 WSL 的 sshd / 端口 / os-release，而输出**看着很像回事** ✗）
# ⭐ `make verify JSON=1` → stdout 只出一个 JSON 对象（人看的那份走 stderr）
	@BOARD="$(BOARD)" sh tools/verify.sh $(if $(JSON),--json,)

sim:  ## 跑控制环仿真（倒立摆，见附录 C）
	@cd sim && uv run python balance.py

portability:  ## 可移植性体检：扫"可移植那一半"里写死的平台事实
	@sh tools/check-portability.sh

dissect:  ## 把一个 .img 逐块拆开看（用法：make dissect IMG=xxx.img）
	@sh tools/dissect-image.sh $(IMG)

profile:  ## 把 rootfs 提炼成可 diff 的画像（用法：make profile IMG=xxx.img）
	@sh tools/profile-rootfs.sh $(IMG)

clean:  ## 清掉编译产物（不碰 cache/ 里的大件）
	@cargo clean
	@echo "  已清（workspace 根 target/）"
