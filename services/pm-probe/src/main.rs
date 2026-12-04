//! `pm-probe` —— **电源管理实验台**（给 PPK 量功耗用的那条线）。
//!
//! ── 它干什么 ────────────────────────────────────────────────────
//! 🔁 MCU 类比：这就是"**把 SoC 的电源模式一个个试过去**"的那个台子 ——
//!    只不过这里的"寄存器"是 `/sys/power/*` 这几个文件。
//!
//!   pm-probe states            这块板**支持哪几种**睡眠态（从 /sys 读，不写死）
//!   pm-probe baseline          量功耗前的**基线**：负载 · 频率 · 温度 · 谁在 suspend · 唤醒源
//!   pm-probe freq [--set X]    读（或切）调频 —— 量"频率对功耗的影响"
//!   pm-probe wake              **唤醒源**：睡下去能不能自己回来（进睡眠的前置）
//!
//! ⚠️⚠️ **没有 `sleep` 子命令** —— 那是"会动的东西"（睡着醒不过来就只能拔电），
//!    按 16-待你验证 那条规矩**要人在旁边**，单独一轮做。
//!    现在这个工具**只读**：一个字节都不写（`freq --set` 是唯一的例外，而且要显式给）。
//!
//! ── 判据在哪 ────────────────────────────────────────────────────
//! "支持几种 / 哪个是当前选中的" 这类**解析**在 `robot_core::pm`（**宿主机能单测**）✓
//! 这里只做 IO + 排版。⭐ 尤其那条"**`freeze` 和 `mem_sleep=s2idle` 是同一个状态**"
//! —— 数错了会把 2 种说成 3 种 ✗

use robot_core::pm::{self, Kind};

