#include "work.h"
#include <math.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

/* Sorting only touches the local statistics copy. */
static int compare_double(const void *a, const void *b)
{
    double x = *(const double *)a, y = *(const double *)b;
    return (x > y) - (x < y);
}

/* The median and MAD use standard-work nanoseconds throughout. */
static void statistics(struct pm_sample *sample)
{
    double sorted[PM_BATCHES], deviations[PM_BATCHES];
    memcpy(sorted, sample->raw, sizeof(sorted));
    qsort(sorted, PM_BATCHES, sizeof(double), compare_double);
    sample->median = sorted[PM_BATCHES / 2];
    for (unsigned i = 0; i < PM_BATCHES; ++i)
        deviations[i] = fabs(sample->raw[i] - sample->median);
    qsort(deviations, PM_BATCHES, sizeof(double), compare_double);
    sample->mad = deviations[PM_BATCHES / 2];
}

/* Thread CPU time supplements elapsed time for the calling thread. */
static uint64_t thread_cpu_now(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_THREAD_CPUTIME_ID, &t)) return 0;
    return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec;
}

/* Measure framework checks or empty worker release as separate overhead. */
static double overhead(struct pm_work *work, uint64_t repeats,
                       struct pm_run *run)
{
    uint64_t before = pm_now();
    if (work->sample.spec.kind >= K_PARALLEL)
        pm_pool_execute(work, 0, run);
    else {
        for (uint64_t i = 0; i < repeats; ++i) {
            if (pm_expired(run)) break;
        }
    }
    return (double)(pm_now() - before);
}

/* Time one batch and reject incorrect outputs before accepting its time. */
static int timed_batch(struct pm_work *work, uint64_t repeats,
                       struct pm_run *run, double *elapsed, double *cpu)
{
    uint64_t cpu_before = thread_cpu_now(), before = pm_now();
    int code = pm_work_execute(work, repeats, run);
    *elapsed = (double)(pm_now() - before);
    *cpu = (double)(thread_cpu_now() - cpu_before);
    for (unsigned i = 0; i < work->created; ++i)
        *cpu += work->workers[i].cpu_ns;
    if (code) return code;
    if (pm_expired(run)) return pm_cancelled ? 130 : 6;
    if (!pm_work_check(work)) return 4;
    if (!isfinite(*elapsed) || *elapsed <= 0) return 7;
    return 0;
}

/* Calibrate fixed standards, never alter the declared work quantity. */
static int calibrate(struct pm_work *work, struct pm_sample *sample,
                     struct pm_run *run)
{
    double elapsed = 0, cpu = 0;
    sample->repeats = 1;
    for (;;) {
        int code = timed_batch(work, sample->repeats, run, &elapsed, &cpu);
        if (code) return code;
        if (elapsed >= 20000000) {
            sample->overhead = overhead(work, sample->repeats, run);
            if (sample->overhead / elapsed < 0.01) return 0;
            /* Only fixed pool-release overhead can amortize with repeats. */
            if (work->sample.spec.kind < K_PARALLEL ||
                elapsed >= 50000000) return 5;
        }
        if (sample->repeats > UINT64_MAX / 2) return 6;
        sample->repeats *= 2;
    }
}

/* Nine accepted batches retain both total and normalized raw times. */
static int measure_sample(struct pm_work *work, struct pm_sample *sample,
                          struct pm_run *run)
{
    int code = calibrate(work, sample, run);
    if (code) return code;
    for (unsigned i = 0; i < PM_BATCHES; ++i) {
        if (pm_expired(run)) return pm_cancelled ? 130 : 6;
        fprintf(stderr, "sample %s threads=%u batch=%u/%d\n",
                sample->spec.id, sample->threads, i + 1, PM_BATCHES);
        double elapsed, cpu;
        code = timed_batch(work, sample->repeats, run, &elapsed, &cpu);
        if (code) return code;
        sample->raw_batch[i] = elapsed;
        sample->raw[i] = elapsed / (double)sample->repeats;
        sample->cpu_ns += cpu / (double)sample->repeats / PM_BATCHES;
        ++sample->count;
    }
    statistics(sample);
    return 0;
}

/* Correctness and warmup run before timing with the same ownership. */
static int collect_sample(struct pm_run *run, struct pm_sample *sample)
{
    size_t bytes = sample->spec.bytes;
    size_t peak = bytes + 1048576;
    if (sample->spec.kind == K_CHASE) peak += bytes;
    if (sample->threads > 1) peak += (size_t)sample->threads * 131072;
    if (peak > run->config.memory_budget) return 6;
    struct pm_work *work = pm_work_create(sample);
    if (!work) return 7;
    int code = pm_work_execute(work, 1, run);
    if (!code && !pm_work_check(work)) code = 4;
    sample->checked = code == 0;
    if (!code && !strcmp(run->config.command, "measure"))
        code = measure_sample(work, sample, run);
    if (!code && !pm_work_check(work)) code = 4;
    if (code == 4) sample->checked = false;
    pm_work_destroy(work);
    return code;
}

/* A failed run retains untouched catalog entries as explicit incomplete. */
int pm_collect(struct pm_run *run)
{
    bool measure = !strcmp(run->config.command, "measure");
    fprintf(stderr, "waiting for pre-run recovery interval\n");
    pm_recover();
    for (size_t i = 0; i < run->count; ++i) {
        struct pm_sample *sample = &run->samples[i];
        if (!strcmp(sample->status, "unsupported")) continue;
        fprintf(stderr, "%s %s threads=%u\n", run->config.command,
                sample->spec.id, sample->threads);
        int code = pm_expired(run) ? (pm_cancelled ? 130 : 6) :
                   collect_sample(run, sample);
        if (code) {
            pm_mark_failure(run, sample, code);
            break;
        }
        sample->status = "pass";
        sample->reason = NULL;
        if (measure && sample->count != PM_BATCHES) {
            pm_mark_failure(run, sample, 6);
            break;
        }
        if (measure && sample->spec.required &&
            sample->mad / sample->median > 0.05) {
            pm_mark_unstable(run, sample);
        }
        if (sample->spec.kind == K_AVX2 || sample->spec.kind == K_SSE2 ||
            sample->spec.kind >= K_PARALLEL) {
            fprintf(stderr, "waiting for SIMD/thread recovery interval\n");
            pm_recover();
        }
    }
    pm_finish_recovery(run);
    return run->exit_code;
}
