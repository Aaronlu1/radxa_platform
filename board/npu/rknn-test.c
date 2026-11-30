/*
 * 最小 RKNN 测试：把一个真模型跑起来，并量出耗时
 *
 * ── 它要证明什么 ────────────────────────────────────────────────
 *   "librknnrt.so 装上了" ≠ "NPU 能用"。这条链上有三处可能断：
 *     ① 内核驱动没绑定        → rknn_init 直接失败
 *     ② 设备树节点是 disabled → 同上
 *     ③ 运行时版本比模型旧     → rknn_init 返回一个数字、【没有任何解释】
 *   所以必须【跑一个真模型】才算数。
 *
 *   ⭐ 而且我们要看的是【耗时】—— NPU 跑一个 320x320 的检测器应该是毫秒级。
 *      如果慢到几十上百毫秒，那多半是在 CPU 上跑的（或者根本没跑）。
 *      "跑通了"和"跑在 NPU 上"是两件事。
 *
 * ── 用法 ────────────────────────────────────────────────────────
 *   rknn-test <模型.rknn> [跑几遍，默认 20]
 *   例： sudo rknn-test duck_detect.rknn 20
 *
 * ── 编译 ────────────────────────────────────────────────────────
 *   gcc -O2 -I<include 目录> rknn-test.c -o rknn-test -lrknnrt
 *   （librknnrt.so 在 /usr/lib/，ldconfig 过了就能 -lrknnrt）
 */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#include "rknn_api.h"

static double now_ms(void)
{
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000.0 + ts.tv_nsec / 1000000.0;
}

static const char *fmt_name(rknn_tensor_format f)
{
    switch (f) {
    case RKNN_TENSOR_NCHW: return "NCHW";
    case RKNN_TENSOR_NHWC: return "NHWC";
    default: return "?";
    }
}

static const char *type_name(rknn_tensor_type t)
{
    switch (t) {
    case RKNN_TENSOR_FLOAT32: return "float32";
    case RKNN_TENSOR_FLOAT16: return "float16";
    case RKNN_TENSOR_INT8:    return "int8";
    case RKNN_TENSOR_UINT8:   return "uint8";
    default: return "?";
    }
}

