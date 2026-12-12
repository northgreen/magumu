#ifndef PERF_WORK_H
#define PERF_WORK_H
#include "meter.h"

struct pm_worker {
    struct pm_work *work;
    pthread_t thread;
    unsigned id;
    uint64_t result;
    uint64_t completed;
    double cpu_ns;
};

struct pm_work {
    struct pm_sample sample;
    double *a;
    double *b;
    double *c;
    uint64_t *next;
    size_t n;
    uint64_t result;
    uint64_t expected;
    pthread_mutex_t mutex;
    pthread_cond_t ready;
    pthread_cond_t done;
    struct pm_worker workers[PM_MAX_THREADS];
    unsigned created;
    unsigned finished;
    uint64_t generation;
    uint64_t repeats;
    _Atomic uint64_t shared;
    _Atomic unsigned stop;
    bool closing;
    bool pool_initialized;
};

/* Serial oracle and execution are separate implementations. */
uint64_t pm_integer_expected(uint64_t n);
void pm_execute_serial(struct pm_work *work);
bool pm_initialize_data(struct pm_work *work);
bool pm_check_data(struct pm_work *work);
bool pm_pool_create(struct pm_work *work);
void pm_pool_destroy(struct pm_work *work);
int pm_pool_execute(struct pm_work *work, uint64_t repeats,
                    struct pm_run *run);
bool pm_pool_check(struct pm_work *work);
#endif
