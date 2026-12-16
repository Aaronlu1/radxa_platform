// webd —— 板上的网页控制台：登录 + 看日志
//
// 设计取舍（v1）：
//   · **零外部依赖** —— 只用 std。所以 HTTP、Base64 都要自己写一点点。
//     好处：不需要 sysroot 里那些额外库，"交叉编译 → 部署"这条链最干净。
//   · **HTTP Basic 认证** —— 浏览器原生弹登录框，不用自己搞 session。
//     ⚠️ 明文（只 base64），**只在可信局域网里用**。要上公网必须先套 TLS。
//   · 页面颜色取自数据可视化参考调色板；⚠️ **状态不靠颜色单独表意** ——
//     每个状态都带图标 + 文字（色盲/打印也读得出来）。

use std::fs;

// ⭐ **模型和判据都在 `robot-core` 里** —— 这一层只负责"取文件 + 渲染"。
//    ⚠️ 契约的**产出**和**解析**现在住在一起（`robot_core::panel`），
//       所以不可能再出现"产出侧和解析侧悄悄漂开"。
// ⚠️ `camera_verdict` 从这一串里**去掉了**：摄像头的判据现在住在 `body.rs::cam_verdict`
//    （它要报"哪一步失败 + 多大的方差"，比 core 里那个通用版多几档）——
//    ⭐ 常量 `CAM_FLAT_VAR` 仍然从 core 来（**阈值只有一处定义** ✓），死的只是那个函数名。
use robot_core::judge::{accel_verdict, gyro_verdict, tof_cell_valid, CAM_FLAT_VAR};
use robot_core::panel::{group_state, parse as contract_parse, Action, Body, Group, Panel, Row};
use robot_core::{ImuReading, State};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;


fn main() {
    let listener = match TcpListener::bind(BIND) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("webd: 绑不上 {BIND}: {e}");
            std::process::exit(1);
        }
    };
    println!("webd 起来了，听 {BIND}");

    for stream in listener.incoming() {
        match stream {
            Ok(s) => {
                // 每个连接一个线程。够用了 —— 这是局域网里的单人面板。
                thread::spawn(move || {
                    let _ = handle(s);
                });
            }
            Err(e) => eprintln!("webd: accept 出错: {e}"),
        }
    }
}


// ── 拆出来的模块（2026-12-02）────────────────────────────────────
// ⭐ 每个模块里都是 `use crate::*;`，配合下面这排 `pub(crate) use` ——
//    等价于「原来一个文件里什么都能看见」，所以**搬家不用改函数签名**。
// ⚠️ `main()` 留在这份文件里：二进制 crate 的入口必须在它这儿。
mod config;
mod http;
mod auth;
mod sysinfo;
mod sensors;
mod actions;
mod panels;
mod body;
mod render;
mod wsconn;
mod wstest;

pub(crate) use config::*;
pub(crate) use http::*;
pub(crate) use auth::*;
pub(crate) use sysinfo::*;
pub(crate) use sensors::*;
pub(crate) use actions::*;
pub(crate) use panels::*;
pub(crate) use body::*;
pub(crate) use render::*;

