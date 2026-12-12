#include "meter.h"
#include "build_identity.h"
#include <math.h>
#include <string.h>

/* JSON strings escape controls, quotes and backslashes explicitly. */
void pm_json_string(FILE *out, const char *value)
{
    if (!value) {
        fputs("null", out);
        return;
    }
    fputc('"', out);
    for (const unsigned char *p = (const unsigned char *)value; *p; ++p) {
        if (*p == '"' || *p == '\\') fprintf(out, "\\%c", *p);
        else if (*p < 32 || *p >= 127) fprintf(out, "\\u%04x", *p);
        else fputc(*p, out);
    }
    fputc('"', out);
}

/* Parallel suffixes distinguish thread count as part of sample identity. */
static void sample_id(FILE *out, const struct pm_sample *sample)
{
    char id[160];
    if (sample->spec.kind == K_PARALLEL)
        snprintf(id, sizeof(id), "%s.%u", sample->spec.id, sample->threads);
    else snprintf(id, sizeof(id), "%s", sample->spec.id);
    pm_json_string(out, id);
}

/* Name every member set exactly as the consumer's unit contract requires. */
static void membership_key(const struct pm_sample *s, char key[64])
{
    const char *groups[] = {"integer", "floating", "vector", "control",
                            "memory", "cooperation"};
    const char *units[] = {"Ui", "Uf", "Uv", "Uc", "Um", "Uq"};
    key[0] = 0;
    for (unsigned i = 0; i < 6; ++i)
        if (!strcmp(s->spec.group, groups[i]) &&
            (s->spec.member || i == 5)) snprintf(key, 64, "%s", units[i]);
    if (s->spec.kind == K_PARALLEL)
        snprintf(key, 64, !strcmp(s->spec.mode, "fixed_total") ?
                 "Up_%u" : "Up_independent_%u", s->threads);
}

/* Emit hierarchical unit definitions with explicit sample membership. */
static void unit_members(FILE *out, const struct pm_run *run)
{
    fputs("{\"Us\":[\"Ui\",\"Uf\",\"Uv\",\"Uc\",\"Um\"]", out);
    const char *base[] = {"Ui", "Uf", "Uv", "Uc", "Um", "Uq"};
    char keys[PM_MAX_SAMPLES][64];
    unsigned count = 6;
    for (unsigned i = 0; i < count; ++i)
        snprintf(keys[i], sizeof(keys[i]), "%s", base[i]);
    for (size_t i = 0; i < run->count; ++i) {
        if (run->samples[i].spec.kind != K_PARALLEL) continue;
        membership_key(&run->samples[i], keys[count++]);
    }
    for (unsigned k = 0; k < count; ++k) {
        fputc(',', out);
        pm_json_string(out, keys[k]);
        fputs(":[", out);
        bool comma = false;
        for (size_t i = 0; i < run->count; ++i) {
            char member[64];
            membership_key(&run->samples[i], member);
            if (strcmp(member, keys[k])) continue;
            if (comma) fputc(',', out);
            sample_id(out, &run->samples[i]);
            comma = true;
        }
        fputc(']', out);
    }
    fputc('}', out);
}

/* Explicit measurement domains are shared by configuration and identity. */
void pm_json_measurement(FILE *out, const struct pm_run *run)
{
    bool cpu = run->config.thread_cpu_clock;
    fputs("\"measurement_protocol\":", out);
    pm_json_string(out, run->config.configured_timing ?
                   "cpu-single-configured-v1" :
                   cpu ? "cpu-single-v1" : PM_SAMPLING_REVISION);
    fprintf(out, ",\"sampling_parameters\":{\"batch_target_ns\":%llu,"
            "\"warmup_ns\":%llu,\"minimum_batch_ns\":%llu,"
            "\"hard_limit_ns\":%llu},",
            (unsigned long long)run->config.target_ns,
            (unsigned long long)run->config.warmup_ns,
            (unsigned long long)run->config.minimum_batch_ns,
            (unsigned long long)run->config.hard_limit);
    fputs("\"measurement_clock\":", out);
    pm_json_string(out, cpu ? "CLOCK_THREAD_CPUTIME_ID" :
                   "CLOCK_MONOTONIC_RAW");
    fputs(",\"wall_clock\":\"CLOCK_MONOTONIC_RAW\",", out);
    fputs("\"selected_domains\":[\"integer\",\"floating\",\"vector\","
          "\"control\",\"memory\"", out);
    if (!cpu) fputs(",\"parallel\",\"cooperation\"", out);
    fputc(']', out);
}

