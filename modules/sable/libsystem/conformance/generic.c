/* Generic differential profiles for every export of libsystem_kernel,
 * libsystem_platform and libsystem_pthread. Built with the iphonesimulator
 * SDK and run in the Simulator twice: once with Apple's libraries, once with
 * Sable's (SIMCTL_CHILD_DYLD_LIBRARY_PATH). scripts/libsystem-conformance.py
 * compares the two outputs.
 *
 *   generic EXPORTS PROFILES [--shard=I/N] [NAME...]
 *
 * EXPORTS is apple-exports.txt ("LIB _symbol" lines). PROFILES lists symbols
 * never called ("skip _name reason") because they act outside the test
 * process. For each other symbol it looks the name up in that library's own
 * image and reports whether it is code or data. Data: its first 8 bytes.
 * Code: it is called in a forked child under four argument profiles, with
 * 16 integer arguments (8 in registers, 8 on the stack, where Darwin passes
 * variadic arguments):
 *
 *   zero  every argument 0
 *   ones  every argument -1
 *   buf   every argument a pointer to its own zeroed 4 KiB buffer
 *   self  argument 0 the caller's own port or thread (mach_task_self,
 *         mach_thread_self, mach_host_self, pthread_self, chosen by the
 *         name), the rest buffers
 *
 * and prints one line per call:
 *
 *   LIB NAME PROFILE ret=X errno=N bufs=H   (returned)
 *   LIB NAME PROFILE exit=N | signal=N | timeout
 *
 * where bufs hashes the 16 buffers after the call (what the callee wrote).
 * A grandchild (fork-like calls) exits at once. The child's stdio is
 * /dev/null so the callee's own output does not mix with the records. */
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <mach-o/dyld.h>
#include <mach-o/loader.h>
#include <mach/mach.h>
#include <pthread.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#define NARGS 16
#define BUFSZ 4096
#define RECORD_FD 200
#define TIMEOUT_MS 1500

typedef long (*fn16)(long, long, long, long, long, long, long, long, long, long, long, long, long, long,
                     long, long);

static unsigned char *bufs; /* NARGS buffers, mapped at the same place in every run */

static const char *libpath(const char *lib) {
  if (!strcmp(lib, "kernel")) return "/usr/lib/system/libsystem_kernel.dylib";
  if (!strcmp(lib, "platform")) return "/usr/lib/system/libsystem_platform.dylib";
  return "/usr/lib/system/libsystem_pthread.dylib";
}

/* Is addr in the image's __TEXT segment? */
static int is_code(const void *addr) {
  Dl_info di;
  if (!dladdr(addr, &di) || !di.dli_fbase) return -1;
  const struct mach_header_64 *mh = di.dli_fbase;
  const struct load_command *lc = (const void *)(mh + 1);
  uintptr_t text_vm = 0;
  for (uint32_t i = 0; i < mh->ncmds; i++, lc = (const void *)((const char *)lc + lc->cmdsize)) {
    if (lc->cmd != LC_SEGMENT_64) continue;
    const struct segment_command_64 *sc = (const void *)lc;
    if (!strcmp(sc->segname, "__TEXT")) text_vm = sc->vmaddr;
  }
  lc = (const void *)(mh + 1);
  for (uint32_t i = 0; i < mh->ncmds; i++, lc = (const void *)((const char *)lc + lc->cmdsize)) {
    if (lc->cmd != LC_SEGMENT_64) continue;
    const struct segment_command_64 *sc = (const void *)lc;
    uintptr_t start = (uintptr_t)mh + (sc->vmaddr - text_vm);
    if ((uintptr_t)addr >= start && (uintptr_t)addr < start + sc->vmsize) {
      if (!strcmp(sc->segname, "__TEXT")) {
        /* data in __TEXT,__const is still data: look at the section */
        const struct section_64 *s = (const void *)(sc + 1);
        for (uint32_t k = 0; k < sc->nsects; k++, s++) {
          uintptr_t ss = (uintptr_t)mh + (s->addr - text_vm);
          if ((uintptr_t)addr >= ss && (uintptr_t)addr < ss + s->size)
            return (s->flags & (S_ATTR_PURE_INSTRUCTIONS | S_ATTR_SOME_INSTRUCTIONS)) ? 1 : 0;
        }
        return 1;
      }
      return 0;
    }
  }
  return -1;
}

static uint64_t fnv(const unsigned char *p, size_t n) {
  uint64_t h = 0xcbf29ce484222325ull;
  for (size_t i = 0; i < n; i++) h = (h ^ p[i]) * 0x100000001b3ull;
  return h;
}

static long self_arg(const char *name) {
  const char *n = name + 1;
  if (!strncmp(n, "thread_", 7) || !strncmp(n, "act_", 4)) return mach_thread_self();
  if (!strncmp(n, "host_", 5) || !strncmp(n, "mach_host_", 10) || !strncmp(n, "processor_", 10) ||
      !strncmp(n, "clock_", 6))
    return mach_host_self();
  if (!strncmp(n, "pthread_", 8) || !strncmp(n, "_pthread_", 9)) return (long)pthread_self();
  return mach_task_self();
}

struct record { long ret; int err; uint64_t hash; };

