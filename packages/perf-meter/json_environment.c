#include "meter.h"
#include <unistd.h>

/* Optional text fields preserve the reason a kernel attribute is absent. */
static void optional_text(FILE *out, const char *name, const char *value)
{
    pm_json_string(out, name);
    fputc(':', out);
    pm_json_string(out, value[0] ? value : NULL);
    fputc(',', out);
    char reason[160];
    snprintf(reason, sizeof(reason), "%s_unavailable_reason", name);
    pm_json_string(out, reason);
    fputc(':', out);
    pm_json_string(out, value[0] ? NULL : "kernel attribute unavailable");
}

/* Public descriptors support same-machine configuration comparisons. */
void pm_json_environment(FILE *out, const struct pm_run *run)
{
    const struct pm_environment *e = &run->env;
    fputs("{\"machine_id\":", out);
    pm_json_string(out, e->machine_id[0] ? e->machine_id : NULL);
    fputs(",\"machine_id_method\":\"sha256 public OS/CPU/count/quota\",", out);
    optional_text(out, "os", e->os);
    fputc(',', out);
    optional_text(out, "cpu", e->cpu);
    fputc(',', out);
    optional_text(out, "microcode", e->microcode);
    fputs(",\"affinity\":[", out);
    bool comma = false;
    for (unsigned i = 0; i < CPU_SETSIZE; ++i) {
        if (!CPU_ISSET(i, &e->affinity)) continue;
        fprintf(out, "%s%u", comma ? "," : "", i);
        comma = true;
    }
    fprintf(out, "],\"available_cpus\":%u,\"quota\":", e->cpus);
    if (e->quota_known) fprintf(out, "%.17g", e->quota);
    else fputs("null", out);
    fputs(",\"quota_effective_upper_bound\":", out);
    fprintf(out, "%.17g,\"quota_reason\":", e->quota);
    pm_json_string(out, e->quota_text);
    fputs(",\"cgroup_path\":", out);
    pm_json_string(out, e->cgroup_path[0] ? e->cgroup_path : NULL);
    fputs(",\"clock\":{\"id\":", out);
    pm_json_string(out, run->config.thread_cpu_clock ?
                   "CLOCK_THREAD_CPUTIME_ID" : "CLOCK_MONOTONIC_RAW");
    fputc(',', out);
    fprintf(out, "\"resolution_ns\":%llu,\"overhead_ns\":%llu},",
            (unsigned long long)e->clock_resolution,
            (unsigned long long)e->clock_overhead);
    fprintf(out, "\"capabilities\":{\"sse2\":true,\"avx2\":%s,\"fma\":%s},",
            e->avx2 ? "true" : "false", e->fma ? "true" : "false");
    fprintf(out, "\"load\":[%.17g,%.17g,%.17g],", e->load[0],
            e->load[1], e->load[2]);
    fputs("\"frequency_khz\":", out);
    if (e->frequency_khz > 0) fprintf(out, "%ld", e->frequency_khz);
    else fputs("null", out);
    fputs(",\"frequency_unavailable_reason\":", out);
    pm_json_string(out, e->frequency_khz > 0 ? NULL :
                   "cpu0 cpufreq attribute unavailable");
    fputs(",\"last_level_cache_bytes\":", out);
    if (e->llc) fprintf(out, "%zu", e->llc);
    else fputs("null", out);
    fprintf(out, ",\"cache_resident_possible\":%s,\"smt_active\":",
            e->llc >= 16777216 ? "true" : "false");
    if (e->smt >= 0) fprintf(out, "%ld", e->smt);
    else fputs("null", out);
    fputs(",\"heterogeneous_cores\":null,", out);
    fputs("\"heterogeneous_cores_unavailable_reason\":", out);
    pm_json_string(out, "per-core topology enumeration deferred");
    fputs(",\"virtualization\":", out);
    pm_json_string(out, e->hypervisor[0] ? e->hypervisor : NULL);
    fprintf(out, ",\"state_restored\":%s}", run->restored ? "true" : "false");
}
