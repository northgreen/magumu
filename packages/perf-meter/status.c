#include "meter.h"

/* Hard failures replace MAD; cancellation remains the terminal outcome. */
void pm_mark_failure(struct pm_run *run, struct pm_sample *sample, int code)
{
    if (code == 4) sample->checked = false;
    if (run->exit_code == 130 || pm_cancelled) code = 130;
    const char *reason = "system or allocation failure";
    if (code == 4) reason = "kernel correctness mismatch";
    if (code == 5) reason = "empty framework overhead at least one percent";
    if (code == 5 && sample->minimum_unmet)
        reason = "batch CPU time below required minimum";
    if (code == 6) reason = "hard time budget exhausted";
    if (code == 130) reason = "cancelled by signal";
    sample->status = code == 6 || code == 130 ? "incomplete" : "error";
    sample->reason = reason;
    run->status = code == 5 ? "environment_unstable" :
                  code == 6 || code == 130 ? "incomplete" : "error";
    run->error = reason;
    run->exit_code = code;
}

/* Dispersion invalidates timing while retaining independent correctness. */
void pm_mark_unstable(struct pm_run *run, struct pm_sample *sample)
{
    sample->status = "error";
    sample->reason = "environment_unstable: relative MAD exceeds 0.05";
    run->status = "environment_unstable";
    run->error = sample->reason;
    run->exit_code = 5;
}

/* Cancellation during final recovery supersedes any earlier run verdict. */
void pm_finish_recovery(struct pm_run *run)
{
    fprintf(stderr, "waiting for post-run recovery interval\n");
    pm_recover();
    if (!pm_cancelled) return;
    run->status = "incomplete";
    run->error = "cancelled by signal";
    run->exit_code = 130;
}
