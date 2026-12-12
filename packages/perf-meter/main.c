#include "meter.h"
#include "build_identity.h"
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* The CLI accepts only fully consumed positive decimal thread counts. */
static bool parse_threads(const char *value, unsigned *threads)
{
    if (!value[0]) return false;
    for (const char *p = value; *p; ++p)
        if (*p < '0' || *p > '9') return false;
    errno = 0;
    char *end;
    unsigned long parsed = strtoul(value, &end, 10);
    if (errno || *end || parsed == 0 || parsed > PM_MAX_THREADS)
        return false;
    *threads = (unsigned)parsed;
    return true;
}

/* Timing options accept whole decimal milliseconds within explicit limits. */
static bool parse_ms(const char *value, unsigned minimum, uint64_t *ns)
{
    if (!value[0]) return false;
    for (const char *p = value; *p; ++p)
        if (*p < '0' || *p > '9') return false;
    errno = 0;
    char *end;
    unsigned long parsed = strtoul(value, &end, 10);
    if (errno || *end || parsed < minimum || parsed > 1000) return false;
    *ns = (uint64_t)parsed * 1000000;
    return true;
}

/* Parse external input once; duplicate and unknown flags are errors. */
int pm_parse(int argc, char **argv, struct pm_config *config)
{
    *config = (struct pm_config){.command = "invalid", .profile = "quick"};
    if (argc < 2) return 2;
    if (strcmp(argv[1], "describe") && strcmp(argv[1], "verify") &&
        strcmp(argv[1], "measure")) return 2;
    config->command = argv[1];
    unsigned seen = 0;
    uint64_t batch_ns = 0, warmup_ns = 0;
    for (int i = 2; i < argc; i += 2) {
        if (i + 1 >= argc) return 2;
        unsigned flag = 0;
        if (!strcmp(argv[i], "--profile")) {
            flag = 1;
            if (strcmp(argv[i + 1], "quick") &&
                strcmp(argv[i + 1], "extended") &&
                strcmp(argv[i + 1], "stable") &&
                strcmp(argv[i + 1], "cpu-single")) return 2;
            config->profile = argv[i + 1];
        } else if (!strcmp(argv[i], "--threads")) {
            flag = 2;
            if (!parse_threads(argv[i + 1], &config->requested_threads))
                return 2;
        } else if (!strcmp(argv[i], "--output")) {
            flag = 4;
            if (!argv[i + 1][0]) return 2;
            config->output = argv[i + 1];
        } else if (!strcmp(argv[i], "--pin")) {
            flag = 8;
            if (strcmp(argv[i + 1], "physical")) return 2;
            config->pin_physical = true;
        } else if (!strcmp(argv[i], "--batch-ms")) {
            flag = 16;
            if (!parse_ms(argv[i + 1], 100, &batch_ns)) return 2;
        } else if (!strcmp(argv[i], "--warmup-ms")) {
            flag = 32;
            if (!parse_ms(argv[i + 1], 500, &warmup_ns)) return 2;
        } else return 2;
        if (seen & flag) return 2;
        seen |= flag;
    }
    bool extended = !strcmp(config->profile, "extended");
    bool quick = !strcmp(config->profile, "quick");
    config->memory_budget = (size_t)(extended ? 256 : 64) * 1024 * 1024;
    config->hard_limit = (uint64_t)(quick ? 30 : 120) * 1000000000;
    config->target_ns = quick ? PM_QUICK_TARGET_NS : PM_STABLE_TARGET_NS;
    config->maximum_target_ns = PM_MAXIMUM_TARGET_NS;
    config->warmup_ns = quick ? PM_QUICK_WARMUP_NS : PM_STABLE_WARMUP_NS;
    if (!strcmp(config->profile, "cpu-single")) {
        if (config->requested_threads > 1) return 2;
        config->requested_threads = 1;
        config->pin_physical = true;
        config->thread_cpu_clock = true;
        config->target_ns = PM_CPU_SINGLE_TARGET_NS;
        config->minimum_batch_ns = PM_CPU_SINGLE_MINIMUM_NS;
    }
    if (seen & 48) {
        if (!config->thread_cpu_clock) return 2;
        config->configured_timing = true;
        if (batch_ns) config->target_ns = batch_ns;
        config->warmup_ns = warmup_ns ? warmup_ns : 500000000;
        config->maximum_target_ns = config->target_ns > PM_MAXIMUM_TARGET_NS ?
                                    config->target_ns : PM_MAXIMUM_TARGET_NS;
        config->hard_limit = 600000000000;
    }
    return 0;
}

