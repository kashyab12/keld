/* Memory routines the compiler may call from this library's own code.
 * Hidden: libsystem_platform exports the real ones. */
#include "sable_libsystem.h"

HIDDEN void *memcpy(void *d, const void *s, size_t n) {
  sable_copy(d, s, n);
  return d;
}
HIDDEN void *memmove(void *d, const void *s, size_t n) {
  unsigned char *a = d;
  const unsigned char *b = s;
  if (a < b || a >= b + n) {
    sable_copy(d, s, n);
  } else {
    while (n--) ((volatile unsigned char *)a)[n] = b[n];
  }
  return d;
}
HIDDEN void *memset(void *d, int c, size_t n) {
  volatile unsigned char *p = d;
  while (n--) *p++ = (unsigned char)c;
  return d;
}
HIDDEN void bzero(void *d, size_t n) { sable_bzero(d, n); }
