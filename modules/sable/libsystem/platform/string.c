/* libsystem_platform: string and memory routines. */
#include "sable_libsystem.h"

void *memmove(void *, const void *, size_t);

/* Word-at-a-time helpers: a 64-bit word has a zero byte when
 * (w - 0x01..01) & ~w & 0x80..80 is nonzero. */
#define ONES 0x0101010101010101ull
#define HIGHS 0x8080808080808080ull
static inline bool has_zero(uint64_t w) { return ((w - ONES) & ~w & HIGHS) != 0; }

EXPORT size_t strlen(const char *s) {
  const char *p = s;
  while ((uintptr_t)p & 7) {
    if (!*p) return (size_t)(p - s);
    p++;
  }
  const uint64_t *w = (const uint64_t *)p;
  while (!has_zero(*w)) w++;
  p = (const char *)w;
  while (*p) p++;
  return (size_t)(p - s);
}
EXPORT size_t strnlen(const char *s, size_t max) {
  size_t n = 0;
  while (n < max && s[n]) n++;
  return n;
}
EXPORT int memcmp(const void *a, const void *b, size_t n) {
  const unsigned char *x = a, *y = b;
  while (n >= 8) {
    uint64_t u, v;
    __builtin_memcpy(&u, x, 8);
    __builtin_memcpy(&v, y, 8);
    if (u != v) break;
    x += 8;
    y += 8;
    n -= 8;
  }
  for (; n; n--, x++, y++)
    if (*x != *y) return (int)*x - (int)*y;
  return 0;
}
EXPORT int bcmp(const void *a, const void *b, size_t n) { return memcmp(a, b, n) != 0; }
EXPORT int timingsafe_bcmp(const void *a, const void *b, size_t n) {
  const unsigned char *x = a, *y = b;
  unsigned char d = 0;
  for (size_t i = 0; i < n; i++) d |= x[i] ^ y[i];
  return d != 0;
}
/* 0 when the n bytes (n a multiple of 8, s 8-byte aligned) are all zero */
EXPORT unsigned long _platform_memcmp_zero_aligned8(const void *s, size_t n) {
  const uint64_t *w = s;
  uint64_t acc = 0;
  for (size_t i = 0; i < n / 8; i++) acc |= w[i];
  return acc != 0;
}
EXPORT void *memchr(const void *s, int c, size_t n) {
  const unsigned char *p = s;
  for (; n; n--, p++)
    if (*p == (unsigned char)c) return (void *)p;
  return NULL;
}
EXPORT void *memccpy(void *dst, const void *src, int c, size_t n) {
  unsigned char *d = dst;
  const unsigned char *s = src;
  for (; n; n--) {
    unsigned char ch = *s++;
    *d++ = ch;
    if (ch == (unsigned char)c) return d;
  }
  return NULL;
}
EXPORT char *strchr(const char *s, int c) {
  for (;; s++) {
    if (*s == (char)c) return (char *)s;
    if (!*s) return NULL;
  }
}
EXPORT char *index(const char *s, int c) { return strchr(s, c); }
EXPORT int strcmp(const char *a, const char *b) {
  const unsigned char *x = (const unsigned char *)a, *y = (const unsigned char *)b;
  while (*x && *x == *y) x++, y++;
  return (int)*x - (int)*y;
}
EXPORT int strncmp(const char *a, const char *b, size_t n) {
  const unsigned char *x = (const unsigned char *)a, *y = (const unsigned char *)b;
  for (; n; n--, x++, y++) {
    if (*x != *y) return (int)*x - (int)*y;
    if (!*x) return 0;
  }
  return 0;
}
EXPORT char *strcpy(char *dst, const char *src) {
  memmove(dst, src, strlen(src) + 1);
  return dst;
}
EXPORT char *stpcpy(char *dst, const char *src) {
  size_t n = strlen(src);
  memmove(dst, src, n + 1);
  return dst + n;
}
EXPORT char *strncpy(char *dst, const char *src, size_t n) {
  size_t i = 0;
  for (; i < n && src[i]; i++) dst[i] = src[i];
  for (; i < n; i++) dst[i] = 0;
  return dst;
}
EXPORT size_t strlcpy(char *dst, const char *src, size_t size) {
  size_t len = strlen(src);
  if (size) {
    size_t n = len < size - 1 ? len : size - 1;
    memmove(dst, src, n);
    dst[n] = 0;
  }
  return len;
}
EXPORT size_t strlcat(char *dst, const char *src, size_t size) {
  size_t dlen = strnlen(dst, size);
  if (dlen == size) return size + strlen(src);
  return dlen + strlcpy(dst + dlen, src, size - dlen);
}
EXPORT char *strstr(const char *hay, const char *needle) {
  size_t n = strlen(needle);
  if (!n) return (char *)hay;
  for (; *hay; hay++)
    if (*hay == *needle && strncmp(hay, needle, n) == 0) return (char *)hay;
  return NULL;
}

