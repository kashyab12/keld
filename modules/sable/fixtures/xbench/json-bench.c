// SPDX-License-Identifier: MIT
// JSON workload: generate JSON text, parse it with cJSON, walk it, mutate,
// serialize, reparse. Output is deterministic (no timing).
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "cJSON.h"

#ifndef ROUNDS
#define ROUNDS 100
#endif
#define RECORDS 6000
#define TEXT_CAP (4u << 20)

static uint64_t rng = 0x2545f4914f6cdd1dull;
static uint32_t next(void) {
    rng ^= rng >> 12; rng ^= rng << 25; rng ^= rng >> 27;
    return (uint32_t)((rng * 0x2545f4914f6cdd1dull) >> 32);
}

static uint64_t fnv(const char *s, size_t n, uint64_t h) {
    for (size_t i = 0; i < n; i++) { h ^= (unsigned char)s[i]; h *= 0x100000001b3ull; }
    return h;
}

typedef struct { char *p; size_t len, cap; } buf_t;
static void put(buf_t *b, const char *fmt, ...) __attribute__((format(printf, 2, 3)));
#include <stdarg.h>
static void put(buf_t *b, const char *fmt, ...) {
    for (;;) {
        va_list ap; va_start(ap, fmt);
        int n = vsnprintf(b->p + b->len, b->cap - b->len, fmt, ap);
        va_end(ap);
        if ((size_t)n < b->cap - b->len) { b->len += (size_t)n; return; }
        b->cap = b->cap * 2 + (size_t)n; b->p = realloc(b->p, b->cap);
        if (!b->p) exit(2);
    }
}

static char *generate(void) {
    static const char *tags[] = {"alpha", "beta", "gamma", "delta", "esc\\\"aped", "uni\\u00e9", "tab\\t", "x"};
    buf_t b = {malloc(TEXT_CAP), 0, TEXT_CAP}; // no growth: musl realloc of big chunks uses mremap
    put(&b, "{\"version\":3,\"records\":[");
    for (int i = 0; i < RECORDS; i++) {
        uint32_t r = next();
        put(&b, "%s{\"id\":%d,\"name\":\"user-%08x\",\"score\":%d,\"ratio\":%d.%02d,\"active\":%s,\"tags\":[",
            i ? "," : "", i, r, (int)(r % 100000) - 50000, (int)(r >> 20) % 1000, (int)(r >> 8) % 100,
            (r & 1) ? "true" : "false");
        int nt = 1 + (int)(r >> 28) % 5;
        for (int t = 0; t < nt; t++) put(&b, "%s\"%s\"", t ? "," : "", tags[(r >> (t * 3)) % 8]);
        put(&b, "],\"geo\":{\"lat\":%d,\"lon\":%d,\"path\":[%d,%d,%d]},\"note\":null}", (int)(next() % 180) - 90,
            (int)(next() % 360) - 180, (int)next() % 1000, (int)next() % 1000, (int)next() % 1000);
    }
    put(&b, "]}");
    return b.p;
}

static uint64_t walk(const cJSON *n, uint64_t h) {
    for (; n; n = n->next) {
        if (n->string) h = fnv(n->string, strlen(n->string), h);
        if (cJSON_IsNumber(n)) { long long v = (long long)(n->valuedouble * 100.0); h = fnv((char *)&v, sizeof v, h); }
        else if (cJSON_IsString(n)) h = fnv(n->valuestring, strlen(n->valuestring), h);
        else if (cJSON_IsBool(n)) h = fnv(cJSON_IsTrue(n) ? "T" : "F", 1, h);
        else if (cJSON_IsNull(n)) h = fnv("N", 1, h);
        h = walk(n->child, h);
    }
    return h;
}

int main(void) {
    uint64_t total = 0xcbf29ce484222325ull;
    size_t text_bytes = 0;
    char *out = malloc(TEXT_CAP);
    if (!out) return 2;
    for (int round = 0; round < ROUNDS; round++) {
        char *text = generate();
        text_bytes += strlen(text);
        cJSON *root = cJSON_Parse(text);
        if (!root) { printf("parse failed in round %d\n", round); return 3; }
        uint64_t h = walk(root, 0xcbf29ce484222325ull);
        // Mutate: bump every score, drop inactive records' tags.
        cJSON *rec;
        long long scores = 0;
        cJSON_ArrayForEach(rec, cJSON_GetObjectItemCaseSensitive(root, "records")) {
            cJSON *s = cJSON_GetObjectItemCaseSensitive(rec, "score");
            cJSON_SetNumberValue(s, s->valuedouble + round);
            scores += (long long)s->valuedouble;
            if (cJSON_IsFalse(cJSON_GetObjectItemCaseSensitive(rec, "active")))
                cJSON_DeleteItemFromObjectCaseSensitive(rec, "tags");
        }
        // Preallocated print: cJSON_Print grows its buffer with realloc (mremap).
        if (!cJSON_PrintPreallocated(root, out, (int)TEXT_CAP, round & 1)) { printf("print failed\n"); return 5; }
        size_t olen = strlen(out);
        uint64_t oh = fnv(out, olen, 0xcbf29ce484222325ull);
        cJSON *again = cJSON_Parse(out);
        if (!again) { printf("reparse failed in round %d\n", round); return 4; }
        uint64_t h2 = walk(again, 0xcbf29ce484222325ull);
        total = fnv((char *)&h, sizeof h, total);
        total = fnv((char *)&oh, sizeof oh, total);
        total = fnv((char *)&h2, sizeof h2, total);
        if (round % 8 == 0)
            printf("round %2d in %zu out %zu scores %lld tree %016llx text %016llx\n", round, strlen(text), olen,
                   scores, (unsigned long long)h, (unsigned long long)oh);
        cJSON_Delete(again); cJSON_Delete(root); free(text);
    }
    printf("cJSON %s rounds %d records %d bytes %zu checksum %016llx\n", cJSON_Version(), ROUNDS, RECORDS,
           text_bytes, (unsigned long long)total);
    printf("json-bench OK\n");
    return 0;
}
