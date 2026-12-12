#include "meter.h"
#include <string.h>

struct sha_state {
    uint32_t h[8];
    unsigned char block[64];
    size_t used;
    uint64_t bytes;
};
static const uint32_t constants[64] = {
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5,
    0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
    0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
    0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
    0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
    0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2
};

/* Rotate words with defined unsigned shifts. */
static uint32_t rotate(uint32_t x, unsigned n)
{
    return (x >> n) | (x << (32 - n));
}

/* Compress one SHA-256 block using the FIPS round equations. */
static void compress(struct sha_state *s)
{
    uint32_t w[64], v[8];
    for (unsigned i = 0; i < 16; ++i) {
        const unsigned char *p = s->block + i * 4;
        w[i] = (uint32_t)p[0] << 24 | (uint32_t)p[1] << 16 |
               (uint32_t)p[2] << 8 | p[3];
    }
    for (unsigned i = 16; i < 64; ++i) {
        uint32_t a = w[i - 15], b = w[i - 2];
        uint32_t x = rotate(a, 7) ^ rotate(a, 18) ^ (a >> 3);
        uint32_t y = rotate(b, 17) ^ rotate(b, 19) ^ (b >> 10);
        w[i] = w[i - 16] + x + w[i - 7] + y;
    }
    memcpy(v, s->h, sizeof(v));
    for (unsigned i = 0; i < 64; ++i) {
        uint32_t e = v[4], a = v[0];
        uint32_t x = rotate(e, 6) ^ rotate(e, 11) ^ rotate(e, 25);
        uint32_t t = v[7] + x + ((e & v[5]) ^ (~e & v[6])) +
                     constants[i] + w[i];
        uint32_t y = rotate(a, 2) ^ rotate(a, 13) ^ rotate(a, 22);
        uint32_t u = y + ((a & v[1]) ^ (a & v[2]) ^ (v[1] & v[2]));
        for (unsigned j = 7; j > 0; --j) v[j] = v[j - 1];
        v[4] += t;
        v[0] = t + u;
    }
    for (unsigned i = 0; i < 8; ++i) s->h[i] += v[i];
}

/* Start a fresh hash, independent of previous invocations. */
static struct sha_state initial(void)
{
    return (struct sha_state){.h = {
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19
    }};
}

/* Stream bytes through a bounded block buffer. */
static void update(struct sha_state *s, const void *data, size_t size)
{
    const unsigned char *p = data;
    s->bytes += size;
    while (size) {
        size_t take = 64 - s->used;
        if (take > size) take = size;
        memcpy(s->block + s->used, p, take);
        s->used += take;
        p += take;
        size -= take;
        if (s->used == 64) {
            compress(s);
            s->used = 0;
        }
    }
}

/* Pad and encode a digest as lowercase ASCII. */
static void finish(struct sha_state *s, char hex[65])
{
    uint64_t bits = s->bytes * 8;
    unsigned char padding[128] = {0x80};
    size_t count = s->used < 56 ? 56 - s->used : 120 - s->used;
    update(s, padding, count);
    for (unsigned i = 0; i < 8; ++i)
        padding[i] = (unsigned char)(bits >> (56 - i * 8));
    update(s, padding, 8);
    for (unsigned i = 0; i < 8; ++i)
        snprintf(hex + i * 8, 9, "%08x", s->h[i]);
}

/* Hash a file without invoking a subprocess at runtime. */
bool pm_hash_file(const char *path, char hex[65])
{
    FILE *file = fopen(path, "rb");
    if (!file) return false;
    struct sha_state state = initial();
    unsigned char buffer[8192];
    size_t count;
    while ((count = fread(buffer, 1, sizeof(buffer), file)) != 0)
        update(&state, buffer, count);
    bool ok = !ferror(file);
    if (fclose(file) != 0) ok = false;
    if (ok) finish(&state, hex);
    return ok;
}

/* Hash public environment descriptors, never host identifiers. */
void pm_hash_bytes(const void *data, size_t size, char hex[65])
{
    struct sha_state state = initial();
    update(&state, data, size);
    finish(&state, hex);
}
