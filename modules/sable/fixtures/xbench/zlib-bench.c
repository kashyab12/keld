// SPDX-License-Identifier: MIT
// zlib workload: deflate + inflate of generated, partly compressible data.
// Output is deterministic (no timing); the harness measures wall time.
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <zlib.h>

#ifndef ROUNDS
#define ROUNDS 24
#endif
#define CHUNK (4u << 20)

static uint64_t rng = 0x9e3779b97f4a7c15ull;
static uint64_t next(void) {
    rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17;
    return rng;
}

// Text-like data: words from a small vocabulary, numbers and occasional noise.
static void generate(unsigned char *buf, size_t n) {
    static const char *words[] = {"sable", "arm64", "x86", "translate", "block", "cache", "the", "of",
                                  "register", "memory", "branch", "atomic", "fence", "page", "{", "}",
                                  "\"key\":", "0x", "return", "\n"};
    size_t i = 0;
    while (i < n) {
        uint64_t r = next();
        if ((r & 31) == 0) {
            buf[i++] = (unsigned char)(r >> 8);
            continue;
        }
        const char *w = words[(r >> 5) % (sizeof words / sizeof *words)];
        while (*w && i < n) buf[i++] = (unsigned char)*w++;
        if (i < n) buf[i++] = (r >> 20) & 1 ? ' ' : (unsigned char)('0' + (r >> 21) % 10);
    }
}

int main(void) {
    unsigned char *in = malloc(CHUNK), *out = malloc(CHUNK), *comp = malloc(compressBound(CHUNK));
    if (!in || !out || !comp) return 2;
    uint32_t total_crc = 0;
    uint64_t total_comp = 0;
    for (int round = 0; round < ROUNDS; round++) {
        generate(in, CHUNK);
        int level = 1 + round % 9;
        uLongf clen = compressBound(CHUNK);
        if (compress2(comp, &clen, in, CHUNK, level) != Z_OK) return 3;
        uLongf olen = CHUNK;
        if (uncompress(out, &olen, comp, clen) != Z_OK || olen != CHUNK) return 4;
        if (memcmp(in, out, CHUNK) != 0) { printf("round %d: mismatch\n", round); return 5; }
        uint32_t a = adler32(adler32(0, 0, 0), in, CHUNK);
        uint32_t c = crc32(crc32(0, 0, 0), comp, clen);
        total_crc = crc32(total_crc, (const unsigned char *)&c, sizeof c);
        total_comp += clen;
        printf("round %2d level %d in %u comp %lu adler32 %08x crc32(comp) %08x\n", round, level, CHUNK,
               (unsigned long)clen, a, c);
    }
    printf("zlib %s rounds %d total_comp %llu checksum %08x\n", zlibVersion(), ROUNDS,
           (unsigned long long)total_comp, total_crc);
    printf("zlib-bench OK\n");
    return 0;
}
