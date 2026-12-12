#include "meter.h"
#include <assert.h>
#include <string.h>
#include <stdlib.h>

/* Deterministic randomized test data is separate from performance seeds. */
static uint64_t next_value(uint64_t *state)
{
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    return *state;
}

/* Check arbitrary positive trip counts and wrapping integer initial states. */
static void check_integers(void)
{
    uint64_t state = 113;
    for (unsigned test = 0; test < 1000; ++test) {
        uint64_t seed = next_value(&state);
        uint64_t n = next_value(&state) % 257 + 1;
        uint64_t expected = seed;
        for (uint64_t i = 0; i < n; ++i)
            expected = (((expected + 3) * 5) ^ 7) >> 1;
        assert(pm_integer_dep(n, seed) == expected);
        assert(pm_integer_ilp(n, seed) == expected * 4);
    }
}

/* Varied seeds and short lengths expose missing or reordered operations. */
static void check_floating(void)
{
    const uint64_t f32[] = {0x3f000000, 0x3f400000, 0x3f800000, 0x3fc00000};
    const uint64_t f64[] = {
        UINT64_C(0x3fe0000000000000), UINT64_C(0x3fe8000000000000),
        UINT64_C(0x3ff0000000000000), UINT64_C(0x3ff8000000000000)
    };
    for (uint64_t n = 1; n < 257; ++n) {
        for (unsigned i = 0; i < 4; ++i) {
            assert(pm_f32_dep(n, f32[i]) ==
                   pm_fp_expected(true, false, n, f32[i]));
            assert(pm_f32_ilp(n, f32[i]) ==
                   pm_fp_expected(true, true, n, f32[i]));
            assert(pm_f64_dep(n, f64[i]) ==
                   pm_fp_expected(false, false, n, f64[i]));
            assert(pm_f64_ilp(n, f64[i]) ==
                   pm_fp_expected(false, true, n, f64[i]));
        }
    }
    assert(pm_f32_dep(1, 0x3f800000) == 0x3f800002);
    assert(pm_f64_dep(1, f64[2]) == UINT64_C(0x3ff0000000000002));
}

/* Fault models independently omit multiply, add, or both for normal data. */
static uint64_t skipped_floating(bool narrow, unsigned omit, uint64_t n,
                                 bool independent)
{
    volatile float f = 1;
    volatile double d = 1;
    for (uint64_t i = 0; i < n; ++i) {
        if (!(omit & 1)) {
            f = f * 0x1.000002p0f;
            d = d * 0x1.0000000000001p0;
        }
        if (!(omit & 2)) { f = f + 0x1p-23f; d = d + 0x1p-52; }
    }
    volatile float fs = f;
    volatile double ds = d;
    if (independent)
        for (unsigned i = 0; i < 3; ++i) { fs = fs + f; ds = ds + d; }
    float fv = fs;
    double dv = ds;
    uint32_t fb;
    uint64_t db;
    memcpy(&fb, &fv, sizeof(fb));
    memcpy(&db, &dv, sizeof(db));
    return narrow ? fb : db;
}

/* The old fixed-point identity would fail every negative check here. */
static void reject_skipped_floating(void)
{
    for (uint64_t n = 1; n <= 256; ++n) {
        for (unsigned omit = 1; omit <= 3; ++omit) {
            for (unsigned ilp = 0; ilp < 2; ++ilp) {
                assert(skipped_floating(true, omit, n, ilp != 0) !=
                       pm_fp_expected(true, ilp != 0, n, 0x3f800000));
                assert(skipped_floating(false, omit, n, ilp != 0) !=
                       pm_fp_expected(false, ilp != 0, n,
                                      UINT64_C(0x3ff0000000000000)));
            }
        }
    }
}

/* Every vector lane and array element is checked with canary endpoints. */
static void check_arrays(bool avx2)
{
    double source[68], second[68], output[68];
    for (size_t n = 4; n <= 64; n += 4) {
        for (size_t i = 0; i < 68; ++i) {
            source[i] = (double)(i + 1);
            second[i] = (double)(i + 3);
            output[i] = -99;
        }
        pm_scalar(output + 1, source + 1, n);
        for (size_t i = 1; i <= n; ++i)
            assert(output[i] == 2 * source[i]);
        pm_sse2(output + 1, source + 1, n);
        for (size_t i = 1; i <= n; ++i)
            assert(output[i] == 2 * source[i]);
        if (avx2) pm_avx2(output + 1, source + 1, n);
        for (size_t i = 1; i <= n; ++i)
            assert(output[i] == 2 * source[i]);
        pm_copy(output + 1, source + 1, n);
        for (size_t i = 1; i <= n; ++i) assert(output[i] == source[i]);
        pm_triad(output + 1, source + 1, second + 1, n);
        for (size_t i = 1; i <= n; ++i)
            assert(output[i] == source[i] + 2 * second[i]);
        assert(output[0] == -99 && output[n + 1] == -99);
    }
}

/* Random input branch transitions and partial ring walks catch empty loops. */
static void check_control(void)
{
    uint64_t state = 113, data[257], ring[257];
    for (size_t n = 1; n <= 257; ++n) {
        uint64_t expected = 0;
        for (size_t i = 0; i < n; ++i) {
            uint64_t v = next_value(&state);
            data[i] = v;
            expected = (expected ^ v) + ((v & 1) ? 3 * v : v);
            ring[i] = (i + 1) % n;
        }
        assert(pm_branch(data, n) == expected);
        for (size_t steps = 1; steps < n * 2; ++steps)
            assert(pm_chase(ring, steps, 0) == steps % n);
    }
}

/* Test both sides of the fixed-sweep cutoff with complete array oracles. */
static void check_memory_boundary(size_t n)
{
    double *a = malloc((n + 2) * sizeof(*a));
    double *b = malloc(n * sizeof(*b));
    double *c = malloc(n * sizeof(*c));
    assert(a && b && c);
    a[0] = -99;
    a[n + 1] = -99;
    for (size_t i = 0; i < n; ++i) {
        b[i] = (double)(i % 1024 + 1);
        c[i] = (double)(i % 127 + 1);
    }
    pm_copy(a + 1, b, n);
    for (size_t i = 0; i < n; ++i) assert(a[i + 1] == b[i]);
    pm_triad(a + 1, b, c, n);
    for (size_t i = 0; i < n; ++i)
        assert(a[i + 1] == b[i] + 2 * c[i]);
    assert(a[0] == -99 && a[n + 1] == -99);
    free(a);
    free(b);
    free(c);
}

/* Exercise bounded kernels without gathering any performance statistics. */
int main(int argc, char **argv)
{
    bool avx2 = argc == 2 && strcmp(argv[1], "avx2") == 0;
    check_integers();
    check_floating();
    reject_skipped_floating();
    check_arrays(avx2);
    check_control();
    const size_t sizes[] = {10921, 10922, 10923, 16383, 16384, 16385};
    for (size_t i = 0; i < sizeof(sizes) / sizeof(sizes[0]); ++i)
        check_memory_boundary(sizes[i]);
    _Atomic uint64_t value = 0;
    pm_atomic(&value, 113);
    assert(atomic_load(&value) == 113);
    return 0;
}
