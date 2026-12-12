#include "meter.h"
#include "build_identity.h"
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* Configuration records every setting that affects reference identity. */
static void configuration(FILE *out, const struct pm_run *run)
{
    const struct pm_config *c = &run->config;
    fputs("{\"command\":", out);
    pm_json_string(out, c->command);
    fputs(",\"profile\":", out);
    pm_json_string(out, c->profile);
    fputc(',', out);
    pm_json_measurement(out, run);
    fprintf(out, ",\"threads\":%u,\"requested_threads\":%u,",
            c->threads, c->requested_threads);
    fprintf(out, "\"memory_budget_bytes\":%zu,", c->memory_budget);
    fprintf(out, "\"hard_limit_ns\":%llu,", (unsigned long long)c->hard_limit);
    fputs("\"mode\":\"learn\",\"seed\":20261212,\"batches\":9,", out);
    fprintf(out, "\"batch_target_ns\":%llu,\"warmup_ns\":%llu,",
            (unsigned long long)c->target_ns,
            (unsigned long long)c->warmup_ns);
    fprintf(out, "\"minimum_batch_ns\":%llu,",
            (unsigned long long)c->minimum_batch_ns);
    fputs("\"recovery_ns\":10000000,\"placement\":", out);
    pm_json_string(out, c->pin_physical ? "physical_core_pinned" :
                   "inherited_affinity_unpinned");
    fputc(',', out);
    fputs("\"cache_state\":\"warm\",\"cold_start\":\"deferred\",", out);
    fputs("\"worker_stack_bytes\":131072,\"relative_mad_limit\":0.05,", out);
    fputs("\"working_set_ladder_bytes\":[32768,262144,2097152,16777216]}", out);
}

/* Emit the common top-level contract for every command, including errors. */
static bool render(struct pm_run *run, char **text, size_t *size)
{
    FILE *out = open_memstream(text, size);
    if (!out) return false;
    fputs("{\"schema_version\":1,\"status\":", out);
    pm_json_string(out, run->status);
    fputs(",\"error\":", out);
    pm_json_string(out, run->error);
    fprintf(out, ",\"exit_code\":%d,\"identity\":", run->exit_code);
    pm_json_identity(out, run);
    fputs(",\"environment\":", out);
    pm_json_environment(out, run);
    fputs(",\"configuration\":", out);
    configuration(out, run);
    fputs(",\"samples\":", out);
    pm_json_samples(out, run);
    fputs(",\"units_ns\":", out);
    pm_json_units(out, run);
    if (!strcmp(run->config.command, "describe")) {
        fputs(",\"manifest\":", out);
        const char *parts[] = PM_MANIFEST_JSON;
        for (size_t i = 0; i < sizeof(parts) / sizeof(parts[0]); ++i)
            fputs(parts[i], out);
    }
    fprintf(out, ",\"elapsed_ns\":%llu}\n",
            (unsigned long long)(pm_now() - run->started));
    bool ok = !ferror(out);
    if (fclose(out)) ok = false;
    return ok;
}

/* Write to a sibling temporary file and atomically replace the output. */
static bool save_atomic(const char *path, const char *text, size_t size)
{
    size_t length = strlen(path) + 16;
    char *temporary = malloc(length);
    if (!temporary) return false;
    snprintf(temporary, length, "%s.tmp.XXXXXX", path);
    int fd = mkstemp(temporary);
    if (fd < 0) {
        free(temporary);
        return false;
    }
    size_t written = 0;
    bool ok = true;
    while (written < size) {
        ssize_t n = write(fd, text + written, size - written);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) { ok = false; break; }
        written += (size_t)n;
    }
    if (ok && fsync(fd)) ok = false;
    if (close(fd)) ok = false;
    if (ok && rename(temporary, path)) ok = false;
    if (!ok) unlink(temporary);
    free(temporary);
    return ok;
}

/* stdout receives exactly one JSON document; progress stays on stderr. */
int pm_report(struct pm_run *run)
{
    char *text = NULL;
    size_t size = 0;
    if (!render(run, &text, &size)) {
        free(text);
        fputs("{\"schema_version\":1,\"status\":\"error\","
              "\"error\":\"JSON allocation failure\"}\n", stdout);
        return 7;
    }
    if (run->config.output && !save_atomic(run->config.output, text, size)) {
        free(text);
        text = NULL;
        run->exit_code = 7;
        run->status = "error";
        run->error = "atomic output write failed";
        if (!render(run, &text, &size)) { free(text); return 7; }
    }
    if (run->error) fprintf(stderr, "%s\n", run->error);
    bool ok = fwrite(text, 1, size, stdout) == size && !fflush(stdout);
    free(text);
    return ok ? run->exit_code : 7;
}
