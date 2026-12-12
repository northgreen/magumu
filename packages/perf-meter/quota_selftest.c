#include "meter.h"
#include <assert.h>

/* Inspect isolated resource fixtures through production catalog decisions. */
int main(int argc, char **argv)
{
    assert(argc == 3);
    struct pm_run run = {0};
    run.env.cpus = 8;
    run.config.requested_threads = 8;
    run.config.profile = "quick";
    pm_detect_quota(&run.env, argv[1], argv[2]);
    pm_concurrency(&run);
    pm_catalog(&run);
    printf("{\"known\":%s,\"quota\":%.17g,\"threads\":%u,\"reason\":",
           run.env.quota_known ? "true" : "false", run.env.quota,
           run.config.threads);
    pm_json_string(stdout, run.env.quota_text);
    fputs(",\"samples\":", stdout);
    pm_json_samples(stdout, &run);
    fputs(",\"units_ns\":", stdout);
    pm_json_units(stdout, &run);
    puts("}");
    return 0;
}
