//! `trace-dump` —— 把一个**字流文件**解成 VCD，报出对账的数，**并按判据文件断言**。
//!
//! ```text
//!   cargo run -p robot-core --example trace-dump -- <字流文件> <输出.vcd> [判据文件]
//! ```
//!
//! ⭐ 它**就是**方案里那个上位机工具的种子（第 4 步）：**同一份 `core::trace`**，
//!    所以"板上发的"和"这儿解的 / 这儿判的"不可能漂开 ✓
//!
//! 退出码（🔁 同参考实现的约定）：`0` 全过 · `1` **有判据不过** · `2` 用法/读文件错 · `3` 解析错

use robot_core::{check, trace};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 || a.len() > 4 {
        eprintln!("用法：trace-dump <字流文件> <输出.vcd> [判据文件]");
        std::process::exit(2);
    }
    let bytes = match std::fs::read(&a[1]) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("读不了 {}：{e}", a[1]);
            std::process::exit(2);
        }
    };

    let (vcd, d) = match trace::to_vcd(&bytes, "robotd") {
        Ok(x) => x,
        Err((e, i)) => {
            // ⛔ 不"尽力而为"地画一条假波形
            eprintln!("❌ 第 {i} 条记录上出的错：{e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = std::fs::write(&a[2], vcd) {
        eprintln!("写不了 {}：{e}", a[2]);
        std::process::exit(2);
    }

    // ── 对账（⭐ 这些数就是"能不能当判据用"的门槛）──
    let vals = d.recs.iter().filter(|r| r.kind == trace::Kind::Val).count();
    println!("  记录 {} 条（取值 {vals}）· 共 {} 字节", d.recs.len(), bytes.len());
    if d.tail > 0 {
        println!("  ⚠️ 尾巴 {} 字节没解出来（截断？）—— 前 {} 条是好的", d.tail, d.recs.len());
    }
    match d.recs.iter().rev().find(|r| r.kind == trace::Kind::End) {
        Some(e) => {
            println!(
                "  END：写了 {} 条 · 少记 {} 条 · {}{}{}{}",
                e.value,
                e.aux,
                if e.sid as u8 & trace::end_flag::TIMEOUT != 0 { "超时停 " } else { "" },
                if e.sid as u8 & trace::end_flag::FULL != 0 { "到上限停 " } else { "" },
                if e.sid as u8 & trace::end_flag::SATURATED != 0 { "⚠️有值顶到上限 " } else { "" },
                if e.sid as u8 == 0 { "（人按的停止）" } else { "" },
            );
            if e.value as usize != d.recs.len() {
                // ⭐ 这条就是"数对不上就不许当判据用"
                println!("  ❌ **对账不上**：END 说 {} 条，实际解出 {} 条", e.value, d.recs.len());
                std::process::exit(1);
            }
            println!("  ✅ 对账对得上（END 说的条数 == 解出来的条数）");
        }
        None => println!("  ⚠️ 没有 END —— 这段是**没录完**的（或被人截断的）"),
    }
    println!("  → {}", a[2]);

    // ── ⭐⭐ 按判据文件断言（第 4 步："把看波形变成机械判据"）──
    if a.len() == 4 {
        let text = match std::fs::read_to_string(&a[3]) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("读不了判据 {}：{e}", a[3]);
                std::process::exit(2);
            }
        };
        let spec = match check::parse_spec(&text) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("❌ 判据文件拆不出来：{e}");
                std::process::exit(3);
            }
        };
        println!("\n── 判据（{}）──", a[3]);
        let rep = check::run(&spec, &d.recs, trace::SIGNALS);
        print!("{}", rep.text());
        if !rep.ok() {
            std::process::exit(1); // ⭐ 有判据不过 ⇒ 退出码 1（脚本/CI 直接能用）
        }
    }
}
