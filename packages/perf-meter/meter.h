#ifndef PERF_METER_H
#define PERF_METER_H
#ifndef _GNU_SOURCE
#define _GNU_SOURCE
#endif
#include <stdatomic.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <signal.h>
#include <pthread.h>
#include <sched.h>
#include "workload_constants.h"

#define PM_BATCHES 9
#define PM_MAX_SAMPLES 80
#define PM_MAX_THREADS 128
#define PM_STEPS 16384

enum pm_kind {
    K_INTEGER_DEP, K_INTEGER_ILP, K_F32_DEP, K_F32_ILP,
    K_F64_DEP, K_F64_ILP, K_SCALAR, K_SSE2, K_AVX2,
    K_BRANCH, K_CHASE, K_COPY, K_TRIAD, K_PARALLEL,
    K_ATOMIC, K_MESSAGE, K_FMA
};

struct pm_spec {
    const char *id;
    const char *group;
    enum pm_kind kind;
    size_t bytes;
    bool required;
    bool member;
    bool extended;
    const char *mode;
};

struct pm_sample {
    struct pm_spec spec;
    const char *status;
    const char *reason;
    double raw[PM_BATCHES];
    double raw_batch[PM_BATCHES];
    double raw_wall[PM_BATCHES];
    double raw_wall_batch[PM_BATCHES];
    double median;
    double mad;
    uint64_t repeats;
    uint64_t work;
    unsigned count;
    unsigned threads;
    unsigned worker_cpus[PM_MAX_THREADS];
    bool pinned;
    bool not_selected;
    bool minimum_unmet;
    bool checked;
    double overhead;
    double cpu_ns;
};

struct pm_environment {
    char os[256];
    char cpu[128];
    char machine_id[65];
    char quota_text[128];
    char cgroup_path[512];
    char microcode[64];
    char hypervisor[32];
    cpu_set_t affinity;
    unsigned cpus;
    unsigned physical_count;
    unsigned physical_cpus[PM_MAX_THREADS];
    double quota;
    bool quota_known;
    bool avx2;
    bool fma;
    uint64_t clock_resolution;
    uint64_t clock_overhead;
    size_t llc;
    long smt;
    double load[3];
    long frequency_khz;
};

struct pm_config {
    const char *command;
    const char *profile;
    const char *output;
    bool pin_physical;
    bool thread_cpu_clock;
    bool configured_timing;
    uint64_t minimum_batch_ns;
    uint64_t target_ns;
    uint64_t maximum_target_ns;
    uint64_t warmup_ns;
    unsigned requested_threads;
    unsigned threads;
    size_t memory_budget;
    uint64_t deadline;
    uint64_t hard_limit;
};

struct pm_run {
    struct pm_environment env;
    struct pm_config config;
    struct pm_sample samples[PM_MAX_SAMPLES];
    size_t count;
    const char *status;
    const char *error;
    int exit_code;
    char binary_sha256[65];
    uint64_t started;
    bool restored;
};

extern volatile sig_atomic_t pm_cancelled;
extern const struct pm_spec pm_specs[];
extern const size_t pm_spec_count;

/* Fixed System V kernels; all iteration counts must be positive. */
uint64_t pm_integer_dep(uint64_t n, uint64_t seed);
uint64_t pm_integer_ilp(uint64_t n, uint64_t seed);
uint64_t pm_f32_dep(uint64_t n, uint64_t seed);
uint64_t pm_f32_ilp(uint64_t n, uint64_t seed);
uint64_t pm_f64_dep(uint64_t n, uint64_t seed);
uint64_t pm_f64_ilp(uint64_t n, uint64_t seed);
uint64_t pm_fp_expected(bool narrow, bool independent, uint64_t n,
                        uint64_t seed);
void pm_scalar(double *dst, const double *src, size_t n);
void pm_sse2(double *dst, const double *src, size_t n);
void pm_avx2(double *dst, const double *src, size_t n);
uint64_t pm_branch(const uint64_t *data, size_t n);
uint64_t pm_chase(const uint64_t *next, size_t n, uint64_t start);
void pm_copy(double *dst, const double *src, size_t n);
void pm_triad(double *dst, const double *a, const double *b,
              size_t n);
void pm_atomic(_Atomic uint64_t *value, size_t n);
uint64_t pm_message(_Atomic uint64_t *turn, size_t n, unsigned id,
                    const _Atomic unsigned *stop);

/* Runtime environment, hashes and monotonic budget utilities. */
uint64_t pm_now(void);
uint64_t pm_cpu_now(void);
bool pm_expired(const struct pm_run *run);
int pm_environment(struct pm_run *run);
void pm_recover(void);
bool pm_hash_file(const char *path, char hex[65]);
void pm_hash_bytes(const void *data, size_t size, char hex[65]);

/* Workload ownership and verified execution. */
struct pm_work;
struct pm_work *pm_work_create(const struct pm_sample *sample);
void pm_work_destroy(struct pm_work *work);
int pm_work_execute(struct pm_work *work, uint64_t repeats,
                    struct pm_run *run);
bool pm_work_check(struct pm_work *work);
uint64_t pm_work_units(const struct pm_sample *sample);
unsigned pm_standard_rounds(const struct pm_sample *sample);
uint64_t pm_logical_bytes(const struct pm_sample *sample);
int pm_collect(struct pm_run *run);
void pm_catalog(struct pm_run *run);
void pm_mark_unstable(struct pm_run *run, struct pm_sample *sample);
void pm_mark_failure(struct pm_run *run, struct pm_sample *sample, int code);
void pm_finish_recovery(struct pm_run *run);
void pm_detect_quota(struct pm_environment *env, const char *membership,
                     const char *mountinfo);
void pm_concurrency(struct pm_run *run);
int pm_placement(struct pm_run *run);

/* JSON output and argument parsing own all external data. */
int pm_parse(int argc, char **argv, struct pm_config *config);
int pm_report(struct pm_run *run);
void pm_json_string(FILE *out, const char *value);
void pm_json_environment(FILE *out, const struct pm_run *run);
void pm_json_identity(FILE *out, const struct pm_run *run);
void pm_json_measurement(FILE *out, const struct pm_run *run);
void pm_json_samples(FILE *out, const struct pm_run *run);
void pm_json_units(FILE *out, const struct pm_run *run);
#endif
