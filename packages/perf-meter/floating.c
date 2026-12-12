#include "meter.h"
#include <string.h>

/* Volatile binary32 stores enforce two independent rounding steps. */
static uint64_t expected_f32(bool independent, uint64_t n, uint64_t seed)
{
    uint32_t bits = (uint32_t)seed;
    float initial;
    memcpy(&initial, &bits, sizeof(initial));
    volatile float value = initial;
    for (uint64_t i = 0; i < n; ++i) {
        volatile float product = value * 0x1.000002p0f;
        value = product + 0x1p-23f;
    }
    volatile float sum = value;
    if (independent)
        for (unsigned i = 0; i < 3; ++i) sum = sum + value;
    float result = sum;
    memcpy(&bits, &result, sizeof(bits));
    return bits;
}

/* Volatile binary64 stores prohibit contraction and extended evaluation. */
static uint64_t expected_f64(bool independent, uint64_t n, uint64_t seed)
{
    double initial;
    memcpy(&initial, &seed, sizeof(initial));
    volatile double value = initial;
    for (uint64_t i = 0; i < n; ++i) {
        volatile double product = value * 0x1.0000000000001p0;
        value = product + 0x1p-52;
    }
    volatile double sum = value;
    if (independent)
        for (unsigned i = 0; i < 3; ++i) sum = sum + value;
    double result = sum;
    uint64_t bits;
    memcpy(&bits, &result, sizeof(bits));
    return bits;
}

/* Portable scalar oracle shares no executable code with assembly kernels. */
uint64_t pm_fp_expected(bool narrow, bool independent, uint64_t n,
                        uint64_t seed)
{
    return narrow ? expected_f32(independent, n, seed) :
                    expected_f64(independent, n, seed);
}
