#include "work.h"
#include <assert.h>
#include <string.h>
#include <stdlib.h>
#include <sys/time.h>
#include <unistd.h>

static struct pm_work fake_work;
static unsigned check_calls;
static unsigned fail_check;

/* Synthetic execution isolates status handling from performance sampling. */
struct pm_work *pm_work_create(const struct pm_sample *sample)
{
    (void)sample;
    return &fake_work;
}

/* Synthetic owner has no resources to release. */
void pm_work_destroy(struct pm_work *work)
{
    (void)work;
}

/* Empty execution lets tests inject a later correctness failure precisely. */
int pm_work_execute(struct pm_work *w, uint64_t n, struct pm_run *run)
{
    (void)w;
    (void)n;
    (void)run;
    return 0;
}

/* Fail a selected check after successful preflight. */
bool pm_work_check(struct pm_work *w)
{
    (void)w;
    return ++check_calls != fail_check;
}

/* Thread overhead is unused by this serial synthetic workload. */
int pm_pool_execute(struct pm_work *w, uint64_t n, struct pm_run *run)
{
    return pm_work_execute(w, n, run);
}

/* The synthetic catalog has a single round and no memory traffic. */
unsigned pm_standard_rounds(const struct pm_sample *sample)
{
    (void)sample;
    return 1;
}

/* Synthetic serial arithmetic has no logical memory byte metric. */
uint64_t pm_logical_bytes(const struct pm_sample *sample)
{
    (void)sample;
    return 0;
}

/* Build an isolated one-item test run without touching global resources. */
static struct pm_run synthetic_run(const char *command)
{
    struct pm_run run = {.status = "pass", .count = 1};
    run.config.command = command;
    run.config.memory_budget = 67108864;
    run.config.deadline = UINT64_MAX;
    run.samples[0].spec.id = "synthetic";
    run.samples[0].spec.group = "integer";
    run.samples[0].spec.required = true;
    run.samples[0].spec.member = true;
    run.samples[0].status = "incomplete";
    return run;
}

/* Preflight, postflight and synthetic first-batch failures clear checked. */
static void check_late_failure(const char *command, unsigned failing)
{
    struct pm_run run = synthetic_run(command);
    check_calls = 0;
    fail_check = failing;
    assert(pm_collect(&run) == 4);
    assert(!run.samples[0].checked);
    assert(!strcmp(run.samples[0].status, "error"));
}

/* MAD failures retain correctness while removing invalid time from units. */
static void check_mad(void)
{
    struct pm_run run = synthetic_run("measure");
    run.samples[0].checked = true;
    run.samples[0].count = PM_BATCHES;
    run.samples[0].median = 100;
    run.samples[0].mad = 10;
    pm_mark_unstable(&run, &run.samples[0]);
    assert(run.exit_code == 5 && run.samples[0].checked);
    assert(!strcmp(run.samples[0].status, "error"));
    assert(!strcmp(run.status, "environment_unstable"));
    char *text = NULL;
    size_t size;
    FILE *output = open_memstream(&text, &size);
    assert(output);
    pm_json_units(output, &run);
    assert(fclose(output) == 0);
    assert(strstr(text, "\"Ui\":null") && strstr(text, "\"Us\":null"));
    free(text);
}

/* Every concrete failure must replace a prior environmental MAD verdict. */
static void check_failure_after_mad(void)
{
    const int codes[] = {4, 6, 7, 130};
    const char *statuses[] = {"error", "incomplete", "error", "incomplete"};
    for (unsigned i = 0; i < 4; ++i) {
        struct pm_run run = synthetic_run("verify");
        struct pm_sample *sample = &run.samples[0];
        sample->checked = true;
        pm_mark_unstable(&run, sample);
        assert(run.exit_code == 5);
        pm_mark_failure(&run, sample, codes[i]);
        assert(run.exit_code == codes[i]);
        assert(!strcmp(run.status, statuses[i]));
        assert(!strcmp(sample->status, statuses[i]));
        assert(sample->checked == (codes[i] != 4));
        assert(!strcmp(run.error, sample->reason));
        assert(!strstr(run.error, "relative MAD"));
        pm_mark_failure(&run, sample, 130);
        for (unsigned j = 0; j < 4; ++j) {
            pm_mark_failure(&run, sample, codes[j]);
            assert(run.exit_code == 130);
            assert(!strcmp(run.status, "incomplete"));
            assert(!strcmp(run.error, "cancelled by signal"));
        }
    }
}

/* The real collection error path must use the same status transition. */
static void check_collect_after_mad(void)
{
    struct pm_run run = synthetic_run("verify");
    pm_mark_unstable(&run, &run.samples[0]);
    check_calls = 0;
    fail_check = 1;
    assert(pm_collect(&run) == 4);
    assert(!strcmp(run.status, "error"));
    assert(!run.samples[0].checked);
}

/* Convert an alarm during the real recovery sleep into SIGINT. */
static void interrupt_recovery(int number)
{
    if (number == SIGALRM) raise(SIGINT);
    else pm_cancelled = 1;
}

/* A pending MAD verdict must yield to a final-recovery cancellation. */
static void check_final_signal(void)
{
    struct pm_run run = synthetic_run("verify");
    run.samples[0].checked = true;
    pm_mark_unstable(&run, &run.samples[0]);
    struct sigaction action = {.sa_handler = interrupt_recovery};
    sigemptyset(&action.sa_mask);
    assert(sigaction(SIGINT, &action, NULL) == 0);
    assert(sigaction(SIGALRM, &action, NULL) == 0);
    struct itimerval timer = {.it_value = {.tv_usec = 1000}};
    assert(setitimer(ITIMER_REAL, &timer, NULL) == 0);
    pm_finish_recovery(&run);
    assert(pm_cancelled && run.exit_code == 130);
    assert(!strcmp(run.status, "incomplete"));
    assert(!strcmp(run.samples[0].status, "error"));
    pm_cancelled = 0;
}

/* Exercise synthetic status transitions without real reference sampling. */
int main(void)
{
    check_late_failure("verify", 1);
    check_late_failure("verify", 2);
    check_late_failure("measure", 2);
    check_mad();
    check_failure_after_mad();
    check_collect_after_mad();
    check_final_signal();
    return 0;
}
