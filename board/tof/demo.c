/*
 * 最小 ToF demo：灌固件 → 启动测距 → 打一帧 8x8 距离矩阵
 *
 * ── 它要证明什么 ────────────────────────────────────────────────
 *   只证明一件事：**硬件真的能出数据**。
 *   （不是"服务起来了"，不是"没报错" —— 是屏幕上出现**随距离变化的数字**。）
 *
 * ── 用到的东西 ──────────────────────────────────────────────────
 *   ST 的 Ultra Lite Driver（BSD-3-Clause）+ 参考实现写的 Linux 平台层。
 *   ⚠️ 这些【不复制进我们仓库】，编译时从本地的参考仓取
 *      （~/microduck/tof/vendor/）—— 见 build.sh。
 *
 *   编译：见同目录 build.sh
 *   用法：sudo ./vl53l5cx-demo [/dev/i2c-3] [0x29]
 */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* shim.c 提供的扁平 API（声明在这里，省得引它的头） */
extern int  vl5_open(const char *dev_path, uint8_t addr_7bit);
extern void vl5_close(void);
extern int  vl5_is_alive(void);
extern int  vl5_init(void);
extern int  vl5_start(uint8_t freq_hz);
extern int  vl5_stop(void);
extern int  vl5_data_ready(void);
extern int  vl5_get_frame(int16_t *dist_mm, uint8_t *status);

/* 目标状态码（ST ULD 的定义，抄来只为打印时好读） */
static const char *status_name(uint8_t s)
{
    switch (s) {
    case 5:  return "有效";
    case 6:  return "有效(大目标)";
    case 9:  return "有效(合并)";
    case 255: return "--";
    case 0:  return "无目标";
    case 1:  return "信号弱";
    case 2:  return "目标相位";
    case 7:  return "包裹";
    case 12: return "低信号";
    default: return "?";
    }
}

static void print_frame(const int16_t *d, const uint8_t *st, int n)
{
    printf("      ");
    for (int x = 0; x < 8; x++) printf("%7d", x);
    printf("\n");
    for (int y = 0; y < 8; y++) {
        printf("   %d  ", y);
        for (int x = 0; x < 8; x++) {
            int i = y * 8 + x;
            if (st[i] == 255 || st[i] == 0)
                printf("      .");
            else
                printf("%7d", d[i]);
        }
        printf("\n");
    }
    (void)n;

    /* 汇总：有效的那些格子里，最近/最远/平均 */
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
    if (valid) printf("   有效格 %d/64 · 最近 %d mm · 最远 %d mm · 平均 %ld mm\n",
                      valid, lo, hi, sum / valid);
    else       printf("   ⚠️ 一个有效格都没有\n");
}

int main(int argc, char **argv)
{
    const char *bus = (argc > 1) ? argv[1] : "/dev/i2c-3";
    uint8_t addr    = (argc > 2) ? (uint8_t)strtol(argv[2], NULL, 0) : 0x29;

    printf("=== VL53L5CX demo ===\n");
    printf("总线 %s · 地址 0x%02x\n\n", bus, addr);

    if (vl5_open(bus, addr) != 0) {
        perror("打不开总线（试试 sudo）");
        return 2;
    }

    int alive = vl5_is_alive();
    printf("1) 传感器应答 : %s\n", alive == 1 ? "✅" : "❌");
    if (alive != 1) { vl5_close(); return 1; }

    printf("2) 灌固件 + 配置 (约 90 KB，几秒)…\n");
    fflush(stdout);
    int rc = vl5_init();
    printf("   vl53l5cx_init 返回 %d %s\n", rc, rc == 0 ? "✅" : "❌");
    if (rc) { vl5_close(); return 1; }

    printf("3) 启动测距（8x8 @ 15 Hz）…\n");
    rc = vl5_start(15);
    printf("   vl53l5cx_start_ranging 返回 %d %s\n", rc, rc == 0 ? "✅" : "❌");
    if (rc) { vl5_close(); return 1; }

    int16_t dist[64];
    uint8_t status[64];
    int frames = 0;

    printf("4) 收帧：\n\n");
    for (int t = 0; t < 100 && frames < 3; t++) {
        int r = vl5_data_ready();
        if (r < 0) { printf("   总线出错\n"); break; }
        if (r == 0) { usleep(100 * 1000); continue; }

        memset(dist, 0, sizeof(dist));
        memset(status, 0xFF, sizeof(status));
        if (vl5_get_frame(dist, status) == 0) {
            frames++;
            printf("   --- 第 %d 帧 ---\n", frames);
            print_frame(dist, status, 64);
            printf("\n");
        }
    }

    vl5_stop();
    vl5_close();

    printf("=== %s ===\n", frames ? "✅ 收到帧了 —— 硬件真的能出数据" : "❌ 一帧都没收到");
    return frames ? 0 : 1;
}
