#include "meter.h"
#include <cpuid.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <sys/utsname.h>
#include <unistd.h>

volatile sig_atomic_t pm_cancelled;

/* Use the raw monotonic clock for all measured elapsed intervals. */
uint64_t pm_now(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC_RAW, &t) != 0) return 0;
    return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec;
}

/* Calling-thread CPU time excludes time while the thread is not running. */
uint64_t pm_cpu_now(void)
{
    struct timespec t;
    if (clock_gettime(CLOCK_THREAD_CPUTIME_ID, &t)) return 0;
    return (uint64_t)t.tv_sec * 1000000000 + (uint64_t)t.tv_nsec;
}

/* Budget checks are shared by calibration, batches and pool waits. */
bool pm_expired(const struct pm_run *run)
{
    return pm_cancelled || pm_now() >= run->config.deadline;
}

/* Recover after SIMD and threaded work, with interruptible sleep. */
void pm_recover(void)
{
    struct timespec t = {.tv_sec = 0, .tv_nsec = 10000000};
    while (nanosleep(&t, &t) != 0 && errno == EINTR)
        if (pm_cancelled) return;
}

/* Read a public one-line kernel attribute; missing values stay empty. */
static bool read_line(const char *path, char *out, size_t capacity)
{
    FILE *file = fopen(path, "r");
    if (!file) return false;
    bool ok = fgets(out, (int)capacity, file) != NULL;
    fclose(file);
    if (ok) out[strcspn(out, "\r\n")] = 0;
    return ok;
}

/* AVX2 requires CPU support and enabled XMM/YMM OS state. */
static void capabilities(struct pm_environment *env)
{
    unsigned a, b, c, d;
    __cpuid(0, a, b, c, d);
    unsigned maximum = a;
    __cpuid(1, a, b, c, d);
    bool osxsave = (c & bit_OSXSAVE) && (c & bit_AVX);
    env->fma = (c & bit_FMA) != 0;
    strcpy(env->hypervisor, (c & (1u << 31)) ? "present" : "absent");
    uint32_t low = 0, high = 0;
    if (osxsave)
        __asm__ volatile("xgetbv" : "=a"(low), "=d"(high) : "c"(0));
    bool ymm = osxsave && (low & 6) == 6;
    env->fma = env->fma && ymm;
    if (maximum >= 7) {
        __cpuid_count(7, 0, a, b, c, d);
        env->avx2 = ymm && (b & bit_AVX2);
    }
}

/* Read processor descriptions without collecting serial identifiers. */
static void processor(struct pm_environment *env)
{
    unsigned a, b, c, d;
    unsigned maximum = __get_cpuid_max(0x80000000, NULL);
    if (maximum >= 0x80000004) {
        uint32_t words[12];
        for (unsigned i = 0; i < 3; ++i) {
            __cpuid(0x80000002 + i, a, b, c, d);
            words[i * 4] = a;
            words[i * 4 + 1] = b;
            words[i * 4 + 2] = c;
            words[i * 4 + 3] = d;
        }
        memcpy(env->cpu, words, sizeof(words));
    }
    capabilities(env);
}

/* Capture cache/frequency hints; unknown values remain explicit nulls. */
static void topology(struct pm_environment *env)
{
    char text[128];
    long cache = sysconf(_SC_LEVEL3_CACHE_SIZE);
    env->llc = cache > 0 ? (size_t)cache : 0;
    if (read_line("/sys/devices/system/cpu/smt/active", text, sizeof(text)))
        env->smt = strtol(text, NULL, 10);
    else env->smt = -1;
    const char *freq = "/sys/devices/system/cpu/cpu0/cpufreq/"
                       "scaling_cur_freq";
    if (read_line(freq, text, sizeof(text)))
        env->frequency_khz = strtol(text, NULL, 10);
    read_line("/sys/devices/system/cpu/cpu0/microcode/version",
              env->microcode, sizeof(env->microcode));
    if (getloadavg(env->load, 3) != 3)
        for (unsigned i = 0; i < 3; ++i) env->load[i] = -1;
}

/* Derive usable concurrency from explicit request, affinity and quota. */
void pm_concurrency(struct pm_run *run)
{
    struct pm_environment *env = &run->env;
    unsigned available = env->quota_known ? (unsigned)env->quota : 1;
    if (!available) available = 1;
    if (available > env->cpus) available = env->cpus;
    if (available > PM_MAX_THREADS) available = PM_MAX_THREADS;
    unsigned request = run->config.requested_threads;
    run->config.threads = request && request < available ?
                          request : available;
}

/* Gather public machine signature and runtime resource constraints. */
int pm_environment(struct pm_run *run)
{
    struct pm_environment *env = &run->env;
    struct utsname os;
    if (uname(&os) != 0) return 7;
    if (strcmp(os.sysname, "Linux") || strcmp(os.machine, "x86_64"))
        return 3;
    snprintf(env->os, sizeof(env->os), "%.80s %.80s %.80s",
             os.sysname, os.release, os.machine);
    if (sched_getaffinity(0, sizeof(env->affinity), &env->affinity))
        return 7;
    env->cpus = (unsigned)CPU_COUNT(&env->affinity);
    if (!env->cpus) return 3;
    env->quota = env->cpus;
    processor(env);
    pm_detect_quota(env, "/proc/self/cgroup", "/proc/self/mountinfo");
    topology(env);
    pm_concurrency(run);
    if (pm_placement(run)) return 3;
    char signature[1024];
    snprintf(signature, sizeof(signature), "%s|%s|%u|%.6f",
             env->os, env->cpu, env->cpus, env->quota);
    pm_hash_bytes(signature, strlen(signature), env->machine_id);
    struct timespec resolution;
    clockid_t clock = run->config.thread_cpu_clock ? CLOCK_THREAD_CPUTIME_ID :
                      CLOCK_MONOTONIC_RAW;
    if (clock_getres(clock, &resolution)) return 7;
    if (run->config.thread_cpu_clock && !pm_cpu_now()) return 7;
    env->clock_resolution = (uint64_t)resolution.tv_sec * 1000000000 +
                            (uint64_t)resolution.tv_nsec;
    env->clock_overhead = UINT64_MAX;
    for (unsigned i = 0; i < 1000; ++i) {
        uint64_t before = run->config.thread_cpu_clock ?
                          pm_cpu_now() : pm_now();
        uint64_t after = run->config.thread_cpu_clock ? pm_cpu_now() : pm_now();
        if (after - before < env->clock_overhead)
            env->clock_overhead = after - before;
    }
    return pm_hash_file("/proc/self/exe", run->binary_sha256) ? 0 : 7;
}
