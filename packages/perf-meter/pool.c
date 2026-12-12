#include "work.h"
#include <errno.h>
#include <string.h>
#include <time.h>

/* Worker CPU time is auxiliary; wall time remains the reference. */
static uint64_t cpu_now(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_THREAD_CPUTIME_ID, &t)) return 0;
    return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec;
}

/* Fixed-total chunks sum exactly to PM_PARALLEL_STEPS for arbitrary N. */
static uint64_t worker_steps(const struct pm_worker *worker)
{
    const struct pm_sample *s = &worker->work->sample;
    if (strcmp(s->spec.mode, "fixed_total")) return PM_PARALLEL_STEPS;
    return PM_PARALLEL_STEPS / s->threads +
           (worker->id < PM_PARALLEL_STEPS % s->threads);
}

/* Each command has a bounded standard-work loop and shared cancellation. */
static void execute_worker(struct pm_worker *worker)
{
    struct pm_work *w = worker->work;
    uint64_t before = cpu_now();
    worker->completed = 0;
    for (uint64_t i = 0; i < w->repeats; ++i) {
        if (atomic_load_explicit(&w->stop, memory_order_relaxed)) break;
        switch (w->sample.spec.kind) {
        case K_PARALLEL:
            worker->result = pm_integer_dep(worker_steps(worker), 1);
            break;
        case K_ATOMIC: pm_atomic(&w->shared, PM_STEPS); break;
        case K_MESSAGE:
            worker->result = pm_message(&w->shared, PM_STEPS,
                                         worker->id, &w->stop);
            if (worker->result != PM_STEPS) return;
            break;
        default: return;
        }
        ++worker->completed;
    }
    worker->cpu_ns = (double)(cpu_now() - before);
}

/* Persistent workers sleep until a generation is released together. */
static void *worker_main(void *argument)
{
    struct pm_worker *worker = argument;
    struct pm_work *w = worker->work;
    uint64_t generation = 0;
    pthread_mutex_lock(&w->mutex);
    for (;;) {
        while (!w->closing && w->generation == generation)
            pthread_cond_wait(&w->ready, &w->mutex);
        if (w->closing) break;
        generation = w->generation;
        pthread_mutex_unlock(&w->mutex);
        execute_worker(worker);
        pthread_mutex_lock(&w->mutex);
        ++w->finished;
        pthread_cond_signal(&w->done);
    }
    pthread_mutex_unlock(&w->mutex);
    return NULL;
}

/* Bound private stacks so explicit data budgets also cover worker stacks. */
static int create_worker(struct pm_worker *worker)
{
    pthread_attr_t attributes;
    int error = pthread_attr_init(&attributes);
    if (error) return error;
    error = pthread_attr_setstacksize(&attributes, 131072);
    if (!error && worker->work->sample.pinned) {
        cpu_set_t selected;
        CPU_ZERO(&selected);
        CPU_SET(worker->work->sample.worker_cpus[worker->id], &selected);
        error = pthread_attr_setaffinity_np(&attributes, sizeof(selected),
                                           &selected);
    }
    if (!error)
        error = pthread_create(&worker->thread, &attributes, worker_main,
                               worker);
    pthread_attr_destroy(&attributes);
    return error;
}

/* Monotonic condition waits tolerate realtime clock corrections. */
static int create_done_condition(pthread_cond_t *condition)
{
    pthread_condattr_t attributes;
    int error = pthread_condattr_init(&attributes);
    if (error) return error;
    error = pthread_condattr_setclock(&attributes, CLOCK_MONOTONIC);
    if (!error) error = pthread_cond_init(condition, &attributes);
    pthread_condattr_destroy(&attributes);
    return error;
}

/* Pool primitives are created once, before correctness or timing. */
bool pm_pool_create(struct pm_work *w)
{
    if (pthread_mutex_init(&w->mutex, NULL)) return false;
    if (pthread_cond_init(&w->ready, NULL)) {
        pthread_mutex_destroy(&w->mutex);
        return false;
    }
    if (create_done_condition(&w->done)) {
        pthread_cond_destroy(&w->ready);
        pthread_mutex_destroy(&w->mutex);
        return false;
    }
    w->pool_initialized = true;
    for (unsigned i = 0; i < w->sample.threads; ++i) {
        w->workers[i] = (struct pm_worker){.work = w, .id = i};
        if (create_worker(&w->workers[i])) return false;
        ++w->created;
        if (w->sample.pinned) {
            cpu_set_t actual;
            if (pthread_getaffinity_np(w->workers[i].thread, sizeof(actual),
                                       &actual) ||
                CPU_COUNT(&actual) != 1 ||
                !CPU_ISSET(w->sample.worker_cpus[i], &actual)) return false;
        }
    }
    return true;
}

/* Every created thread is joined, including partial initialization. */
void pm_pool_destroy(struct pm_work *w)
{
    if (!w->pool_initialized) return;
    pthread_mutex_lock(&w->mutex);
    w->closing = true;
    atomic_store(&w->stop, 1);
    pthread_cond_broadcast(&w->ready);
    pthread_mutex_unlock(&w->mutex);
    for (unsigned i = 0; i < w->created; ++i)
        pthread_join(w->workers[i].thread, NULL);
    pthread_cond_destroy(&w->done);
    pthread_cond_destroy(&w->ready);
    pthread_mutex_destroy(&w->mutex);
}

/* Timed waits check the raw-clock deadline and release spinning peers. */
static int await_workers(struct pm_work *w, struct pm_run *run)
{
    int status = 0;
    while (w->finished != w->created) {
        struct timespec until;
        clock_gettime(CLOCK_MONOTONIC, &until);
        until.tv_nsec += 10000000;
        if (until.tv_nsec >= 1000000000) {
            ++until.tv_sec;
            until.tv_nsec -= 1000000000;
        }
        int error = pthread_cond_timedwait(&w->done, &w->mutex, &until);
        if (error && error != ETIMEDOUT) status = 7;
        if (pm_expired(run)) status = pm_cancelled ? 130 : 6;
        if (status) atomic_store(&w->stop, 1);
    }
    return status;
}

/* Starting/ending barriers are recorded in wall time and overhead. */
int pm_pool_execute(struct pm_work *w, uint64_t repeats,
                    struct pm_run *run)
{
    pthread_mutex_lock(&w->mutex);
    w->finished = 0;
    w->repeats = repeats;
    atomic_store(&w->shared, 0);
    atomic_store(&w->stop, 0);
    ++w->generation;
    pthread_cond_broadcast(&w->ready);
    int status = await_workers(w, run);
    pthread_mutex_unlock(&w->mutex);
    return status;
}

/* Verify all workers, not just a single aggregate checksum. */
bool pm_pool_check(struct pm_work *w)
{
    for (unsigned i = 0; i < w->created; ++i) {
        struct pm_worker *worker = &w->workers[i];
        if (worker->completed != w->repeats) return false;
        if (w->sample.spec.kind == K_PARALLEL &&
            worker->result != pm_integer_expected(worker_steps(worker)))
            return false;
    }
    uint64_t value = atomic_load(&w->shared);
    if (w->sample.spec.kind == K_ATOMIC)
        return value == w->repeats * PM_STEPS * w->created;
    if (w->sample.spec.kind == K_MESSAGE) return value == 0;
    return true;
}
