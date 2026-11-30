/* Built into each library only by SABLE_LIBSYSTEM_TRACE=1
 * scripts/build-libsystem.sh: the first call of every function is logged
 * to stderr as "sable-libsystem-call LIB 0xOFFSET", for the runtime
 * inventory in docs/libsystem.md (scripts/libsystem-inventory.py). */
#include "sable_libsystem.h"

#define NOINSTR __attribute__((no_instrument_function)) HIDDEN

extern const char __dso_handle[];
static void *volatile seen[16384];

NOINSTR void __sable_trace(void *fn) {
  uintptr_t h = ((uintptr_t)fn >> 2) & 16383;
  for (unsigned i = 0; i < 16384; i++, h = (h + 1) & 16383) {
    void *cur = seen[h];
    if (cur == fn) return;
    if (cur) continue;
    void *z = NULL;
    if (!__atomic_compare_exchange_n(&seen[h], &z, fn, false, __ATOMIC_RELAXED, __ATOMIC_RELAXED)) {
      if (z == fn) return;
      continue;
    }
    char buf[64];
    const char *pre = "sable-libsystem-call " SABLE_LIB " 0x";
    size_t n = 0;
    for (; pre[n]; n++) buf[n] = pre[n];
    uintptr_t off = (uintptr_t)fn - (uintptr_t)__dso_handle;
    for (int s = 28; s >= 0; s -= 4) buf[n++] = "0123456789abcdef"[(off >> s) & 15];
    buf[n++] = '\n';
    sys3(SYS_write, 2, buf, n);
    return;
  }
}
NOINSTR void __cyg_profile_func_enter(void *fn, void *site) { (void)site; __sable_trace(fn); }
NOINSTR void __cyg_profile_func_exit(void *fn, void *site) { (void)fn; (void)site; }