int main(int argc, char **argv)
{
    const char *model_path = (argc > 1) ? argv[1] : "duck_detect.rknn";
    int iters = (argc > 2) ? atoi(argv[2]) : 20;

    printf("=== RKNN 测试 ===\n模型 %s · 跑 %d 遍\n\n", model_path, iters);

    /* ── 读模型 ── */
    FILE *f = fopen(model_path, "rb");
    if (!f) { perror("打不开模型"); return 2; }
    fseek(f, 0, SEEK_END);
    long sz = ftell(f);
    fseek(f, 0, SEEK_SET);
    void *model = malloc((size_t)sz);
    if (fread(model, 1, (size_t)sz, f) != (size_t)sz) { perror("读不全"); return 2; }
    fclose(f);
    printf("1) 模型 %ld 字节\n", sz);

    /* ── init ── */
    rknn_context ctx = 0;
    int ret = rknn_init(&ctx, model, (uint32_t)sz, 0, NULL);
    printf("2) rknn_init 返回 %d %s\n", ret, ret == 0 ? "✅" : "❌");
    if (ret != 0) {
        printf("\n   ⚠️ 失败通常是这三件事之一：\n"
               "      · 内核驱动没绑定（dmesg | grep rknpu）\n"
               "      · 设备树节点 disabled（/proc/device-tree/npu@fde40000/status）\n"
               "      · 运行时比模型旧 —— rknn_init 只给一个数字，不给解释\n");
        return 1;
    }

    /* ── 版本 ── */
    rknn_sdk_version ver;
    if (rknn_query(ctx, RKNN_QUERY_SDK_VERSION, &ver, sizeof(ver)) == 0)
        printf("3) SDK api=%s  driver=%s\n", ver.api_version, ver.drv_version);

    /* ── 输入输出属性 ── */
    rknn_input_output_num io;
    if (rknn_query(ctx, RKNN_QUERY_IN_OUT_NUM, &io, sizeof(io)) != 0) {
        printf("查 IO 数量失败\n"); return 1;
    }
    printf("4) 输入 %u 个 · 输出 %u 个\n", io.n_input, io.n_output);

    rknn_tensor_attr in;
    memset(&in, 0, sizeof(in));
    in.index = 0;
    rknn_query(ctx, RKNN_QUERY_INPUT_ATTR, &in, sizeof(in));
    printf("   输入[0]: %s  %s  dims=[", type_name(in.type), fmt_name(in.fmt));
    for (uint32_t i = 0; i < in.n_dims; i++) printf("%u%s", in.dims[i], i + 1 < in.n_dims ? "," : "");
    printf("]  %u 字节\n", in.size);

    for (uint32_t o = 0; o < io.n_output; o++) {
        rknn_tensor_attr out;
        memset(&out, 0, sizeof(out));
        out.index = o;
        rknn_query(ctx, RKNN_QUERY_OUTPUT_ATTR, &out, sizeof(out));
        printf("   输出[%u]: %s  %s  dims=[", o, type_name(out.type), fmt_name(out.fmt));
        for (uint32_t i = 0; i < out.n_dims; i++) printf("%u%s", out.dims[i], i + 1 < out.n_dims ? "," : "");
        printf("]  %u 字节\n", out.size);
    }

    /* ── 喂一个假输入（全 0）── 我们只想知道"能不能跑"，不在乎结果对不对 */
    void *indata = calloc(1, in.size);
    memset(indata, 114, in.size);          /* 114 = YOLO 常用的灰底填充值 */
    rknn_input inputs[1];
    memset(inputs, 0, sizeof(inputs));
    inputs[0].index = 0;
    inputs[0].type  = in.type;
    inputs[0].fmt   = in.fmt;
    inputs[0].size  = in.size;
    inputs[0].buf   = indata;
    ret = rknn_inputs_set(ctx, 1, inputs);
    printf("5) rknn_inputs_set 返回 %d %s\n", ret, ret == 0 ? "✅" : "❌");

    /* ── 跑，并计时 ── */
    printf("6) 跑 %d 遍，计时：\n", iters);
    double t0 = now_ms();
    for (int i = 0; i < iters; i++) {
        ret = rknn_run(ctx, NULL);
        if (ret != 0) { printf("   第 %d 遍 rknn_run 返回 %d ❌\n", i, ret); break; }
    }
    double dt = now_ms() - t0;
    printf("   总耗时 %.1f ms · 平均 %.2f ms/次\n", dt, dt / iters);

    /* ── 取输出 ── */
    rknn_output outputs[8];
    memset(outputs, 0, sizeof(outputs));
    uint32_t nout = io.n_output > 8 ? 8 : io.n_output;
    for (uint32_t i = 0; i < nout; i++) { outputs[i].index = i; outputs[i].want_float = 1; }
    ret = rknn_outputs_get(ctx, nout, outputs, NULL);
    printf("7) rknn_outputs_get 返回 %d %s\n", ret, ret == 0 ? "✅" : "❌");
    if (ret == 0) {
        float *o0 = (float *)outputs[0].buf;
        int n0 = (int)(outputs[0].size / sizeof(float));
        float mn = 1e9f, mx = -1e9f, sum = 0;
        for (int i = 0; i < n0; i++) {
            if (o0[i] < mn) mn = o0[i];
            if (o0[i] > mx) mx = o0[i];
            sum += o0[i];
        }
        printf("   输出[0]: %d 个 float · min=%.4f max=%.4f 均值=%.4f\n",
               n0, mn, mx, n0 ? sum / n0 : 0.0f);
        rknn_outputs_release(ctx, nout, outputs);
    }

    rknn_destroy(ctx);
    free(indata);
    free(model);

    printf("\n=== ✅ 跑通了 ===\n");
    printf("⭐ 怎么读这个结果：\n");
    printf("   · 耗时是【毫秒级】   → 在 NPU 上\n");
    printf("   · 耗时是【上百毫秒】 → 多半在 CPU 上跑，得查\n");
    printf("   · 输出全 0 或很怪    → 正常，我喂的是【假输入】；\n");
    printf("                          这里只证明「能跑」，不证明「算得对」\n");
    return 0;
}