static void child(fn16 f, const char *name, int profile, pid_t me) {
  long a[NARGS];
  memset(bufs, 0, NARGS * BUFSZ);
  for (int i = 0; i < NARGS; i++) {
    switch (profile) {
    case 0: a[i] = 0; break;
    case 1: a[i] = -1; break;
    default: a[i] = (long)(bufs + i * BUFSZ); break;
    }
  }
  if (profile == 3) a[0] = self_arg(name);
  int null = open("/dev/null", O_RDWR);
  dup2(null, 0);
  dup2(null, 1);
  dup2(null, 2);
  if (null > 2) close(null);
  alarm(0);
  errno = 0;
  long r = f(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9], a[10], a[11], a[12], a[13], a[14], a[15]);
  int e = errno;
  if (getpid() != me) _exit(0); /* a fork-like call's other process */
  struct record rec = {r, e, fnv(bufs, NARGS * BUFSZ)};
  write(RECORD_FD, &rec, sizeof rec);
  _exit(0);
}

static const char *PROFILES[] = {"zero", "ones", "buf", "self"};

static void run(const char *lib, const char *name, fn16 f, int profile) {
  int p[2];
  if (pipe(p)) { perror("pipe"); exit(1); }
  pid_t pid = fork();
  if (pid == 0) {
    close(p[0]);
    if (p[1] != RECORD_FD) { dup2(p[1], RECORD_FD); close(p[1]); }
    child(f, name, profile, getpid());
  }
  close(p[1]);
  fcntl(p[0], F_SETFL, O_NONBLOCK);
  struct record rec;
  size_t got = 0;
  int status = 0, done = 0;
  for (int ms = 0; ms < TIMEOUT_MS && !done; ms++) {
    ssize_t n = read(p[0], (char *)&rec + got, sizeof rec - got);
    if (n > 0) got += n;
    if (waitpid(pid, &status, WNOHANG) == pid) done = 1;
    else usleep(1000);
  }
  if (!done) {
    kill(pid, SIGKILL);
    waitpid(pid, &status, 0);
  }
  for (;;) {
    ssize_t n = read(p[0], (char *)&rec + got, sizeof rec - got);
    if (n <= 0) break;
    got += n;
  }
  close(p[0]);
  printf("%s %s %s ", lib, name, PROFILES[profile]);
  if (got == sizeof rec)
    printf("ret=%lx errno=%d bufs=%016llx\n", rec.ret, rec.err, (unsigned long long)rec.hash);
  else if (!done)
    printf("timeout\n");
  else if (WIFSIGNALED(status))
    printf("signal=%d\n", WTERMSIG(status));
  else
    printf("exit=%d\n", WEXITSTATUS(status));
  fflush(stdout);
}

static int skipped(char **skip, int nskip, const char *name) {
  for (int i = 0; i < nskip; i++)
    if (!strcmp(skip[i], name)) return 1;
  return 0;
}

int main(int argc, char **argv) {
  if (argc < 3) {
    fprintf(stderr, "usage: generic EXPORTS PROFILES [NAME...]\n");
    return 2;
  }
  setvbuf(stdout, NULL, _IOLBF, 0);
  bufs = mmap((void *)0x300000000ull, NARGS * BUFSZ, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE | MAP_FIXED, -1, 0);
  if (bufs == MAP_FAILED) { perror("mmap"); return 1; }
  static char *skip[4096];
  int nskip = 0;
  char line[512];
  FILE *pf = fopen(argv[2], "r");
  if (!pf) { perror(argv[2]); return 1; }
  while (fgets(line, sizeof line, pf)) {
    char w[64], n[256];
    if (sscanf(line, "%63s %255s", w, n) == 2 && !strcmp(w, "skip")) skip[nskip++] = strdup(n);
  }
  fclose(pf);
  /* read the whole list first: children share the file's offset */
  FILE *ef = fopen(argv[1], "r");
  if (!ef) { perror(argv[1]); return 1; }
  static char *lines[8192];
  int nlines = 0;
  while (nlines < 8192 && fgets(line, sizeof line, ef)) lines[nlines++] = strdup(line);
  fclose(ef);
  int shard = 0, nshards = 1;
  if (argc > 3 && sscanf(argv[3], "--shard=%d/%d", &shard, &nshards) == 2) {
    argv++;
    argc--;
  }
  for (int li = 0; li < nlines; li++) {
    if (li % nshards != shard) continue;
    strcpy(line, lines[li]);
    char lib[32], name[256];
    if (line[0] == '#' || sscanf(line, "%31s %255s", lib, name) != 2) continue;
    if (argc > 3) {
      int want = 0;
      for (int i = 3; i < argc; i++) want |= !strcmp(argv[i], name);
      if (!want) continue;
    }
    void *h = dlopen(libpath(lib), RTLD_NOLOAD | RTLD_LAZY);
    void *sym = h ? dlsym(h, name + 1) : NULL;
    if (!sym) {
      printf("%s %s missing\n", lib, name);
      continue;
    }
    int code = is_code(sym);
    if (code == 0) {
      unsigned char v[8];
      memcpy(v, sym, 8);
      printf("%s %s data=%016llx\n", lib, name, (unsigned long long)*(uint64_t *)v);
      continue;
    }
    if (skipped(skip, nskip, name)) {
      printf("%s %s skip\n", lib, name);
      continue;
    }
    for (int p = 0; p < 4; p++) run(lib, name, (fn16)sym, p);
  }
  return 0;
}