// ── 测试 ────────────────────────────────────────────────────────
// ⭐ 存在的理由：上一版有【两个 bug】（整行转小写毁了 base64、解码器 buf 溢出），
//    而它们都在**纯函数**里 —— `cargo test` 在宿主机上就能抓到，
//    **根本不用部署到板子上**。这就是"能离线验的就别上板"。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_解得出凭据() {
        // "k:pass" 的 base64 是 "azpwYXNz"
        assert_eq!(b64_decode("azpwYXNz").unwrap(), b"k:pass".to_vec());
    }

    #[test]
    fn base64_长串也不会溢出() {
        // 回归测试：旧版 buf 不掩位，长度一上来就溢出 u32（release 下静默回绕）
        // "user:password" 这种长度必须也对
        let enc = "dXNlcjpwYXNzd29yZA==";
        assert_eq!(b64_decode(enc).unwrap(), b"user:password".to_vec());
    }

    #[test]
    fn base64_补位等于号被忽略() {
        assert_eq!(b64_decode("YQ==").unwrap(), b"a".to_vec());
        assert_eq!(b64_decode("YWI=").unwrap(), b"ab".to_vec());
        assert_eq!(b64_decode("YWJj").unwrap(), b"abc".to_vec());
    }

    #[test]
    fn base64_大小写敏感() {
        // ⚠️ 这条是给"整行转小写"那个 bug 立的碑
        assert_ne!(b64_decode("azpwYXNz").unwrap(), b64_decode("azpwyxnz").unwrap());
    }

    #[test]
    fn 头名大小写无关但值不动() {
        // 模拟 check_auth 里的头解析
        let h = "Authorization: Basic azpwYXNz";
        let (name, value) = h.split_once(':').unwrap();
        assert!(name.eq_ignore_ascii_case("authorization"));
        assert_eq!(value.trim(), "Basic azpwYXNz"); // ← 值必须原样，不能转小写
    }

    #[test]
    fn html_转义挡住注入() {
        assert_eq!(html_escape("<script>&"), "&lt;script&gt;&amp;");
    }

    // ── ToF ─────────────────────────────────────────────────────
    /// 造一行和 tofd.c 写出来的一模一样的数据
    fn fake_line(valid_idx: &[usize], mm: i32) -> String {
        let d: Vec<String> = (0..64)
            .map(|i| if valid_idx.contains(&i) { mm.to_string() } else { "0".into() })
            .collect();
        let s: Vec<String> = (0..64)
            .map(|i| if valid_idx.contains(&i) { "5".into() } else { "255".into() })
            .collect();
        format!(
            "ts=1733000000000 valid={} min={} max={} avg={} d={} s={}",
            valid_idx.len(), mm, mm, mm,
            d.join(","), s.join(",")
        )
    }

    #[test]
    fn 解析_todf_那一行() {
        let st = tof_parse(&fake_line(&[0, 1, 2], 250));
        match st {
            TofState::Ok(f) => {
                assert_eq!(f.valid, 3);
                assert_eq!(f.dist.len(), 64);
                assert_eq!(f.status.len(), 64);
                assert_eq!(f.dist[0], 250);
                assert_eq!(f.dist[10], 0);
                assert_eq!(f.status[0], 5);
                assert_eq!(f.status[10], 255);
                assert_eq!(f.min_mm, 250);
            }
            _ => panic!("应该解析成功"),
        }
    }

    #[test]
    fn 解析_错误行() {
        match tof_parse("ts=1733 error=no-sensor") {
            TofState::Err(e) => assert_eq!(e, "no-sensor"),
            _ => panic!("应该报错"),
        }
    }

    #[test]
    fn 解析_空的和残缺的() {
        assert!(matches!(tof_parse(""), TofState::Missing));
        assert!(matches!(tof_parse("   "), TofState::Missing));
        // 只有半行（写到一半就断了）——不能被当成好数据
        assert!(matches!(tof_parse("ts=1 valid=2 d=1,2,3"), TofState::Err(_)));
    }


    #[test]
    fn 配色是顺序型且不越界() {
        // 近处亮、远处暗 —— 顺序型（单色深浅），不是彩虹
        assert_eq!(tof_color(0), "#84b9f3");
        assert_eq!(tof_color(TOF_SCALE_MM as i32 + 9999), "#1757ac");
        // ⚠️ 最暗的一步不能比 #1757ac 更深，否则和 #191919 的底色分不开
        for mm in [0, 100, 500, 1000, 2000, 5000] {
            let c = tof_color(mm);
            assert!(c.starts_with('#'), "应该是颜色");
            assert_ne!(c, "#191919", "不能和底色一样");
        }
    }

    // ── 麦克风电平 ───────────────────────────────────────────────
    #[test]
    fn 解析_audio_那一行() {
        let a = audio_parse("ts=1733000000000 peak=1234 rms=456.7 dbfs=-37.1 n=32000")
            .expect("应该解析成功");
        assert_eq!(a.peak, 1234);
        assert_eq!(a.rms, 456.7);
        assert_eq!(a.dbfs, -37.1);
        assert_eq!(a.n, 32000);
    }

    #[test]
    fn 解析_audio_坏数据不误判() {
        assert!(audio_parse("").is_none());
        assert!(audio_parse("   ").is_none());
        // ⚠️ n=0 表示"这一块没采到样本"——不能被当成一个有效的安静读数
        assert!(audio_parse("ts=1 peak=0 rms=0 dbfs=-99 n=0").is_none());
    }

    // ── IMU ─────────────────────────────────────────────────────
    /// ⭐ 回归测试：给一个真 bug 立的碑。
    ///
    /// 第一版 `imu_find` 在循环里用了 `.ok()?` —— 意思是"**这个条目读不到就整个放弃**"。
    /// 而 /sys/bus/iio/devices/ 里有个 `iio_sysfs_trigger`，没有 name 文件；
    /// 读到它就把搜索中断了，后面那个真设备永远找不到。
    ///
    /// ⚠️ 这个测试不是 100% 确定的：readdir 顺序由文件系统决定。
    ///    所以这里**先造坏条目**（多数文件系统按创建顺序返回小目录），
    ///    并造好几个 —— 有 bug 的版本大概率会红。
    #[test]
    fn 找设备时坏条目不该让整个搜索放弃() {
        let base = std::env::temp_dir().join(format!("webd-imu-regress-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        // 先造几个"没有 name 文件"的条目 —— 就是 iio_sysfs_trigger 那种
        for i in 0..8 {
            fs::create_dir_all(base.join(format!("bad{i}"))).unwrap();
        }
        // 再造真设备
        let dev = base.join("good_device");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("name"), "bmi088-accel\n").unwrap();
        fs::write(dev.join("in_accel_scale"), "0.001794\n").unwrap();

        let got = imu_find_in(base.to_str().unwrap());
        let _ = fs::remove_dir_all(&base);

        let (path, scale, who) = got.expect("应该找到 —— 坏条目不该让整个搜索放弃");
        assert!(path.ends_with("good_device"), "找错了：{path}");
        assert!((scale - 0.001794).abs() < 1e-9);
        // ⭐ 顺带钉住：它是**按通道**找到的，而且把设备**自报的名字**带回来了
        assert_eq!(who, "bmi088-accel", "自报的名字要原样带回来给人看");
    }

    #[test]
    fn 一个设备都没有就返回_none() {
        let base = std::env::temp_dir().join(format!("webd-imu-empty-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let got = imu_find_in(base.to_str().unwrap());
        let _ = fs::remove_dir_all(&base);
        assert!(got.is_none());
    }





    // ── IMU · 陀螺仪 ─────────────────────────────────────────────
    /// ⭐ 回归测试：陀螺仪的量程文件是 `in_anglvel_scale`，**不是** `in_accel_scale`。
    /// 两者的兜底都是 1.0 —— 传错文件名**不会报错**，只会让读数差几千倍。
    /// 这里两个文件都造上、值不一样，看它取的是哪个。
    #[test]
    fn 陀螺仪取的是_anglvel_scale_不是_accel_scale() {
        let base = std::env::temp_dir().join(format!("webd-gyro-scale-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let dev = base.join("gyro_dev");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("name"), "bmg160\n").unwrap();
        fs::write(dev.join("in_anglvel_scale"), "0.000266\n").unwrap();
        fs::write(dev.join("in_accel_scale"), "0.001794\n").unwrap();

        let got = gyro_find_in(base.to_str().unwrap());
        let _ = fs::remove_dir_all(&base);

        let (path, scale, who) = got.expect("应该找到陀螺仪");
        assert_eq!(who, "bmg160");
        assert!(path.ends_with("gyro_dev"), "找错了：{path}");
        assert!((scale - 0.000266).abs() < 1e-12, "取错了量程：{scale}");
    }

    #[test]
    fn 名字不对就不该认() {
        // 加速度计那个设备**不能**被当成陀螺仪 —— 两者在同一个目录族里
        let base = std::env::temp_dir().join(format!("webd-gyro-name-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let dev = base.join("accel_dev");
        fs::create_dir_all(&dev).unwrap();
        fs::write(dev.join("name"), "bmi088-accel\n").unwrap();
        fs::write(dev.join("in_accel_scale"), "0.001794\n").unwrap();

        let got = gyro_find_in(base.to_str().unwrap());
        let _ = fs::remove_dir_all(&base);
        assert!(got.is_none(), "加速度计不该被当成陀螺仪");
    }

    #[test]
    fn 角速度换成度每秒() {
        // 1 rad/s = 57.2958 °/s —— 换算错了页面上的数就整体偏，但"看着还是有数"
        let w = GyroReading { x: 1.0, y: 0.0, z: 0.0 };
        let (dx, dy, dz) = w.dps();
        assert!((dx - 57.29578).abs() < 1e-4, "实际 {dx}");
        assert_eq!((dy, dz), (0.0, 0.0));
        // 模长也是同一个物理量：3-4-5 那组
        let w = GyroReading { x: 0.0, y: 0.0, z: 0.0 };
        assert_eq!(w.magnitude(), 0.0);
        let w = GyroReading { x: 3.0, y: 4.0, z: 0.0 };
        assert!((w.magnitude() - 5.0).abs() < 1e-9);
    }


    // ── 面板模型 ─────────────────────────────────────────────────


    #[test]
    fn 工作模式一模块一行_且带那个关键数() {
        let panels = build_panels();
        // 每个模块都要有：标题、总线标签、状态、**一个关键数**（工作模式那一行）
        for p in &panels {
            assert!(!p.title.is_empty());
            assert!(!p.bus.is_empty(), "{} 没有总线标签", p.title);
            assert!(!p.summary.is_empty(), "{} 没有工作模式的关键数", p.title);
        }
        // ⭐ 这几块必须都在（"全面"）—— 少一块就是覆盖有洞
        let titles: Vec<&str> = panels.iter().map(|p| p.title.as_str()).collect();
        for want in ["SoC", "加速器", "音频", "头部 IMU", "ToF", "机身 IMU", "舵机"] {
            assert!(
                titles.iter().any(|t| t.contains(want)),
                "面板里少了「{want}」：{titles:?}"
            );
        }
    }

    #[test]
    fn 灰度_bmp_的头和大小都对() {
        // 造一个 4×2 的小图：第一行暗 [10,20,30,40]，第二行亮 [50,60,70,80]
        let y: Vec<u8> = vec![10, 20, 30, 40, 50, 60, 70, 80];
        let b = nv12_y_to_bmp(&y, 4, 2);
        assert_eq!(&b[0..2], b"BM", "要 BM 开头");
        // 大小 = 14 文件头 + 40 DIB + 1024 调色板 + 4×2 像素（4 已对齐）
        assert_eq!(b.len(), 54 + 1024 + 8);
        assert_eq!(u32::from_le_bytes([b[2], b[3], b[4], b[5]]) as usize, b.len());
        assert_eq!(u16::from_le_bytes([b[28], b[29]]), 8, "每像素 8 位");
        assert_eq!(i32::from_le_bytes([b[18], b[19], b[20], b[21]]), 4, "宽");
        assert_eq!(i32::from_le_bytes([b[22], b[23], b[24], b[25]]), 2, "高");
        // ⚠️ 自下而上：**源图最后一行先存**。
        //    注意像素会被"自动提亮"查表改过，所以这里只比**大小关系**、不比死值。
        let px = &b[54 + 1024..];
        assert!(
            px[0] > px[4],
            "文件里先存的应该是源图最后那行（更亮的那行）：{px:?}"
        );
    }

    #[test]
    fn 自动提亮_把暗帧拉开_但不被单个亮点击穿() {
        // 一帧几乎全暗（10..20），只有一个热像素 255
        let mut y: Vec<u8> = (0..1000).map(|i| 10 + (i % 11) as u8).collect();
        y.push(255);
        let lut = auto_levels_lut(&y);
        // ⚠️ 分位数：那个 255 只占 0.1%，不该把整幅图压扁 →
        //    暗处（~10）应当被压到接近 0，亮处（~20）拉到接近 255
        assert!(lut[10] < 20, "最暗那档该被压到很低，实际 {}", lut[10]);
        assert!(lut[20] > 235, "较亮那档该被拉到接近白，实际 {}", lut[20]);
        // ⭐ gamma：中点必须**高于线性拉伸的 127** —— 这就是"把暗部抬起来"
        //    （实测那帧光做线性拉伸，均值反而从 19.9 掉到 12.2，画面还是黑的）
        assert!(
            lut[15] > 150,
            "gamma 要把中点抬到线性之上（>150），实际 {}",
            lut[15]
        );
        // 单调不减（别把图拉出负片效果）
        for i in 1..256 {
            assert!(lut[i] >= lut[i - 1], "查找表必须单调不减：{i}");
        }
    }

    #[test]
    fn 自动提亮_纯色帧不能除零() {
        // 一整帧同一个值（死黑）：hi 会等于 lo → 不能崩、不能出 NaN
        let y = vec![16u8; 640];
        let lut = auto_levels_lut(&y);
        assert_eq!(lut.len(), 256);
        assert_eq!(lut[16], 0, "该值以下全黑");
        assert_eq!(lut[255], 255);
    }

    #[test]
    fn 灰度_bmp_行要四字节对齐() {
        // 宽 3 → 每行要补 1 个字节到 4
        let y: Vec<u8> = vec![1, 2, 3, 4, 5, 6];
        let b = nv12_y_to_bmp(&y, 3, 2);
        assert_eq!(b.len(), 54 + 1024 + 4 * 2, "行要补齐到 4 的倍数");
        // ⚠️ 补齐的那个字节必须是 0（**不能是像素**）——
        //    不然右边会多出一条假的竖线。每行第 4 个位置分别是第 3、第 7 个字节。
        let px = &b[54 + 1024..];
        assert_eq!(px[3], 0, "第一行尾部的补齐字节");
        assert_eq!(px[7], 0, "第二行尾部的补齐字节");
    }

    #[test]
    fn 图片要内联_所以得有_base64_编码器() {
        // ⚠️ 这条是给"破图"那个坑立的碑：`<img src="/cam.bmp">` 是**子资源请求**，
        //    浏览器不会把页面 URL 里的凭据转发给它 → 401 → 破图。
        //    → 改成 data URI，就需要一个编码器（原来只有解码器）。
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"a"), "YQ==");
        assert_eq!(b64_encode(b"ab"), "YWI=");
        assert_eq!(b64_encode(b"abc"), "YWJj");
        // ⭐ 往返一致：拿解码器验编码器（同一套字母表，最硬的验法）
        for s in ["", "a", "ab", "abc", "k:pass", "user:password", "\u{4f60}\u{597d}"] {
            assert_eq!(
                b64_decode(&b64_encode(s.as_bytes())).unwrap(),
                s.as_bytes().to_vec(),
                "往返不一致：{s}"
            );
        }
    }

    #[test]
    fn 抽样缩图_尺寸和内容都对() {
        // 4×4 的 Y 平面，每个像素值 = 行号
        let y: Vec<u8> = (0..4).flat_map(|r| std::iter::repeat(r as u8).take(4)).collect();
        let (out, w, h) = half_scale(&y, 4, 4);
        assert_eq!((w, h), (2, 2));
        // 隔点抽：取第 0、2 行 × 第 0、2 列 → 行号 0,0,2,2
        assert_eq!(out, vec![0, 0, 2, 2]);
    }

    #[test]
    fn 解析摄像头状态那行() {
        let s = cam_status_parse("ts=1796 state=idle ok=1 w=640 h=480 bytes=460800 mean=87 var=1204")
            .expect("应该解析成功");
        assert_eq!(s.state, "idle");
        assert_eq!((s.w, s.h), (640, 480));
        assert_eq!(s.bytes, 460800);
        assert_eq!(s.var, 1204.0);
        assert_eq!(s.ok, Some(true));
        assert!(cam_status_parse("").is_none());
        assert!(cam_status_parse("   ").is_none());
        // 没有 state 就是残缺的一行，不能当成"空闲"
        assert!(cam_status_parse("ts=1 ok=1").is_none());
    }

    /// ⭐ 「盯着看（租约）」那一行的解析（2026-12-08）
    #[test]
    fn 租约状态能解析出来_而且负的剩余秒数要认得() {
        let w = watch_parse("ts=1 state=watching fps=0.500 secs=10 gap_us=2000000 ends_in_s=7 frames=3 failed=0")
            .expect("该解析成功");
        assert_eq!(w.state, "watching");
        assert_eq!(w.frames, 3);
        assert_eq!(w.ends_in_s, Some(7));

        // ⚠️⚠️ **负数要认得** —— "已过期 3 秒"是**事实**；
        //    读成 0 或 None 都会让判据/页面**谎报**"还在正常看" ✗
        let late = watch_parse("ts=1 state=watching fps=0.5 secs=6 ends_in_s=-3 frames=4")
            .expect("负数也得解析出来");
        assert_eq!(late.ends_in_s, Some(-3));

        // ⚠️ 不在租约里时那一段**缺席** ⇒ None（⛔ 不是 0）
        let idle = watch_parse("ts=1 state=idle reason=timeout secs=10 fps=0.5 frames=5 failed=0")
            .expect("空闲那行也该解析");
        assert_eq!(idle.ends_in_s, None);
        assert_eq!(idle.reason, "timeout");

        // 没有 state = 残缺，别当成"空闲"
        assert!(watch_parse("ts=1 frames=2").is_none());
        assert!(watch_parse("").is_none());
    }

    /// ⭐ MJPEG 的一个 part：**形状就是契约**（浏览器就认这几样）
    /// ⚠️ 这一条**一个转义序列都没写** —— 用字节数表达 CRLF ✓
    ///    （🧪 反斜杠 r n 那种写法，在"多层工具调用 → 文件"的路上**每层少一个反斜杠** ✗，
    ///      写进 Rust 就成了真换行 ⇒ 字面量被劈开 ✗ —— 这一族已经栽了 10 次）
    #[test]
    fn mjpeg的part形状对() {
        let p = mjpeg_part("B", &[0xFF, 0xD8, 0xFF, 0xD9], 12345);
        let crlf = [0x0Du8, 0x0A];
        let with_crlf = |head: &[u8]| {
            let mut w = head.to_vec();
            w.extend_from_slice(&crlf);
            w
        };
        let has = |needle: &[u8]| p.windows(needle.len()).any(|x| x == needle);
        assert!(p.starts_with(&with_crlf(b"--B")), "part 要以 --B + CRLF 开头");
        assert!(has(&with_crlf(b"Content-Type: image/jpeg")), "要有 Content-Type");
        assert!(has(&with_crlf(b"Content-Length: 4")), "要有 Content-Length");
        let mut mono = with_crlf(b"X-Frame-Mono-Us: 12345");
        mono.extend_from_slice(&crlf);
        assert!(has(&mono), "要带采集时刻，而且头和数据之间要空一行");
        assert_eq!(&p[p.len() - 4..], &[0xFF, 0xD9, 0x0D, 0x0A], "part 结尾要跟 CRLF");
    }

    /// ⭐ **这张卡是什么版本** —— 页脚要能一眼看到（吃过亏：残卡在旧卡上看不出来）。
    #[test]
    fn 版本戳要能解析出来_读不到就什么都不显示() {
        let s = "# 注释
NAME=\"radxa_platform\"
VERSION=\"0.1.0\"
BUILD_ID=\"7c1b97e\"
BUILD_DIRTY=\"no\"
";
        assert_eq!(parse_release(s).as_deref(), Some("v0.1.0 · 7c1b97e"));
        // ⚠️ 脏工作区编出来的卡**必须自曝** —— 同一个 commit 编不出它
        let d = s.replace("BUILD_DIRTY=\"no\"", "BUILD_DIRTY=\"yes\"");
        assert_eq!(parse_release(&d).as_deref(), Some("v0.1.0 · 7c1b97e（脏）"));
        // ⚠️ 没有版本号 → **什么都不显示**（不编一个）
        assert_eq!(parse_release("NAME=\"x\"
"), None);
        assert_eq!(parse_release("VERSION=\"\"
"), None, "空版本号也算没有");
        assert_eq!(parse_release(""), None);
        // 缺 commit 也还能显示版本（别因为少一个字段就整块不给）
        assert_eq!(parse_release("VERSION=\"1.2.3\"
").as_deref(), Some("v1.2.3 · "));
    }

    /// ⭐ **这台机器叫什么**（网页副标题那一行）—— 值来自卡里的 `NAME`（[D-049]）。
    ///    🧪 立这条碑的原因：那儿原先**写死**着 `"Radxa Zero 3w"` ⇒ 消费者装上去，
    ///    页面上写着**别人的板名**，而分层判据 B 条一直是绿的（它只认芯片型号）。
    #[test]
    fn 卡名要从版本戳里读_读不到就不显示() {
        let s = "# 注释
NAME=\"Radxa Zero 3w\"
VERSION=\"0.1.0\"
";
        assert_eq!(parse_release_name(s).as_deref(), Some("Radxa Zero 3w"));
        // ⚠️ 读不到 → None ⇒ 页面上那一行**不出现**（⛔ 不编一个名字出来）
        assert_eq!(parse_release_name("VERSION=\"0.1.0\"
"), None);
        // ⚠️ 空值也算**没配**（⛔ 不显示一个空名字）
        assert_eq!(parse_release_name("NAME=\"\"
"), None);
        assert_eq!(parse_release_name(""), None);
        // ⚠️ 名字里带空格 / 中文都要一字不差地留下来
        assert_eq!(parse_release_name("NAME=\"小鸭子 robot 1 号\"
").as_deref(), Some("小鸭子 robot 1 号"));
    }

    /// ⭐⭐ 这条是给一个**真踩过的坑**立的碑：**"还没抓过帧"不是"抓帧失败"**。
    ///
    /// 🧪 症状：开机后摄像头那块一直显示「故障」，点一次「抓取」就好了。
    ///    根因不在 camd —— 是这里的**分支顺序**：`ok == false` 排在前面先命中了，
    ///    而"没抓过"那一行也是 `ok=0` → 于是被报成故障，`error` 还是空的
    ///    （页面上就是「抓帧失败：」后面什么都没有）。
    #[test]
    fn 没抓过帧不是故障() {
        // 新版 camd 的写法
        let never = cam_status_parse("ts=1 state=never ok=0 note=还没抓过帧").unwrap();
        let (st, s) = cam_verdict(Some(&never));
        assert_eq!(st, State::Muted, "⚠️ 没抓过 = 未接入，不是故障：{s}");
        assert!(s.contains("没抓过"), "{s}");

        // ⚠️ 老版 camd（`state=idle ok=0` + note）也得认 —— 部署有先后
        let old = cam_status_parse("ts=1 state=idle ok=0 note=还没抓过帧").unwrap();
        assert_eq!(cam_verdict(Some(&old)).0, State::Muted, "老版写法也要认");

        // 而**真失败**必须还是故障（别为了修这个把那个也放过去）
        let fail = cam_status_parse("ts=1 state=idle ok=0 error=capture-failed steps=3").unwrap();
        let (st, s) = cam_verdict(Some(&fail));
        assert_eq!(st, State::Critical, "{s}");
        assert!(s.contains("capture-failed"), "故障要带上原因：{s}");

        // 抓帧中 · 抓到了 · 一片纯色 · 文件都没有
        let busy = cam_status_parse("ts=1 state=capturing").unwrap();
        assert_eq!(cam_verdict(Some(&busy)).0, State::Busy);
        let good = cam_status_parse("ts=1 state=idle ok=1 w=640 h=480 bytes=460800 mean=91 var=2523").unwrap();
        assert_eq!(cam_verdict(Some(&good)).0, State::Good);
        let flat = cam_status_parse("ts=1 state=idle ok=1 w=640 h=480 bytes=460800 mean=16 var=0.3").unwrap();
        assert_eq!(cam_verdict(Some(&flat)).0, State::Warning, "一片死色");
        assert_eq!(cam_verdict(None).0, State::Muted, "文件都没有 = 未接入");
    }


    /// ⭐⭐ 这条是给一个**真踩过的坑**立的碑：
    /// 改名时把原来的 `page_shell(...)` 留在了片段函数里，于是：
    ///   `/api/debug` → 返回**整页** → JS 把整页塞进 `#live`
    ///   → 页面上出现**两个页头**，而且每次刷新又套一层。
    /// ⚠️ 这类"片段/整页混了"的 bug **不会报错**，只会越长越歪 ——
    ///    所以用测试钉住：片段里不许有 `<html>`/`<header>`。
    #[test]
    fn 片段接口只能给片段_不许带整页的壳() {
        for g in Group::ALL {
            let cards = render_debug_cards(g);
            assert!(cards.contains("<section class=\"card\""), "该有卡片");
            for bad in ["<!doctype", "<html", "<header", "id=\"live\"", "<style"] {
                assert!(
                    !cards.to_lowercase().contains(&bad.to_lowercase()),
                    "调试片段（{}）里不该出现 {bad}",
                    g.key()
                );
            }
        }
        let rows = render_work_rows();
        assert!(rows.contains("class=\"wrow\""), "该有行");
        for bad in ["<!doctype", "<html", "<header", "id=\"live\"", "<style"] {
            assert!(
                !rows.to_lowercase().contains(&bad.to_lowercase()),
                "工作片段里不该出现 {bad}"
            );
        }
    }

    fn 假面板(g: Group, s: State) -> Panel {
        Panel {
            group: g,
            title: "假面板".into(),
            bus: "x".into(),
            state: s,
            summary: "x".into(),
            rows: vec![],
            actions: vec![],
            body: None,
            note: None,
        }
    }

    /// ⭐⭐ 两个一起测，因为它们是**同一件事的两半**：
    ///  ① 只看得到选中的那一组（"更清晰"）；
    ///  ② 但**别组的问题必须还能在子菜单标签上看见** ——
    ///     否则"更清晰"就变成了"看不见"，那是拿可见性换整洁。
    #[test]
    fn 调试模式按组渲染_但别组的状态要在标签上看得见() {
        let panels = build_panels();
        for g in Group::ALL {
            let html = render_debug_cards(g);
            // ① 卡片数量 == 这一组的面板数（一个不多、一个不少）
            let want = panels.iter().filter(|p| p.group == g).count();
            let got = html.matches("<section class=\"card\"").count();
            assert_eq!(got, want, "{} 组的卡片数不对", g.key());
            assert!(want > 0, "{} 组一个面板都没有（那是分组写错了）", g.key());
            // ② 三个标签都在（含没选中的那两个，带它们自己的状态点）
            for t in Group::ALL {
                assert!(html.contains(t.key()), "标签栏缺 {}", t.key());
            }
        }
    }


    #[test]
    fn 页面文案不许写成说明书() {
        // ⛔ 硬规矩：note 最多一行、而且都不长 —— 上一版就是被写成了说明书。
        //    解释、原理、坑 —— 一律进 docs/。
        for p in &build_panels() {
            if let Some(n) = &p.note {
                assert!(n.chars().count() <= 48, "{} 的说明太长了（{} 字）：{n}", p.title, n.chars().count());
                assert!(!n.contains('\n'), "{} 的说明不能换行", p.title);
            }
            for r in &p.rows {
                if let Some(h) = &r.hint {
                    assert!(h.chars().count() <= 30, "{} 的行内说明太长：{h}", r.label);
                }
            }
        }
    }

    // ── IMU · 机身（robotd 写的那一行）──────────────────────────────
    #[test]
    fn 解析机身_imu_那一行() {
        let line = "ts=1796042707562 ok=1 id=200 gx=-0.008858 gy=0.005803 gz=-0.000611 \
                    quat_zero=0 qx=0.00378 qy=0.00365 qz=0.43506 qw=0.90039 \
                    gxb=0.0033 gyb=-0.0100 gzb=-0.9999";
        let s = body_imu_parse(line).expect("应该解析成功");
        assert_eq!(s.ts_ms, 1796042707562);
        assert!(s.ok);
        assert!((s.gyro[0] + 0.008858).abs() < 1e-9);
        assert!((s.gyro[1] - 0.005803).abs() < 1e-9);
        let q = s.quat.expect("四元数应该解析出来");
        assert!((q[3] - 0.90039).abs() < 1e-6, "w 在最后");
        assert!((s.grav[2] + 0.9999).abs() < 1e-9);
    }

    #[test]
    fn 解析机身_imu_没数据的那种行() {
        let s = body_imu_parse("ts=1 ok=0 id=200 error=no-answer").expect("也要能解析");
        assert!(!s.ok);
        assert_eq!(s.error, "no-answer");
        assert!(body_imu_parse("").is_none());
        assert!(body_imu_parse("   ").is_none());
    }

    /// ⭐ 这条是给参考实现那条硬规矩立的碑：
    /// 三个 half 全 0 = SFLP 还没写表，**不是**"姿态为原点"。
    /// 解析成 Some([0,0,0,0]) 就等于编了一个"直立"出来 —— 那是最坏的谎。
    #[test]
    fn 四元数全零必须解析成_没有_而不是零姿态() {
        let s = body_imu_parse("ts=1 ok=1 quat_zero=1 gx=0 gy=0 gz=0").unwrap();
        assert!(s.quat.is_none(), "全零要变成 None，不能是 [0,0,0,0]");
    }


    #[test]
    fn 新鲜度要能看出来() {
        // ⭐ robotd 在 SFLP 没写表时会保留上次好值 —— 所以"值有多旧"必须显示，
        //   否则一个**冻住的**姿态和真的静止长得一模一样。
        assert_eq!(ago_text(1000, 1000), "刚刚");
        assert_eq!(ago_text(1000, 2000), "刚刚");
        assert_eq!(ago_text(0, 999999), "时间戳无效"); // ts 没解析出来时不瞎猜
        assert_eq!(ago_text(-5, 1000), "时间戳无效");
        // 时钟回拨也不能算出负的年龄
        assert_eq!(ago_text(5000, 1000), "刚刚");
        assert_eq!(ago_text(1000, 5000), "4.0 秒前");
        assert_eq!(ago_text(1000, 121000), "2 分前");
    }

    // ── 录音 / 回放 ─────────────────────────────────────────────
    #[test]
    fn 请求行的格式就是给_audiod_的协议() {
        assert_eq!(request_line("rec", 1796), format!("ts=1796 cmd=rec secs={REC_SECS}"));
        assert_eq!(request_line("play", 1796), "ts=1796 cmd=play");
        // ⚠️ 协议里 secs 必须跟着 REC_SECS 走 —— 不然页面上写"录 5 秒"、
        //    实际录 3 秒（或者反过来），而且**两边都不会报错**
        assert!(request_line("rec", 1).contains(&format!("secs={REC_SECS}")));
    }

    #[test]
    fn 解析录音状态那行() {
        let s = audio_status_parse("ts=1796044000000 state=idle cmd=rec ok=1 secs=5 bytes=320044")
            .expect("应该解析成功");
        assert_eq!(s.state, "idle");
        assert_eq!(s.cmd, "rec");
        assert_eq!(s.secs, 5);
        assert_eq!(s.bytes, 320044);
        assert_eq!(s.ok, Some(true));
        assert!(!s.state.is_empty());
    }

    #[test]
    fn 录音状态_失败要说得出原因() {
        let s = audio_status_parse("ts=1 state=idle cmd=play ok=0 error=no-recording").unwrap();
        assert_eq!(s.ok, Some(false));
        assert_eq!(s.error, "no-recording");
        // ⚠️ "还没有录音"和"播放失败"是两回事，别混成一句
        let s2 = audio_status_parse("ts=1 state=idle cmd=play ok=0 error=aplay-failed").unwrap();
        assert_ne!(s.error, s2.error);
    }

    #[test]
    fn 录音状态_空的和残缺的() {
        assert!(audio_status_parse("").is_none());
        assert!(audio_status_parse("   ").is_none());
        // 没有 state 就说明这行不完整 —— 不能当成"idle"
        assert!(audio_status_parse("ts=1 cmd=rec").is_none());
    }

    #[test]
    fn 动作页要能自己跳回首页() {
        // ⭐ 这是"点一次只做一次"的关键：首页每 5 秒自刷，动作不能挂在首页上，
        //    所以动作页必须自己跳回去。
        let h = render_action("🎙 正在录音…", "录 5 秒", 9);
        assert!(h.contains("url=/"), "要有跳回首页的 refresh：{h}");
        assert!(h.contains("content=\"9;"));
        assert!(h.contains("回状态页"));
    }

    #[test]
    fn 电平条的刻度是_db_不是线性() {
        // 满量程 → 100%
        assert!((audio_bar_pct(0.0) - 100.0).abs() < 0.01);
        // 刻度下限 → 0%
        assert!((audio_bar_pct(-60.0) - 0.0).abs() < 0.01);
        // 更安静的也不能是负的
        assert_eq!(audio_bar_pct(-200.0), 0.0);
        // ⭐ 关键：如果是线性刻度，-40dBFS 只有 0.03% 宽 —— 等于看不见。
        //    dB 刻度下它应该是三分之一左右（能看见）。
        let p = audio_bar_pct(-40.0);
        assert!(p > 30.0 && p < 35.0, "dB 刻度下 -40dBFS 应该 ≈33%，实际 {p}");
    }
}