/* Signal handling is async-safe; workers observe cancellation via owner. */
static void cancel_run(int number)
{
    (void)number;
    pm_cancelled = 1;
}

/* Sidecars are installed next to the executable; cwd never controls them. */
static bool artifact_path(const char *name, char path[4096])
{
    ssize_t n = readlink("/proc/self/exe", path, 4095);
    if (n <= 0 || n >= 4095) return false;
    path[n] = 0;
    char *slash = strrchr(path, '/');
    if (!slash) return false;
    slash[1] = 0;
    if (strlen(path) + strlen(name) >= 4096) return false;
    strcat(path, name);
    return true;
}

/* Reference artifact integrity is independent of the business executable. */
static bool verify_artifacts(const struct pm_run *run)
{
    char path[4096], manifest[65], expected[66];
    if (!artifact_path("manifest.json", path) ||
        !pm_hash_file(path, manifest) ||
        strcmp(manifest, PM_MANIFEST_SHA256)) return false;
    if (!artifact_path("perf-meter.sha256", path)) return false;
    FILE *file = fopen(path, "r");
    if (!file) return false;
    bool ok = fgets(expected, sizeof(expected), file) != NULL;
    if (fclose(file)) ok = false;
    expected[64] = 0;
    return ok && !strcmp(expected, run->binary_sha256);
}

/* Capture and verify restoration even on early failure or cancellation. */
static void restore_state(struct pm_run *run)
{
    cpu_set_t after;
    if (run->env.cpus && run->config.pin_physical &&
        sched_setaffinity(0, sizeof(after), &run->env.affinity)) {
        run->exit_code = 7;
        run->status = "error";
        run->error = "failed to restore original affinity";
        return;
    }
    if (run->env.cpus && !sched_getaffinity(0, sizeof(after), &after))
        run->restored = CPU_EQUAL(&after, &run->env.affinity);
    if (run->env.cpus && !run->restored && !run->exit_code) {
        run->exit_code = 7;
        run->status = "error";
        run->error = "affinity changed during run";
    }
}

/* Assemble parsed configuration, environment, catalog and owned execution. */
int main(int argc, char **argv)
{
    struct pm_run run = {.status = "pass"};
    run.started = pm_now();
    run.exit_code = pm_parse(argc, argv, &run.config);
    if (run.exit_code) {
        run.status = "error";
        run.error = "invalid command or arguments";
        return pm_report(&run);
    }
    run.config.deadline = run.started + run.config.hard_limit;
    struct sigaction action = {.sa_handler = cancel_run};
    sigemptyset(&action.sa_mask);
    if (sigaction(SIGINT, &action, NULL) ||
        sigaction(SIGTERM, &action, NULL)) run.exit_code = 7;
    if (!run.exit_code) run.exit_code = pm_environment(&run);
    if (!run.exit_code && !verify_artifacts(&run)) {
        run.exit_code = 4;
        run.error = "reference binary or manifest digest mismatch";
    }
    if (run.exit_code) {
        run.status = "error";
        if (!run.error) run.error = "platform or environment unavailable";
    } else {
        pm_catalog(&run);
        if (strcmp(run.config.command, "describe")) {
            if (run.config.pin_physical) {
                cpu_set_t selected;
                CPU_ZERO(&selected);
                CPU_SET(run.env.physical_cpus[0], &selected);
                run.exit_code = sched_setaffinity(0, sizeof(selected),
                                                  &selected) ? 7 : 0;
            }
            if (!run.exit_code) pm_collect(&run);
            else {
                run.status = "error";
                run.error = "failed to pin measurement thread";
            }
        }
    }
    restore_state(&run);
    return pm_report(&run);
}
