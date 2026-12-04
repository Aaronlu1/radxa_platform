//! **传输层清单** —— "同一套协议跑在哪些载体上"。
//!
//! > 用户 2026-12-04 要的：*"传输层可以选择 ws-usb，可以选 ws-wifi，你可以尝试帮我搭个框架"*。
//!
//! ── ⭐ 为什么是"一份清单"而不是写死在代码里 ──────────────────────
//!   ⚠️ **地址是【这台机器】的事实**（板子的 WiFi IP / USB gadget IP）——
//!      写死在 webd 里就成了"换个网段要改网页"。所以它**从配置来**
//!      （`board/machine.conf` 的 webd 那行 → systemd drop-in → `cfg()`）。
//!
//!   ⭐⭐ **而同一份清单有两个用处 —— 这就是"框架"的意思**：
//!     ① **页面**：`/ws-test` 让你**选从哪条链路连** ✓
//!     ② **服务端**：判断"这条连接是从哪张网卡进来的"（`hello` 里的 `carrier=`）✓
//!     🧪 原来 ② 是**写死在 `wsconn.rs` 里**的 `addr.starts_with("10.55.0.")` ——
//!        **机器事实住在服务层**（换个子网就判错，而且判错的症状是"报告一条没走过的链路"）。
//!
//! ── 格式 ────────────────────────────────────────────────────────
//!   `名字:主机:端口`，逗号分隔，**不含空格**：
//!   ```text
//!   wifi:192.168.71.63:8080,usb:10.55.0.1:8080
//!   ```
//!   ⚠️ **故意不用空格分隔** —— 在 systemd 的 `Environment=` 里，空格是
//!      "上一条值的延续"（见 `tools/dropin-env.sh` 里那两条踩过的坑）✓

/// 一条链路。
///
/// ⚠️ `name` 是**链路的名字**（`wifi` / `usb`），**不是网卡名**（`wlan0` / `usb0`）——
///    名字用在页面上和 `carrier=` 里，网卡名是内核的事，两边不混。
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub name: String,
    pub host: String,
    pub port: u16,
}

impl Link {
    /// `主机:端口` —— 页面上的 `data-host` 和 `carrier` 判定共用这一个形状
    pub fn addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

/// 拆一行配置。
///
/// ⛔ **拆不出来的那一条直接跳过** —— 不猜、不补默认值
///    （同 [`crate::logline::parse`] 那条：**"没配"就说"没配"**）。
///    理由：一个编出来的地址会让人**去连一个不存在的东西**，
///    比"这一条不在清单里"更难查。
pub fn parse(s: &str) -> Vec<Link> {
    let mut out = Vec::new();
    for item in s.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        // ⚠️ 三段都要有；主机名里不许再冒号（IPv6 那种写法这里不支持 ——
        //    这两条链路都是 IPv4，需要时再扩，别现在猜）
        let p: Vec<&str> = item.split(':').collect();
        if p.len() != 3 {
            continue;
        }
        let (name, host, port) = (p[0].trim(), p[1].trim(), p[2].trim());
        let Ok(port) = port.parse::<u16>() else {
            continue;
        };
        if name.is_empty() || host.is_empty() {
            continue;
        }
        out.push(Link { name: name.to_string(), host: host.to_string(), port });
    }
    out
}

/// 一条**本端地址**（`IP:端口`）是从**哪条链路**进来的？
///
/// ⭐ 按**清单里的地址**判 ✓ —— ⛔ 不按网段前缀猜（那正是"事实该住在配置里"的意思）。
/// ⚠️ 判不出来就 `None`：**如实说"不是清单里的任何一条"**，
///    而不是就近猜一个（同日志准则 ③：只许说知道的事实）。
pub fn which<'a>(links: &'a [Link], local: &str) -> Option<&'a Link> {
    let ip = local.rsplit_once(':').map(|(h, _)| h).unwrap_or(local);
    links.iter().find(|l| l.host == ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 拆一行正常配置() {
        let ls = parse("wifi:192.168.71.63:8080,usb:10.55.0.1:8080");
        assert_eq!(ls.len(), 2);
        assert_eq!(ls[0].name, "wifi");
        assert_eq!(ls[0].addr(), "192.168.71.63:8080");
        assert_eq!(ls[1].name, "usb");
        assert_eq!(ls[1].addr(), "10.55.0.1:8080");
    }

    #[test]
    fn 空串是空清单_不是一条空链路() {
        assert!(parse("").is_empty());
        assert!(parse("   ").is_empty());
        assert!(parse(",,").is_empty());
    }

    #[test]
    fn 拆不出来的那条跳过_其余照收() {
        // ⛔ 一个都不许"猜"出来：缺端口 / 端口不是数 / 缺名字 / 缺主机
        let ls = parse("usb:10.55.0.1:8080,坏:没有端口,wifi:192.168.71.63:abc,x::8080,:1.2.3.4:80");
        assert_eq!(ls.len(), 1);
        assert_eq!(ls[0].name, "usb");
    }

    #[test]
    fn 端口超范围也跳过_不允许静默回绕() {
        assert!(parse("a:1.2.3.4:99999").is_empty());
    }

    #[test]
    fn 按地址查得出来_查不出来就是None() {
        let ls = parse("wifi:192.168.71.63:8080,usb:10.55.0.1:8080");
        assert_eq!(which(&ls, "10.55.0.1:8080").unwrap().name, "usb");
        assert_eq!(which(&ls, "192.168.71.63:8080").unwrap().name, "wifi");
        // 🧪 这条就是那个"写死 10.55.0. 前缀"会判错的情形：
        //    同一个子网、但不是清单里那台 —— 只能如实说"不知道"
        assert!(which(&ls, "10.55.0.9:8080").is_none());
    }

    #[test]
    fn 端口不同不影响判定_认的是地址() {
        // ⚠️ 连接的本端端口**不一定**等于配置里的端口（配置写的是"去哪儿找它"）。
        //    判"走哪条链路"看的是**地址**，所以端口不同也该认出来。
        let ls = parse("usb:10.55.0.1:8080");
        assert_eq!(which(&ls, "10.55.0.1:54321").unwrap().name, "usb");
    }
}