/* Unit membership is explicit and independent of runtime success. */
void pm_json_identity(FILE *out, const struct pm_run *run)
{
    fputs("{\"suite_revision\":", out);
    pm_json_string(out, PM_SUITE_REVISION);
    fputs(",\"sampling_revision\":", out);
    pm_json_string(out, run->config.configured_timing ?
                   "cpu-single-configured-v1" :
                   run->config.thread_cpu_clock ? "cpu-single-v1" :
                   PM_SAMPLING_REVISION);
    fputc(',', out);
    pm_json_measurement(out, run);
    fputs(",\"sampling_profile\":", out);
    pm_json_string(out, run->config.profile);
    fputs(",\"placement\":", out);
    pm_json_string(out, run->config.pin_physical ? "physical_core_pinned" :
                   "inherited_affinity_unpinned");
    fputs(",\"worker_cpus\":[", out);
    for (unsigned i = 0; run->config.pin_physical &&
         i < run->config.threads; ++i)
        fprintf(out, "%s%u", i ? "," : "", run->env.physical_cpus[i]);
    fputc(']', out);
    fputs(",\"kernel_revision\":", out);
    pm_json_string(out, PM_KERNEL_REVISION);
    fputs(",\"unit_revision\":", out);
    pm_json_string(out, PM_UNIT_REVISION);
    fputs(",\"manifest_sha256\":", out);
    pm_json_string(out, PM_MANIFEST_SHA256);
    fputs(",\"binary_sha256\":", out);
    pm_json_string(out, run->binary_sha256[0] ? run->binary_sha256 : NULL);
    fputs(",\"build_identity\":", out);
    fputs(PM_BUILD_JSON, out);
    fputs(",\"isa_profile\":\"x86-64-sse2\",", out);
    fputs("\"stability\":\"experimental\",\"unit_members\":", out);
    unit_members(out, run);
    fputc('}', out);
}

/* Emit one detailed sample with null statistics until nine valid batches. */
static void json_sample(FILE *out, const struct pm_sample *s)
{
    fputs("{\"id\":", out);
    sample_id(out, s);
    fputs(",\"group\":", out);
    pm_json_string(out, s->spec.group);
    fputs(",\"status\":", out);
    pm_json_string(out, s->status);
    fputs(",\"reason\":", out);
    pm_json_string(out, s->reason);
    fputs(",\"selection\":", out);
    pm_json_string(out, s->not_selected ? "not_selected" : "selected");
    fprintf(out, ",\"required\":%s,\"correctness\":%s,",
            s->spec.required ? "true" : "false",
            s->checked ? "true" : "false");
    if (s->count == PM_BATCHES)
        fprintf(out, "\"median_ns\":%.17g,\"mad_ns\":%.17g,",
                s->median, s->mad);
    else fputs("\"median_ns\":null,\"mad_ns\":null,", out);
    fprintf(out, "\"batch_repeats\":%llu,\"work_units\":%llu,",
            (unsigned long long)s->repeats, (unsigned long long)s->work);
    fprintf(out, "\"standard_rounds\":%u,\"logical_bytes\":",
            pm_standard_rounds(s));
    if (s->spec.kind == K_COPY || s->spec.kind == K_TRIAD)
        fprintf(out, "%llu,", (unsigned long long)pm_logical_bytes(s));
    else fputs("null,", out);
    fprintf(out, "\"working_set_bytes\":%zu,\"threads\":%u,\"mode\":",
            s->spec.bytes, s->threads);
    pm_json_string(out, s->spec.mode);
    fputs(",\"worker_cpus\":[", out);
    for (unsigned i = 0; s->pinned && i < s->threads; ++i)
        fprintf(out, "%s%u", i ? "," : "", s->worker_cpus[i]);
    fputc(']', out);
    if (s->repeats)
        fprintf(out, ",\"framework_overhead_ns\":%.17g,", s->overhead);
    else fputs(",\"framework_overhead_ns\":null,", out);
    if (s->count)
        fprintf(out, "\"thread_cpu_ns\":%.17g,", s->cpu_ns);
    else fputs("\"thread_cpu_ns\":null,", out);
    fputs("\"raw_ns\":[", out);
    for (unsigned i = 0; i < s->count; ++i)
        fprintf(out, "%s%.17g", i ? "," : "", s->raw[i]);
    fputs("],\"raw_batch_ns\":[", out);
    for (unsigned i = 0; i < s->count; ++i)
        fprintf(out, "%s%.17g", i ? "," : "", s->raw_batch[i]);
    fputs("],\"raw_wall_ns\":[", out);
    for (unsigned i = 0; i < s->count; ++i)
        fprintf(out, "%s%.17g", i ? "," : "", s->raw_wall[i]);
    fputs("],\"raw_wall_batch_ns\":[", out);
    for (unsigned i = 0; i < s->count; ++i)
        fprintf(out, "%s%.17g", i ? "," : "", s->raw_wall_batch[i]);
    fputs("]}", out);
}