fn read(p: &str) -> String {
    std::fs::read_to_string(p)
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// 读一个数，读不到就是 `None`（⚠️ **不编一个 0 出来** —— 那会让"没有"看起来像"是 0"）
fn read_num<T: std::str::FromStr>(p: &str) -> Option<T> {
    read(p).parse().ok()
}

fn card_ver() -> String {
    read("/etc/radxa-platform-release")
        .lines()
        .filter_map(|l| l.strip_prefix("BUILD_ID="))
        .map(|v| v.trim_matches('"').to_string())
        .next()
        .unwrap_or_else(|| "?".into())
}

fn usage() {
    println!(
        "pm-probe —— 电源管理实验台（只读；给 PPK 量功耗用）\n\
         \n\
           pm-probe states            支持哪几种睡眠态 + 怎么进\n\
           pm-probe baseline          量功耗前的基线（负载/频率/温度/suspend 统计/唤醒源）\n\
           pm-probe freq              读调频现状\n\
           pm-probe freq --set <g|f>  切 governor 或频率（⚠️ 唯一会写的子命令）\n\
           pm-probe wake              唤醒源（进睡眠的前置；这是只读的）\n"
    );
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(|s| s.as_str()).unwrap_or("states") {
        "states" => states(),
        "baseline" => baseline(),
        "freq" => freq(a.get(1).map(|s| s.as_str()), a.get(2).map(|s| s.as_str())),
        "wake" => wake(),
        "help" | "-h" | "--help" => usage(),
        other => {
            eprintln!("⛔ 不认识的子命令：{other}\n");
            usage();
            std::process::exit(2);
        }
    }
}

/// ⭐ **这块板支持哪几种睡眠态** —— ⭐ 说"几种"要**去重**（见 core::pm 的注释）。
fn states() {
    let state = read("/sys/power/state");
    let mem_sleep = read("/sys/power/mem_sleep");
    let disk = read("/sys/power/disk");

    println!("== 系统睡眠态（读 /sys/power/* —— 不是写死的）==");
    println!("  /sys/power/state     : {state}");
    println!("  /sys/power/mem_sleep : {mem_sleep}", );
    println!("  /sys/power/disk      : {}",
             if disk.is_empty() { "（文件不存在 → 不支持 hibernate）" } else { &disk });

    let modes = pm::sleep_modes(&state, &mem_sleep);
    println!();
    println!("  ⭐ 实际有 **{} 种**（⚠️ 已去重：`freeze` 和 `mem_sleep=s2idle` 是同一个状态）:", modes.len());
    for (i, m) in modes.iter().enumerate() {
        println!("    {}. {:<16} 怎么进：{}", i + 1, m.kind.name(), m.how);
    }

    // ⚠️ 把**没有的**也明确列出来 —— "没有"和"没查"是两件事
    let have: Vec<Kind> = modes.iter().map(|m| m.kind).collect();
    let missing: Vec<&str> = [Kind::S2Idle, Kind::Standby, Kind::S2Ram, Kind::Hibernate]
        .iter()
        .filter(|k| !have.contains(k))
        .map(|k| k.name())
        .collect();
    if !missing.is_empty() {
        println!("    ⛔ 没有：{}", missing.join(" · "));
    }

    let (_, sel) = pm::parse_mem_sleep(&mem_sleep);
    if let Some(s) = sel {
        println!();
        println!("  ⚠️ 现在写 `mem` 会进的是：**{s}**（mem_sleep 里方括号那个）");
    }
}

/// 量功耗前的**基线** —— PPK 一上来先量这个，才知道后面每次变化是相对谁。
fn baseline() {
    println!("== 基线（量功耗之前先记这一张）==  卡 {}\n", card_ver());

    let load = read("/proc/loadavg");
    println!("  负载 loadavg        : {}", load.split_whitespace().take(3).collect::<Vec<_>>().join(" "));

    let gov = read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor");
    let cur = read_num::<u32>("/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq");
    let avail = read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_available_governors");
    println!("  调频 governor       : {gov}   当前 {} MHz", cur.map(|c| c / 1000).unwrap_or(0));
    println!("  可选 governor       : {avail}");
    let fr = pm::parse_freqs(&read("/sys/devices/system/cpu/cpu0/cpufreq/scaling_available_frequencies"));
    if !fr.is_empty() {
        println!("  频率档位            : {} 档（{} – {} MHz）",
                 fr.len(), fr[0] / 1000, fr[fr.len() - 1] / 1000);
    }

    print!("  温度                : ");
    for z in glob_thermal() {
        print!("{}={:.1}°C  ", z.0, z.1);
    }
    println!();

    // ⭐ runtime PM：**"支持"和"真的在省"是两件事**
    let (n_auto, n_susp) = runtime_pm_stats();
    println!("  设备 runtime PM     : {n_auto} 个 control=auto · 其中 **{n_susp} 个在 suspended**");
    if n_auto > 0 && n_susp * 4 < n_auto {
        println!("      ⚠️ 挂起的比例很低 —— 值得查（有些驱动压根没实现，见 cmemory/04-实测数字）");
    }

    println!("  CPU 空闲态          : {}", cpuidle_states().join(" · "));
    let wd = std::path::Path::new("/dev/watchdog").exists();
    println!("  硬件看门狗          : {}", if wd { "/dev/watchdog 在（⚠️ 但没启用）" } else { "没有" });
}

fn glob_thermal() -> Vec<(String, f64)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/sys/class/thermal") {
        for e in rd.flatten() {
            let p = e.path();
            if !p.file_name().map(|n| n.to_string_lossy().starts_with("thermal_zone")).unwrap_or(false) {
                continue;
            }
            let t = read(&format!("{}/temp", p.display())).parse::<f64>().unwrap_or(0.0) / 1000.0;
            let ty = read(&format!("{}/type", p.display()));
            out.push((ty, t));
        }
    }
    // ⚠️ `f64` 不是 `Ord` —— 只按 type 名字排（温度不参与排序）
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// `/sys/devices` 下 `power/control` 与 `power/runtime_status` 的统计。
///
/// ⚠️ 走的是**有限深度**的递归（`/sys/devices` 很深，无限递归会慢 + 撞上循环链接）
fn runtime_pm_stats() -> (usize, usize) {
    fn walk(dir: &std::path::Path, depth: usize, auto: &mut usize, susp: &mut usize) {
        if depth == 0 {
            return;
        }
        let ctl = dir.join("power/control");
        if ctl.exists() {
            if read(&ctl.display().to_string()) == "auto" {
                *auto += 1;
                if read(&dir.join("power/runtime_status").display().to_string()) == "suspended" {
                    *susp += 1;
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                // ⚠️⚠️ **必须跳过软链**：`/sys/devices` 下到处是循环软链
                //    （`subsystem` / `supplier` 指回设备树本身）—— 跟着走会绕圈 ✗
                //    🧪 2026-12-04 踩过：唤醒源列表被这一条撑成几百行重复
                if p.is_dir() && !p.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(true) {
                    walk(&p, depth - 1, auto, susp);
                }
            }
        }
    }
    let (mut a, mut s) = (0, 0);
    walk(std::path::Path::new("/sys/devices/platform"), 6, &mut a, &mut s);
    walk(std::path::Path::new("/sys/devices/i2c-3"), 4, &mut a, &mut s);
    (a, s)
}

fn cpuidle_states() -> Vec<String> {
    let mut v = Vec::new();
    for i in 0..4 {
        let n = read(&format!("/sys/devices/system/cpu/cpu0/cpuidle/state{i}/name"));
        if n.is_empty() {
            break;
        }
        let lat = read(&format!("/sys/devices/system/cpu/cpu0/cpuidle/state{i}/latency"));
        v.push(format!("{n}(退出 {lat}µs)"));
    }
    v
}

/// ⭐ **唤醒源** —— 进睡眠之前必须先有它，否则睡下去就只能拔电 ✗
fn wake() {
    println!("== 唤醒源（进睡眠的前置）==");
    println!("  ⚠️ 先看清这一节再谈\"进睡眠\" —— **醒不回来就只能拔电**。\n");

    let mut any = false;
    for rtc in std::fs::read_dir("/sys/class/rtc").into_iter().flatten().flatten() {
        let p = rtc.path();
        let name = read(&format!("{}/name", p.display()));
        let wk = read(&format!("{}/device/power/wakeup", p.display()));
        let alarm = p.join("wakealarm");
        println!("  RTC {} : name={name} 唤醒能力={} 可设闹钟={}",
                 p.file_name().unwrap_or_default().to_string_lossy(),
                 if wk.is_empty() { "（无）" } else { &wk },
                 if alarm.exists() { "✅ 是" } else { "✗ 否" });
        if wk == "enabled" && alarm.exists() {
            any = true;
            println!("      ⭐ 可以用它兜底：`echo +30 > {}` 再进睡眠", alarm.display());
        }
    }
    println!("     （板上没装 `rtcwake` —— 上面那条直接写 wakealarm 是等效的 ✓）\n");

    println!("  能唤醒系统的设备：");
    let mut n = 0;
    walk_wakeup(std::path::Path::new("/sys/devices/platform"), 5, &mut n);
    if n == 0 {
        println!("    （一个都没有 —— 那就**别**进系统睡眠）");
    }

    println!();
    println!("  ⚠️ 两条已知的坑（🧪 2026-12-04 实测）：");
    println!("    · **WiFi 没有唤醒能力** → 睡着时 ssh 会掉，醒来才恢复");
    println!("    · `/dev/watchdog` 在，但 systemd 没在用它 → **武装它才能兜底**");
    if !any {
        println!("\n  ⛔ **没有可用的唤醒源** —— 不要进系统睡眠。");
    }
}

fn walk_wakeup(dir: &std::path::Path, depth: usize, n: &mut usize) {
    if depth == 0 {
        return;
    }
    let w = dir.join("power/wakeup");
    if read(&w.display().to_string()) == "enabled" {
        *n += 1;
        println!("    {}", dir.display().to_string().replace("/sys/devices/", ""));
    }
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            // ⚠️ 同 runtime_pm_stats：**跳过软链**（/sys 里到处是循环软链）
            if p.is_dir() && !p.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(true) {
                walk_wakeup(&p, depth - 1, n);
            }
        }
    }
}

