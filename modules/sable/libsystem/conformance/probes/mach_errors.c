/* Dump what mach_error_string and mach_error_type return across the error
 * space, run in the Simulator against Apple's libsystem_kernel. Tab-separated:
 *   D sys type str          (a subsystem that is not listed)
 *   S sys sub type str      (a listed subsystem; str is its unknown-code text)
 *   C sys sub code str      (a code whose text differs from its subsystem's)
 *   N err type str          (-399..-100, the old sparse IPC codes)
 * scripts/libsystem-mach-errors.py turns it into kernel/mach_errors.c. */
#include <mach/mach_error.h>
#include <stdio.h>
#include <string.h>
#define E(s, u, c) ((((unsigned)(s) & 0x3f) << 26) | (((unsigned)(u) & 0xfff) << 14) | ((unsigned)(c) & 0x3fff))
static const char *S(const char *s) { return s ? s : "\\N"; }
int main(void) {
  for (int s = 0; s < 64; s++) {
    /* the default: the most common (type, unknown-code text) over subsystems */
    static char types[4096][128], strs[4096][160];
    for (int u = 0; u < 4096; u++) {
      snprintf(types[u], 128, "%s", S(mach_error_type(E(s, u, 0))));
      snprintf(strs[u], 160, "%s", S(mach_error_string(E(s, u, 0x3fff))));
    }
    int best = 0, bestn = 0;
    for (int u = 0; u < 4096; u += 64) {
      int n = 0;
      for (int v = 0; v < 4096; v++) n += !strcmp(types[u], types[v]) && !strcmp(strs[u], strs[v]);
      if (n > bestn) { bestn = n; best = u; }
    }
    printf("D\t%d\t%s\t%s\n", s, types[best], strs[best]);
    for (int u = 0; u < 4096; u++) {
      if (!strcmp(types[u], types[best]) && !strcmp(strs[u], strs[best])) {
        /* still list it if any of its codes has its own text */
        int special = 0;
        for (int c = 0; c < 0x4000 && !special; c++) special = strcmp(S(mach_error_string(E(s, u, c))), strs[u]) != 0;
        if (!special) continue;
      }
      printf("S\t%d\t%d\t%s\t%s\n", s, u, types[u], strs[u]);
      for (int c = 0; c < 0x4000; c++) {
        const char *m = S(mach_error_string(E(s, u, c)));
        if (strcmp(m, strs[u])) printf("C\t%d\t%d\t%d\t%s\n", s, u, c, m);
      }
    }
  }
  for (int e = -399; e <= -100; e++) printf("N\t%d\t%s\t%s\n", e, S(mach_error_type(e)), S(mach_error_string(e)));
  return 0;
}