/* The entire catalog remains present on failure and unsupported CPUs. */
void pm_json_samples(FILE *out, const struct pm_run *run)
{
    fputc('[', out);
    for (size_t i = 0; i < run->count; ++i) {
        if (i) fputc(',', out);
        json_sample(out, &run->samples[i]);
    }
    fputc(']', out);
}

/* Incomplete member sets never produce a composite reference time. */
static double group_unit(const struct pm_run *run, const char *group,
                         unsigned threads, const char *mode)
{
    double sum = 0;
    unsigned count = 0;
    for (size_t i = 0; i < run->count; ++i) {
        const struct pm_sample *s = &run->samples[i];
        if (strcmp(s->spec.group, group)) continue;
        if (threads && s->threads != threads) continue;
        if (mode && strcmp(s->spec.mode, mode)) continue;
        if (!threads && strcmp(group, "cooperation") && !s->spec.member)
            continue;
        if (s->count != PM_BATCHES || strcmp(s->status, "pass")) return 0;
        if (!isfinite(s->median) || s->median <= 0) return 0;
        sum += log(s->median);
        ++count;
    }
    return count ? exp(sum / count) : 0;
}

/* Null is the sole representation of an unavailable unit. */
static void unit_value(FILE *out, const char *name, double value, bool comma)
{
    if (comma) fputc(',', out);
    pm_json_string(out, name);
    if (value > 0 && isfinite(value)) fprintf(out, ":%.17g", value);
    else fputs(":null", out);
}

/* Five equal group weights prevent the memory ladder dominating Us. */
void pm_json_units(FILE *out, const struct pm_run *run)
{
    const char *groups[] = {"integer", "floating", "vector", "control",
                            "memory"};
    const char *names[] = {"Ui", "Uf", "Uv", "Uc", "Um"};
    double sum = 0;
    bool complete = true;
    fputc('{', out);
    for (unsigned i = 0; i < 5; ++i) {
        double value = group_unit(run, groups[i], 0, NULL);
        unit_value(out, names[i], value, i != 0);
        if (value > 0) sum += log(value);
        else complete = false;
    }
    unit_value(out, "Us", complete ? exp(sum / 5) : 0, true);
    unit_value(out, "Uq", group_unit(run, "cooperation", 0, NULL), true);
    unsigned counts[] = {1, 2, run->config.threads};
    for (unsigned i = 0; i < 3; ++i) {
        if (i == 2 && counts[i] <= 2) continue;
        char name[64];
        snprintf(name, sizeof(name), "Up_%u", counts[i]);
        unit_value(out, name, group_unit(run, "parallel", counts[i],
                                        "fixed_total"), true);
        snprintf(name, sizeof(name), "Up_independent_%u", counts[i]);
        unit_value(out, name, group_unit(run, "parallel", counts[i],
                                        "fixed_per_thread"), true);
    }
    fputc('}', out);
}
