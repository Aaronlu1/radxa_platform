/*
 * 探测 i2c 上的 ST ToF 传感器：是哪一代？
 *
 * ── 为什么需要这个 ──────────────────────────────────────────────
 *   VL53L5CX 和 VL53L8CX 共用一套【分页寄存器】映射，但【需要不同的固件】。
 *   而且启动时要往传感器里灌约 90 KB 固件 —— 灌错一代会被拒，还可能灌到一半炸。
 *   所以"是哪一代"必须【在任何驱动加载之前】先问清楚。
 *
 *   两代还有个区别：VL53L5CX/8CX 都不是靠内核驱动工作的 ——
 *   ST 的 Ultra Lite Driver 是【用户态】的，直接走 /dev/i2c-N。
 *   所以这个探测程序也不该依赖任何内核驱动。这就是它故意写这么小的原因。
 *
 * ── 手法（ST 的分页寄存器）──────────────────────────────────────
 *   1. 往 0x7FFF 写 0x00   选 bank 0
 *   2. 从 0x0000 读 2 字节  = device_id, revision_id
 *   3. 往 0x7FFF 写 0x02   把 bank 还原（即使第 2 步失败也还原 ——
 *                          让"重试/换地址再试"从一个已知状态开始）
 *
 *   revision_id: 0x02 = VL53L5CX · 0x0C = VL53L8CX
 *
 * ── 出处 ────────────────────────────────────────────────────────
 *   这个手法来自参考实现的 ~/microduck/tof/vendor/probe.c
 *   （它也是 60 行 ioctl，注释里明说"独立写是为了避免先有鸡还是先有蛋"）。
 *   这里是我们自己的实现，但思路一致 —— 记在这里以免以后以为是凭空来的。
 *
 * 编译：  gcc -O2 -o probe-tof probe-tof.c
 * 用法：  probe-tof [/dev/i2c-3] [0x29]
 */

#include <fcntl.h>
#include <linux/i2c.h>
#include <linux/i2c-dev.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

/* 写一个 16 位寄存器地址 + 1 字节值 */
static int wr_reg8(int fd, uint8_t addr7, uint16_t reg, uint8_t value)
{
    uint8_t buf[3] = { (uint8_t)(reg >> 8), (uint8_t)reg, value };
    struct i2c_msg msg = { .addr = addr7, .flags = 0, .len = 3, .buf = buf };
    struct i2c_rdwr_ioctl_data data = { .msgs = &msg, .nmsgs = 1 };
    return ioctl(fd, I2C_RDWR, &data) < 0 ? -1 : 0;
}

/* 先寻址 16 位寄存器，再读回 len 字节 */
static int rd_reg(int fd, uint8_t addr7, uint16_t reg, uint8_t *out, uint16_t len)
{
    uint8_t idx[2] = { (uint8_t)(reg >> 8), (uint8_t)reg };
    struct i2c_msg msgs[2] = {
        { .addr = addr7, .flags = 0,        .len = 2,   .buf = idx },
        { .addr = addr7, .flags = I2C_M_RD, .len = len, .buf = out },
    };
    struct i2c_rdwr_ioctl_data data = { .msgs = msgs, .nmsgs = 2 };
    return ioctl(fd, I2C_RDWR, &data) < 0 ? -1 : 0;
}

int main(int argc, char **argv)
{
    const char *bus = (argc > 1) ? argv[1] : "/dev/i2c-3";
    uint8_t addr = (argc > 2) ? (uint8_t)strtol(argv[2], NULL, 0) : 0x29;

    printf("探 %s @ 0x%02x\n\n", bus, addr);

    int fd = open(bus, O_RDWR);
    if (fd < 0) {
        perror("打不开总线（试试 sudo；/dev/i2c-* 是 root:i2c 0660）");
        return 2;
    }

    uint8_t ident[2] = { 0, 0 };
    int rc = 0;
    if (wr_reg8(fd, addr, 0x7FFF, 0x00)) rc = -1;          /* 选 bank 0 */
    if (!rc && rd_reg(fd, addr, 0x0000, ident, 2)) rc = -1; /* 读 ID */
    if (wr_reg8(fd, addr, 0x7FFF, 0x02) && !rc) rc = -1;    /* 还原 bank */
    close(fd);

    if (rc) {
        printf("  ❌ 没有应答 —— 那个地址上没东西，或者总线不对\n");
        return 1;
    }

    printf("  device_id   = 0x%02x\n", ident[0]);
    printf("  revision_id = 0x%02x\n", ident[1]);
    printf("  传感器型号  : ");
    switch (ident[1]) {
    case 0x02: printf("VL53L5CX ✅\n"); break;
    case 0x0C: printf("VL53L8CX ✅\n"); break;
    default:   printf("⚠️ 不是常见的 0x02(L5CX) / 0x0C(L8CX) —— 再确认一下\n"); break;
    }
    return 0;
}
