/*
 * tofd —— 小守护：持续读 ToF，把【最新一帧】写到一个文件里，给别人看
 *
 * ── 为什么是"写文件"而不是"开 socket" ───────────────────────────
 *   webd 是【零依赖的 Rust】，而 ToF 要用 ST 的【C 版 ULD】——
 *   直接链进去要么给 webd 加 C 依赖，要么在 Rust 里重写一遍协议。
 *   写一个文件最省事，而且天然解决了"谁独占 I²C 总线"：
 *   **只有这一个进程碰传感器**，别人只读文件。
 *
 *   写文件用【先写临时文件再 rename】—— rename 是原子的，
 *   读者不会读到写了一半的内容。
 *
 * ── 输出格式（一行，就是为了一眼能读懂）────────────────────────
 *   ts=<毫秒> valid=<有效格数> min=<mm> max=<mm> avg=<mm> d=<64个逗号分隔> s=<64个>
 *   例：
 *     ts=1733000000000 valid=31 min=146 max=1877 avg=301 d=168,171,... s=5,5,...
 *
 *   ⚠️ 故意【不用 JSON】—— webd 那边零依赖，解析一行的 key=value 比引 JSON 库省事得多。
 *
 * ── 用法 ────────────────────────────────────────────────────────
 *   tofd [--bus /dev/i2c-3] [--addr 0x29] [--hz 15] [--out /run/tof.txt]
 *
 * ⚠️ 前提：i2c3 必须已经换到 M0 引脚（rk3566-aic3104 overlay 顺带做了）。
 *    否则传感器不在 0x29 上，这个守护会一直重试。
 */

#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>

extern int  vl5_open(const char *dev_path, uint8_t addr_7bit);
extern void vl5_close(void);
extern int  vl5_is_alive(void);
extern int  vl5_init(void);
extern int  vl5_start(uint8_t freq_hz);
extern int  vl5_stop(void);
extern int  vl5_data_ready(void);
extern int  vl5_get_frame(int16_t *dist_mm, uint8_t *status);

static volatile sig_atomic_t stop = 0;
static void on_sig(int s) { (void)s; stop = 1; }

static long long now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    return (long long)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

/* 先写临时文件再 rename —— 读者永远不会看到写了一半的内容 */
static int write_frame(const char *out, long long ts, const int16_t *d,
                       const uint8_t *st)
{
    char tmp[512];
    snprintf(tmp, sizeof(tmp), "%s.tmp", out);

    FILE *f = fopen(tmp, "w");
    if (!f) return -1;

    int valid = 0, lo = 1 << 30, hi = -1;
    long sum = 0;
    for (int i = 0; i < 64; i++) {
        if (st[i] != 255 && st[i] != 0 && d[i] > 0) {
            valid++;
            if (d[i] < lo) lo = d[i];
            if (d[i] > hi) hi = d[i];
            sum += d[i];
        }
    }

    fprintf(f, "ts=%lld valid=%d min=%d max=%d avg=%ld d=",
            ts, valid, valid ? lo : 0, valid ? hi : 0, valid ? sum / valid : 0);
    for (int i = 0; i < 64; i++) fprintf(f, "%d%s", d[i], i == 63 ? "" : ",");
    fprintf(f, " s=");
    for (int i = 0; i < 64; i++) fprintf(f, "%d%s", st[i], i == 63 ? "" : ",");
    fprintf(f, "\n");
    fclose(f);

    return rename(tmp, out);   /* ⭐ 原子 */
}

/* 出错时也写一行 —— 让网页能显示"为什么没数据"，而不是一直显示旧帧 */
static void write_error(const char *out, const char *msg)
{
    char tmp[512];
    snprintf(tmp, sizeof(tmp), "%s.tmp", out);
    FILE *f = fopen(tmp, "w");
    if (!f) return;
    fprintf(f, "ts=%lld error=%s\n", now_ms(), msg);
    fclose(f);
    rename(tmp, out);
}

