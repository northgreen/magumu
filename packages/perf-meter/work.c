#include "work.h"
#include <stdlib.h>
#include <string.h>

const struct pm_spec pm_specs[] = {
#include "workloads.inc"
};
const size_t pm_spec_count = sizeof(pm_specs) / sizeof(pm_specs[0]);

/* Sweeps repeat accesses to the same arrays, preserving cache footprint. */
unsigned pm_standard_rounds(const struct pm_sample *sample)
{
    enum pm_kind kind = sample->spec.kind;
    if ((kind == K_COPY || kind == K_TRIAD) &&
        sample->spec.bytes <= PM_MEMORY_SMALL_LIMIT)
        return PM_MEMORY_SMALL_SWEEPS;
    return 1;
}

/* Logical read/write traffic counts every declared standard-work sweep. */
uint64_t pm_logical_bytes(const struct pm_sample *sample)
{
    enum pm_kind kind = sample->spec.kind;
    if (kind == K_COPY || kind == K_TRIAD)
        return sample->spec.bytes * pm_standard_rounds(sample);
    return 0;
}

/* Standard work counts operations, elements, accesses or round trips. */
uint64_t pm_work_units(const struct pm_sample *sample)
{
    enum pm_kind kind = sample->spec.kind;
    if (kind == K_INTEGER_DEP) return PM_STEPS * 4;
    if (kind == K_INTEGER_ILP) return PM_STEPS * 16;
    if (kind == K_F32_DEP || kind == K_F64_DEP) return PM_STEPS * 2;
    if (kind == K_F32_ILP || kind == K_F64_ILP) return PM_STEPS * 8;
    if (kind == K_MESSAGE) return PM_STEPS;
    if (kind == K_ATOMIC) return PM_STEPS * 2;
    if (kind == K_PARALLEL) {
        uint64_t factor = !strcmp(sample->spec.mode, "fixed_total") ?
                          1 : sample->threads;
        return PM_PARALLEL_STEPS * 4 * factor;
    }
    if (kind == K_TRIAD)
        return sample->spec.bytes / 24 * pm_standard_rounds(sample);
    if (kind == K_COPY)
        return sample->spec.bytes / 16 * pm_standard_rounds(sample);
    if (kind == K_CHASE) return sample->spec.bytes / 8;
    if (kind == K_BRANCH) return PM_STEPS;
    return sample->spec.bytes / 16;
}

/* Construct one workload and release every partial allocation on error. */
struct pm_work *pm_work_create(const struct pm_sample *sample)
{
    struct pm_work *w = calloc(1, sizeof(*w));
    if (!w) return NULL;
    w->sample = *sample;
    w->n = sample->spec.bytes / 16;
    if (sample->spec.kind == K_CHASE) w->n = sample->spec.bytes / 8;
    if (sample->spec.kind == K_TRIAD) w->n = sample->spec.bytes / 24;
    if (sample->spec.kind == K_BRANCH) w->n = PM_STEPS;
    atomic_init(&w->shared, 0);
    atomic_init(&w->stop, 0);
    bool ok = pm_initialize_data(w);
    if (ok && sample->spec.kind >= K_PARALLEL)
        ok = pm_pool_create(w);
    if (ok) return w;
    pm_work_destroy(w);
    return NULL;
}

/* Cleanup owns allocations and all worker lifetimes. */
void pm_work_destroy(struct pm_work *work)
{
    if (!work) return;
    pm_pool_destroy(work);
    free(work->a);
    free(work->b);
    free(work->c);
    free(work->next);
    free(work);
}

/* Execute repeated standards while enforcing the global budget. */
int pm_work_execute(struct pm_work *w, uint64_t repeats,
                    struct pm_run *run)
{
    if (pm_expired(run)) return pm_cancelled ? 130 : 6;
    if (w->sample.spec.kind >= K_PARALLEL)
        return pm_pool_execute(w, repeats, run);
    for (uint64_t i = 0; i < repeats; ++i) {
        if (pm_expired(run)) return pm_cancelled ? 130 : 6;
        pm_execute_serial(w);
    }
    return 0;
}

/* Result checking is deliberately outside the timed interval. */
bool pm_work_check(struct pm_work *work)
{
    if (work->sample.spec.kind >= K_PARALLEL) return pm_pool_check(work);
    return pm_check_data(work);
}

/* Append a fully identified sample before any execution takes place. */
static void append_sample(struct pm_run *run, struct pm_spec spec,
                          unsigned threads)
{
    struct pm_sample *sample = &run->samples[run->count++];
    sample->spec = spec;
    sample->threads = threads;
    sample->not_selected = run->config.thread_cpu_clock &&
                           (spec.kind >= K_PARALLEL && spec.kind != K_FMA);
    sample->pinned = run->config.pin_physical &&
                     threads <= run->config.threads && !sample->not_selected;
    for (unsigned i = 0; sample->pinned && i < threads; ++i)
        sample->worker_cpus[i] = run->env.physical_cpus[i];
    sample->status = "incomplete";
    sample->reason = "not measured";
    sample->work = pm_work_units(sample);
    if (sample->not_selected) {
        sample->spec.required = false;
        sample->status = "unsupported";
        sample->reason = "reference domain not selected";
    } else if (spec.kind == K_FMA) {
        sample->status = "unsupported";
        sample->reason = "FMA kernel and rounding vectors deferred";
    } else if (spec.kind == K_AVX2 && !run->env.avx2) {
        sample->status = "unsupported";
        sample->reason = "AVX2 or OS XMM/YMM state unavailable";
    } else if (threads > run->config.threads) {
        sample->status = "unsupported";
        sample->reason = run->env.quota_known ?
            "affinity, quota or requested thread limit" :
            "CPU quota unknown: conservative one-thread configuration";
    } else if (spec.extended && strcmp(run->config.profile, "extended")) {
        sample->status = "unsupported";
        sample->reason = "extended profile required";
    }
}

/* Parallel identities expand to unique 1,2,N thread configurations. */
void pm_catalog(struct pm_run *run)
{
    for (size_t i = 0; i < pm_spec_count; ++i) {
        struct pm_spec spec = pm_specs[i];
        if (spec.kind != K_PARALLEL) {
            unsigned threads = spec.kind == K_ATOMIC ||
                               spec.kind == K_MESSAGE ? 2 : 1;
            append_sample(run, spec, threads);
            continue;
        }
        append_sample(run, spec, 1);
        append_sample(run, spec, 2);
        if (run->config.threads > 2)
            append_sample(run, spec, run->config.threads);
    }
}
