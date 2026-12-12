#include "meter.h"

/* Linux package/core IDs identify SMT siblings within the allowed mask. */
static bool topology_id(unsigned cpu, const char *name, int *value)
{
    char path[160];
    snprintf(path, sizeof(path),
             "/sys/devices/system/cpu/cpu%u/topology/%s", cpu, name);
    FILE *file = fopen(path, "r");
    if (!file) return false;
    bool ok = fscanf(file, "%d", value) == 1 && *value >= 0;
    fclose(file);
    return ok;
}

/* Explicit placement fails if any allowed CPU has unknown topology. */
int pm_placement(struct pm_run *run)
{
    if (!run->config.pin_physical) return 0;
    int packages[PM_MAX_THREADS], cores[PM_MAX_THREADS];
    struct pm_environment *env = &run->env;
    for (unsigned cpu = 0; cpu < CPU_SETSIZE; ++cpu) {
        if (!CPU_ISSET(cpu, &env->affinity)) continue;
        int package, core;
        if (!topology_id(cpu, "physical_package_id", &package) ||
            !topology_id(cpu, "core_id", &core)) {
            run->error = "physical placement requires readable CPU topology";
            return 3;
        }
        bool duplicate = false;
        for (unsigned i = 0; i < env->physical_count; ++i)
            if (packages[i] == package && cores[i] == core) duplicate = true;
        if (duplicate || env->physical_count == PM_MAX_THREADS) continue;
        unsigned i = env->physical_count++;
        packages[i] = package;
        cores[i] = core;
        env->physical_cpus[i] = cpu;
    }
    if (!env->physical_count) return 3;
    if (run->config.threads > env->physical_count)
        run->config.threads = env->physical_count;
    return 0;
}