int main(int argc, char **argv)
{
    /* ⭐ **机器特有的值从环境变量读**（和 robotd / webd 一个形状）——
     *    于是 unit 里**不写死总线和地址**，那份 unit 保持**可移植**；
     *    这台机器实际挂在哪儿，由 `board/machine.conf` 的 drop-in 给。
     * ⚠️ 默认值是**可覆盖的**（换平台要改的就是这几个默认值，或者干脆不传、让配置给）。
     * 优先级：默认值 ← 环境变量 ← 命令行参数。
     */
    const char *env;
    const char *bus = (env = getenv("TOFD_BUS"))  && *env ? env : "/dev/i2c-3";
    const char *out = (env = getenv("TOFD_OUT"))  && *env ? env : "/run/tofd/frame.txt";
    uint8_t addr    = (env = getenv("TOFD_ADDR")) && *env ? (uint8_t)strtol(env, NULL, 0) : 0x29;
    int hz          = (env = getenv("TOFD_HZ"))   && *env ? atoi(env) : 15;

    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--bus")  && i + 1 < argc) bus  = argv[++i];
        else if (!strcmp(argv[i], "--out") && i + 1 < argc) out = argv[++i];
        else if (!strcmp(argv[i], "--addr") && i + 1 < argc) addr = (uint8_t)strtol(argv[++i], NULL, 0);
        else if (!strcmp(argv[i], "--hz") && i + 1 < argc) hz = atoi(argv[++i]);
        else { fprintf(stderr, "用法: %s [--bus X] [--addr N] [--hz N] [--out FILE]\n", argv[0]); return 2; }
    }

    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);

    printf("tofd: %s @ 0x%02x · %d Hz · 写 %s\n", bus, addr, hz, out);
    fflush(stdout);

    /* ⚠️ 传感器可能还没插、或者 i2c3 的 mux 没换过来 ——
     *    所以这里【一直重试】，而不是失败就退出。
     *    网页那边靠 error= 那行知道"现在为什么没数据"。 */
    for (;;) {
        if (stop) break;

        if (vl5_open(bus, addr) != 0) {
            write_error(out, "open-bus-failed");
            sleep(5);
            continue;
        }
        if (vl5_is_alive() != 1) {
            write_error(out, "no-sensor");
            vl5_close();
            sleep(5);
            continue;
        }
        if (vl5_init() != 0) {           /* 灌固件 ~90 KB，几秒 */
            write_error(out, "init-failed");
            vl5_close();
            sleep(5);
            continue;
        }
        if (vl5_start((uint8_t)hz) != 0) {
            write_error(out, "start-failed");
            vl5_close();
            sleep(5);
            continue;
        }

        printf("tofd: 开始测距\n");
        fflush(stdout);

        int16_t d[64];
        uint8_t st[64];
        int miss = 0;
        int warned = 0;

        while (!stop) {
            int r = vl5_data_ready();
            if (r < 0) {
                if (++miss > 3) { write_error(out, "bus-error"); break; }
                usleep(100 * 1000);
                continue;
            }
            if (r == 0) { usleep(20 * 1000); continue; }
            miss = 0;

            memset(d, 0, sizeof(d));
            memset(st, 0xFF, sizeof(st));
            if (vl5_get_frame(d, st) == 0) {
                // ⚠️ 写失败【必须报出来】。第一版我忽略了返回值，
                //    结果 "/run 是 root 才能写的" 这件事被静默吞了几分钟 ——
                //    现象是"服务 active、日志说开始测距、但文件根本不存在"。
                //    只报第一次，避免每帧刷屏。
                if (write_frame(out, now_ms(), d, st) != 0) {
                    if (!warned) {
                        fprintf(stderr, "tofd: ⚠️ 写 %s 失败: %s"
                                        "（目录存在吗？非 root 用户能写吗？）\n",
                                out, strerror(errno));
                        fflush(stderr);
                        warned = 1;
                    }
                } else {
                    warned = 0;
                }
            }
        }

        vl5_stop();
        vl5_close();
        if (stop) break;
        sleep(2);                        /* 出错后歇一下再重来 */
    }

    write_error(out, "stopped");
    printf("tofd: 退出\n");
    return 0;
}
