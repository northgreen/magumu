#include "work.h"
#include <stdlib.h>
#include <string.h>

/* Portable unsigned oracle, intentionally independent of assembly. */
uint64_t pm_integer_expected(uint64_t n)
{
    uint64_t value = 1;
    for (uint64_t i = 0; i < n; ++i) {
        value += 3;
        value *= 5;
        value ^= 7;
        value >>= 1;
    }
    return value;
}

/* Reproducible nonzero xorshift state for initialization only. */
static uint64_t random_next(uint64_t *state)
{
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    return *state;
}

/* Fisher-Yates orders vertices; adjacent vertices form one full cycle. */
static bool initialize_cycle(struct pm_work *work)
{
    size_t n = work->n;
    uint64_t *order = malloc(n * sizeof(*order));
    if (!order) return false;
    work->next = malloc(n * sizeof(*work->next));
    if (!work->next) {
        free(order);
        return false;
    }
    for (size_t i = 0; i < n; ++i) order[i] = i;
    uint64_t seed = 20261212;
    for (size_t i = n - 1; i > 0; --i) {
        size_t j = random_next(&seed) % (i + 1);
        uint64_t t = order[i];
        order[i] = order[j];
        order[j] = t;
    }
    for (size_t i = 0; i < n; ++i)
        work->next[order[i]] = order[(i + 1) % n];
    free(order);
    work->expected = 0;
    return true;
}

/* Initialize bounded arrays and expected checksums outside timing. */
bool pm_initialize_data(struct pm_work *work)
{
    enum pm_kind kind = work->sample.spec.kind;
    if (kind == K_CHASE) return initialize_cycle(work);
    if (kind < K_SCALAR || kind > K_TRIAD) return true;
    size_t bytes = work->n * sizeof(double);
    work->b = malloc(bytes);
    if (kind != K_BRANCH) work->a = calloc(1, bytes);
    if (kind == K_TRIAD) work->c = malloc(bytes);
    if (!work->b || (kind != K_BRANCH && !work->a) ||
        (kind == K_TRIAD && !work->c)) return false;
    uint64_t seed = 20261212;
    bool predictable = !strcmp(work->sample.spec.mode, "predictable");
    for (size_t i = 0; i < work->n; ++i) {
        work->b[i] = (double)(i % 1024 + 1);
        if (work->c) work->c[i] = (double)(i % 127 + 1);
        if (kind != K_BRANCH) continue;
        uint64_t v = predictable ? i * 2 : random_next(&seed);
        ((uint64_t *)work->b)[i] = v;
        work->expected = (work->expected ^ v) + ((v & 1) ? 3 * v : v);
    }
    return true;
}

/* Dispatch only after capability checks at catalog construction. */
void pm_execute_serial(struct pm_work *w)
{
    switch (w->sample.spec.kind) {
    case K_INTEGER_DEP: w->result = pm_integer_dep(PM_STEPS, 1); break;
    case K_INTEGER_ILP: w->result = pm_integer_ilp(PM_STEPS, 1); break;
    case K_F32_DEP: w->result = pm_f32_dep(PM_STEPS, 0x3f800000); break;
    case K_F32_ILP: w->result = pm_f32_ilp(PM_STEPS, 0x3f800000); break;
    case K_F64_DEP:
        w->result = pm_f64_dep(PM_STEPS, UINT64_C(0x3ff0000000000000));
        break;
    case K_F64_ILP:
        w->result = pm_f64_ilp(PM_STEPS, UINT64_C(0x3ff0000000000000));
        break;
    case K_SCALAR: pm_scalar(w->a, w->b, w->n); break;
    case K_SSE2: pm_sse2(w->a, w->b, w->n); break;
    case K_AVX2: pm_avx2(w->a, w->b, w->n); break;
    case K_BRANCH:
        w->result = pm_branch((uint64_t *)w->b, w->n); break;
    case K_CHASE: w->result = pm_chase(w->next, w->n, 0); break;
    case K_COPY: pm_copy(w->a, w->b, w->n); break;
    case K_TRIAD: pm_triad(w->a, w->b, w->c, w->n); break;
    default: break;
    }
}

/* Compare complete output arrays, including the final element. */
static bool check_arrays(const struct pm_work *w)
{
    enum pm_kind kind = w->sample.spec.kind;
    for (size_t i = 0; i < w->n; ++i) {
        double expected = w->b[i] * 2;
        if (kind == K_COPY) expected = w->b[i];
        if (kind == K_TRIAD) expected = w->b[i] + 2 * w->c[i];
        if (w->a[i] != expected) return false;
    }
    return true;
}

/* Validate exact floating bit patterns and every integer output. */
bool pm_check_data(struct pm_work *w)
{
    enum pm_kind kind = w->sample.spec.kind;
    if (kind == K_INTEGER_DEP)
        return w->result == pm_integer_expected(PM_STEPS);
    if (kind == K_INTEGER_ILP)
        return w->result == pm_integer_expected(PM_STEPS) * 4;
    if (kind >= K_F32_DEP && kind <= K_F64_ILP) {
        bool narrow = kind == K_F32_DEP || kind == K_F32_ILP;
        bool independent = kind == K_F32_ILP || kind == K_F64_ILP;
        uint64_t seed = narrow ? UINT64_C(0x3f800000) :
                                UINT64_C(0x3ff0000000000000);
        return w->result == pm_fp_expected(narrow, independent,
                                           PM_STEPS, seed);
    }
    if (kind == K_CHASE) {
        uint64_t expected = w->next[w->next[0]];
        return w->result == w->expected &&
               pm_chase(w->next, 1, 0) == w->next[0] &&
               pm_chase(w->next, 2, 0) == expected;
    }
    if (kind == K_BRANCH)
        return w->result == w->expected;
    return check_arrays(w);
}
