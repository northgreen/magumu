#include "meter.h"
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <unistd.h>

struct quota_mount {
    char root[1024];
    char point[1024];
    bool v2;
};

/* Match whole controller names in comma-separated cgroup fields. */
static bool controller(const char *text, const char *name)
{
    size_t n = strlen(name);
    for (const char *p = text; p && *p; p = strchr(p, ',')) {
        if (*p == ',') ++p;
        if (!strncmp(p, name, n) && (p[n] == ',' || p[n] == 0))
            return true;
    }
    return false;
}

/* Decode mountinfo's octal path escapes before accessing the filesystem. */
static bool mount_path(const char *input, char output[1024])
{
    size_t used = 0;
    for (size_t i = 0; input[i]; ++i) {
        if (used == 1023) return false;
        unsigned char ch = (unsigned char)input[i];
        if (ch == '\\') {
            unsigned value = 0;
            for (unsigned j = 1; j <= 3; ++j) {
                char digit = input[i + j];
                if (digit < '0' || digit > '7') return false;
                value = value * 8 + (unsigned)(digit - '0');
            }
            if (!value || value > 255) return false;
            ch = (unsigned char)value;
            i += 3;
        }
        output[used++] = (char)ch;
    }
    output[used] = 0;
    return output[0] == '/' && !strstr(output, "..");
}

/* Prefer the CPU v1 membership in hybrid hierarchies. */
static bool membership_path(const char *name, char path[1024], bool *v2)
{
    FILE *file = fopen(name, "r");
    if (!file) return false;
    char line[2048], unified[1024] = "";
    bool found = false;
    while (fgets(line, sizeof(line), file)) {
        char *first = strchr(line, ':'), *second;
        if (!first || !(second = strchr(first + 1, ':'))) continue;
        *second++ = 0;
        second[strcspn(second, "\r\n")] = 0;
        if (strlen(second) >= 1024 || second[0] != '/' ||
            strstr(second, "..")) continue;
        if (controller(first + 1, "cpu")) {
            strcpy(path, second);
            found = true;
            break;
        }
        if (first[1] == 0) strcpy(unified, second);
    }
    fclose(file);
    *v2 = !found;
    if (!found && unified[0]) { strcpy(path, unified); found = true; }
    return found;
}

/* Parse the mount root and mount point for the selected CPU hierarchy. */
static bool select_mount(const char *name, bool v2, struct quota_mount *m)
{
    FILE *file = fopen(name, "r");
    if (!file) return false;
    char line[4096];
    bool found = false;
    while (fgets(line, sizeof(line), file)) {
        char *separator = strstr(line, " - ");
        if (!separator) continue;
        *separator = 0;
        char type[64], source[1024], options[1024];
        if (sscanf(separator + 3, "%63s %1023s %1023s", type, source,
                   options) != 3) continue;
        if (strcmp(type, v2 ? "cgroup2" : "cgroup")) continue;
        if (!v2 && !controller(options, "cpu")) continue;
        char root[1024], point[1024];
        if (sscanf(line, "%*s %*s %*s %1023s %1023s", root, point) != 2)
            continue;
        if (!mount_path(root, m->root) || !mount_path(point, m->point))
            continue;
        m->v2 = v2;
        found = true;
        break;
    }
    fclose(file);
    return found;
}

/* Read a complete quota token; malformed values never imply unlimited. */
static bool read_value(const char *directory, const char *name,
                       char text[128])
{
    char path[2200];
    snprintf(path, sizeof(path), "%s/%s", directory, name);
    FILE *file = fopen(path, "r");
    if (!file) return false;
    bool ok = fgets(text, 128, file) != NULL;
    if (ok && !strchr(text, '\n') && !feof(file)) ok = false;
    fclose(file);
    return ok;
}

/* Parse positive bounded decimal values with full token consumption. */
static bool positive(const char *text, double *value)
{
    if (!text[0]) return false;
    for (const char *p = text; *p; ++p)
        if (*p < '0' || *p > '9') return false;
    char *end;
    *value = strtod(text, &end);
    return !*end && *value > 0 && *value <= 9007199254740991.0;
}

/* Return each level's CPU quota, with explicit unlimited representation. */
static bool level_quota(const char *directory, bool v2, double *cores)
{
    char text[128], amount[128], period[128], extra;
    if (v2) {
        if (!read_value(directory, "cpu.max", text) ||
            sscanf(text, "%127s %127s %c", amount, period, &extra) != 2)
            return false;
    } else {
        if (!read_value(directory, "cpu.cfs_quota_us", text) ||
            sscanf(text, "%127s %c", amount, &extra) != 1) return false;
        if (!read_value(directory, "cpu.cfs_period_us", text) ||
            sscanf(text, "%127s %c", period, &extra) != 1) return false;
    }
    double denominator, numerator;
    if (!positive(period, &denominator)) return false;
    if (!strcmp(amount, v2 ? "max" : "-1")) {
        *cores = -1;
        return true;
    }
    if (!positive(amount, &numerator)) return false;
    *cores = numerator / denominator;
    return true;
}

/* Linux's global unified root has no cpu.max; malformed files still fail. */
static bool absent_global_limit(const struct quota_mount *m)
{
    if (!m->v2 || strcmp(m->root, "/")) return false;
    char name[2200];
    snprintf(name, sizeof(name), "%s/cpu.max", m->point);
    return access(name, F_OK) != 0 && errno == ENOENT;
}

/* Inspect every visible ancestor; a missing interior value means unknown. */
static bool hierarchy(const struct quota_mount *m, const char *member,
                      double *quota)
{
    const char *suffix = member;
    size_t root_length = strlen(m->root);
    if (strcmp(m->root, "/")) {
        if (strncmp(member, m->root, root_length) ||
            (member[root_length] && member[root_length] != '/'))
            return false;
        suffix = member + root_length;
    }
    char path[2200];
    snprintf(path, sizeof(path), "%s%s", m->point, suffix);
    size_t length = strlen(path);
    while (length > strlen(m->point) && path[length - 1] == '/')
        path[--length] = 0;
    bool any = false;
    for (;;) {
        bool root = !strcmp(path, m->point);
        double cores;
        if (level_quota(path, m->v2, &cores)) {
            any = true;
            if (cores >= 0 && cores < *quota) *quota = cores;
        } else if (!(root && any && absent_global_limit(m))) {
            return false;
        }
        if (root) return any;
        char *slash = strrchr(path, '/');
        if (!slash || slash < path + strlen(m->point)) return false;
        *slash = 0;
    }
}

/* Unknown resource limits use one worker and retain a diagnostic reason. */
void pm_detect_quota(struct pm_environment *env, const char *membership,
                     const char *mountinfo)
{
    char member[1024];
    bool v2;
    struct quota_mount mount;
    double quota = env->cpus;
    env->quota_known = membership_path(membership, member, &v2) &&
                       select_mount(mountinfo, v2, &mount) &&
                       hierarchy(&mount, member, &quota);
    env->quota = env->quota_known ? quota : 1;
    if (env->quota_known)
        snprintf(env->cgroup_path, sizeof(env->cgroup_path), "%.500s", member);
    snprintf(env->quota_text, sizeof(env->quota_text), "%s",
             env->quota_known ? (v2 ? "visible cgroup-v2 hierarchy" :
                                      "visible cgroup-v1 CPU hierarchy") :
             "unknown CPU quota: unreadable or invalid hierarchy; one worker");
}