static void pattern(void *dst, const void *pat, size_t plen, size_t n) {
  unsigned char *d = dst;
  const unsigned char *p = pat;
  (void)*(volatile const unsigned char *)p; /* the pattern is read first, as Apple's does */
  size_t i = 0;
  if (n >= plen) {
    sable_copy(d, p, plen);
    i = plen;
    /* double the filled prefix */
    while (i * 2 <= n) {
      memmove(d + i, d, i);
      i *= 2;
    }
    memmove(d + i, d, n - i);
    return;
  }
  for (; i < n; i++) d[i] = p[i % plen];
}
EXPORT void memset_pattern4(void *dst, const void *pat, size_t n) { pattern(dst, pat, 4, n); }
EXPORT void memset_pattern8(void *dst, const void *pat, size_t n) { pattern(dst, pat, 8, n); }
EXPORT void memset_pattern16(void *dst, const void *pat, size_t n) { pattern(dst, pat, 16, n); }

EXPORT int ffs(int v) { return v ? __builtin_ctz((unsigned)v) + 1 : 0; }
EXPORT int ffsl(long v) { return v ? __builtin_ctzl((unsigned long)v) + 1 : 0; }
EXPORT int ffsll(long long v) { return v ? __builtin_ctzll((unsigned long long)v) + 1 : 0; }
EXPORT int fls(int v) { return v ? 32 - __builtin_clz((unsigned)v) : 0; }
EXPORT int flsl(long v) { return v ? 64 - __builtin_clzl((unsigned long)v) : 0; }
EXPORT int flsll(long long v) { return v ? 64 - __builtin_clzll((unsigned long long)v) : 0; }

/* the _platform_ names libsystem_c and others call */
EXPORT size_t _platform_strlen(const char *s) { return strlen(s); }
EXPORT size_t _platform_strnlen(const char *s, size_t n) { return strnlen(s, n); }
EXPORT int _platform_memcmp(const void *a, const void *b, size_t n) { return memcmp(a, b, n); }
EXPORT int _platform_bcmp(const void *a, const void *b, size_t n) { return bcmp(a, b, n); }
EXPORT void *_platform_memchr(const void *s, int c, size_t n) { return memchr(s, c, n); }
EXPORT void *_platform_memccpy(void *d, const void *s, int c, size_t n) { return memccpy(d, s, c, n); }
EXPORT char *_platform_strchr(const char *s, int c) { return strchr(s, c); }
EXPORT int _platform_strcmp(const char *a, const char *b) { return strcmp(a, b); }
EXPORT int _platform_strncmp(const char *a, const char *b, size_t n) { return strncmp(a, b, n); }
EXPORT char *_platform_strcpy(char *d, const char *s) { return strcpy(d, s); }
EXPORT char *_platform_strncpy(char *d, const char *s, size_t n) { return strncpy(d, s, n); }
EXPORT size_t _platform_strlcpy(char *d, const char *s, size_t n) { return strlcpy(d, s, n); }
EXPORT size_t _platform_strlcat(char *d, const char *s, size_t n) { return strlcat(d, s, n); }
EXPORT char *_platform_strstr(const char *h, const char *n) { return strstr(h, n); }
EXPORT void _platform_memset_pattern4(void *d, const void *p, size_t n) { memset_pattern4(d, p, n); }
EXPORT void _platform_memset_pattern8(void *d, const void *p, size_t n) { memset_pattern8(d, p, n); }
EXPORT void _platform_memset_pattern16(void *d, const void *p, size_t n) { memset_pattern16(d, p, n); }