/// 调频：**不给参数就是只读**；要改必须显式 `--set`。
///
/// ⚠️ 这条是刻意的：这个工具的默认姿态是"**读**" —— 和我给 `apply-scenario` 定的
///    "默认干跑、要动得显式说"是同一套习惯 ✓
fn freq(sub: Option<&str>, val: Option<&str>) {
    let p = "/sys/devices/system/cpu/cpu0/cpufreq";
    let gov = read(&format!("{p}/scaling_governor"));
    let cur = read_num::<u32>(&format!("{p}/scaling_cur_freq")).unwrap_or(0);

    if sub != Some("--set") {
        println!("== 调频现状（只读）==");
        println!("  governor : {gov}");
        println!("  当前频率 : {} MHz", cur / 1000);
        println!("  可选     : {}", read(&format!("{p}/scaling_available_governors")));
        let fr = pm::parse_freqs(&read(&format!("{p}/scaling_available_frequencies")));
        if !fr.is_empty() {
            println!("  档位     : {}", fr.iter().map(|f| (f / 1000).to_string()).collect::<Vec<_>>().join(" / "));
        }
        println!("\n  ⚠️ 要改得显式：`pm-probe freq --set powersave` 或 `--set 408000`");
        return;
    }

    let v = match val {
        Some(v) => v,
        None => { eprintln!("⛔ --set 后面要跟 governor 或频率"); std::process::exit(2); }
    };
    // governor 还是频率？按"能不能解析成数字"分 ✓
    let target = if v.parse::<u32>().is_ok() {
        format!("{p}/scaling_setspeed") // ⚠️ userspace governor 才认这个
    } else {
        format!("{p}/scaling_governor")
    };
    println!("写 {target} ← {v}");
    match std::fs::write(&target, v) {
        Ok(_) => println!("  ✅ 写了。新值：{}", read(&target)),
        Err(e) => {
            eprintln!("  ⛔ 写失败：{e}");
            eprintln!("     ⚠️ 切频率要先 `--set userspace`；也多半要 root。");
            std::process::exit(1);
        }
    }
}
