/* libsystem_platform: _simple_* formatting (async-signal-safe printf for
 * libc, libmalloc and dyld-adjacent code) and simple ASL messages. */
#include "sable_libsystem.h"

void *memmove(void *, const void *, size_t);
size_t strlen(const char *);
kern_return_t mach_vm_allocate(mach_port_t, mach_vm_address_t *, mach_vm_size_t, int);
kern_return_t mach_vm_deallocate(mach_port_t, mach_vm_address_t, mach_vm_size_t);
extern mach_port_t mach_task_self_;

/* A growable string. With fd >= 0 and no heap buffer it is a stack buffer
 * flushed to fd when full. */
typedef struct sbuf {
  char *buf, *cur, *end;
  int fd;
  bool heap;
} sbuf;

static void flush(sbuf *b) {
  if (b->fd >= 0 && b->cur > b->buf) {
    sys3(SYS_write, b->fd, b->buf, b->cur - b->buf);
    b->cur = b->buf;
  }
}
static bool grow(sbuf *b) {
  if (!b->heap) {
    flush(b);
    return b->cur < b->end;
  }
  size_t used = (size_t)(b->cur - b->buf), size = (size_t)(b->end - b->buf);
  mach_vm_address_t p = 0;
  if (mach_vm_allocate(mach_task_self_, &p, size * 2, 1)) return false;
  memmove((void *)(uintptr_t)p, b->buf, used + 1);
  mach_vm_deallocate(mach_task_self_, (uintptr_t)b->buf, size);
  b->buf = (char *)(uintptr_t)p;
  b->cur = b->buf + used;
  b->end = b->buf + size * 2 - 1;
  return true;
}
static void put(sbuf *b, char c) {
  if (b->cur >= b->end && !grow(b)) return;
  *b->cur++ = c;
  if (b->heap) *b->cur = 0;
}
static void puts_n(sbuf *b, const char *s, size_t n) {
  for (size_t i = 0; i < n; i++) put(b, s[i]);
}
/* escaped: control characters as \ooo, backslash doubled */
static void put_esc(sbuf *b, char c, bool esc) {
  unsigned char u = (unsigned char)c;
  if (esc && (u < 0x20 || u == 0x7f || c == '\\') && c != '\n' && c != '\t') {
    put(b, '\\');
    if (c == '\\') {
      put(b, '\\');
      return;
    }
    put(b, (char)('0' + ((u >> 6) & 3)));
    put(b, (char)('0' + ((u >> 3) & 7)));
    put(b, (char)('0' + (u & 7)));
    return;
  }
  put(b, c);
}

static void vformat(sbuf *b, const char *fmt, va_list ap, bool esc) {
  for (const char *p = fmt; *p; p++) {
    if (*p != '%') {
      put(b, *p);
      continue;
    }
    p++;
    bool left = false, zero = false, alt = false;
    for (;; p++) {
      if (*p == '-') left = true;
      else if (*p == '0') zero = true;
      else if (*p == '#') alt = true;
      else if (*p == ' ' || *p == '+') continue;
      else break;
    }
    int width = 0, prec = -1;
    if (*p == '*') {
      width = va_arg(ap, int);
      p++;
    } else {
      while (*p >= '0' && *p <= '9') width = width * 10 + (*p++ - '0');
    }
    if (*p == '.') {
      p++;
      prec = 0;
      if (*p == '*') {
        prec = va_arg(ap, int);
        p++;
      } else {
        while (*p >= '0' && *p <= '9') prec = prec * 10 + (*p++ - '0');
      }
    }
    int lng = 0;
    for (;; p++) {
      if (*p == 'l') lng++;
      else if (*p == 'q' || *p == 'j' || *p == 'z' || *p == 't') lng = 2;
      else if (*p == 'h') continue;
      else break;
    }
    char tmp[32];
    const char *s = tmp;
    size_t n = 0;
    char c = *p;
    switch (c) {
    case 'c':
      tmp[0] = (char)va_arg(ap, int);
      n = 1;
      break;
    case 's':
      s = va_arg(ap, const char *);
      if (!s) s = "(null)";
      n = strlen(s);
      if (prec >= 0 && (size_t)prec < n) n = (size_t)prec;
      break;
    case 'd':
    case 'i':
    case 'u':
    case 'x':
    case 'X':
    case 'o':
    case 'p': {
      uint64_t v;
      bool neg = false;
      if (c == 'p') {
        v = (uint64_t)(uintptr_t)va_arg(ap, void *);
        alt = true;
        c = 'x';
      } else if (c == 'd' || c == 'i') {
        int64_t sv = lng ? va_arg(ap, long) : va_arg(ap, int);
        neg = sv < 0;
        v = neg ? (uint64_t)-sv : (uint64_t)sv;
      } else {
        v = lng ? va_arg(ap, unsigned long) : va_arg(ap, unsigned int);
      }
      unsigned base = (c == 'x' || c == 'X') ? 16 : (c == 'o') ? 8 : 10;
      const char *digits = c == 'X' ? "0123456789ABCDEF" : "0123456789abcdef";
      char *e = tmp + sizeof(tmp);
      char *q = e;
      do {
        *--q = digits[v % base];
        v /= base;
      } while (v);
      if (alt && base == 16) {
        *--q = 'x';
        *--q = '0';
      }
      if (neg) *--q = '-';
      s = q;
      n = (size_t)(e - q);
      break;
    }
    case '%':
      tmp[0] = '%';
      n = 1;
      break;
    case 0:
      return;
    default:
      tmp[0] = '%';
      tmp[1] = c;
      n = 2;
      break;
    }
    size_t pad = width > 0 && (size_t)width > n ? (size_t)width - n : 0;
    if (!left)
      for (size_t i = 0; i < pad; i++) put(b, zero && c != 's' ? '0' : ' ');
    for (size_t i = 0; i < n; i++) put_esc(b, s[i], esc && c == 's');
    if (left)
      for (size_t i = 0; i < pad; i++) put(b, ' ');
  }
}

/* _SIMPLE_STRING: a heap sbuf */
EXPORT sbuf *_simple_salloc(void) {
  mach_vm_address_t p = 0;
  if (mach_vm_allocate(mach_task_self_, &p, PAGE16K, 1)) return NULL;
  sbuf *b = (sbuf *)(uintptr_t)p;
  b->buf = (char *)(b + 1);
  b->cur = b->buf;
  b->end = (char *)(uintptr_t)p + PAGE16K - 1;
  b->fd = -1;
  b->heap = false; /* the first page holds the header: grow by copying out */
  *b->cur = 0;
  /* use a separate heap buffer so growth can reallocate it */
  mach_vm_address_t d = 0;
  if (mach_vm_allocate(mach_task_self_, &d, PAGE16K, 1)) return b;
  b->buf = b->cur = (char *)(uintptr_t)d;
  b->end = b->buf + PAGE16K - 1;
  b->heap = true;
  *b->cur = 0;
  return b;
}
EXPORT void _simple_sfree(sbuf *b) {
  if (!b) return;
  if (b->heap) mach_vm_deallocate(mach_task_self_, (uintptr_t)b->buf, (size_t)(b->end - b->buf) + 1);
  mach_vm_deallocate(mach_task_self_, (uintptr_t)b, PAGE16K);
}
EXPORT char *_simple_string(sbuf *b) {
  if (b->heap) *b->cur = 0;
  return b->buf;
}
EXPORT void _simple_sresize(sbuf *b) {
  b->cur = b->buf + strlen(b->buf);
}
EXPORT int _simple_sappend(sbuf *b, const char *s) {
  puts_n(b, s, strlen(s));
  return 0;
}
EXPORT int _simple_esappend(sbuf *b, const char *s) {
  for (; *s; s++) put_esc(b, *s, true);
  return 0;
}
EXPORT int _simple_vsprintf(sbuf *b, const char *fmt, va_list ap) {
  vformat(b, fmt, ap, false);
  return 0;
}
EXPORT int _simple_sprintf(sbuf *b, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  vformat(b, fmt, ap, false);
  va_end(ap);
  return 0;
}
EXPORT int _simple_vesprintf(sbuf *b, sbuf *esc_unused, const char *fmt, va_list ap) {
  (void)esc_unused;
  vformat(b, fmt, ap, true);
  return 0;
}
EXPORT int _simple_esprintf(sbuf *b, sbuf *esc_unused, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  vformat(b, fmt, ap, true);
  va_end(ap);
  (void)esc_unused;
  return 0;
}
EXPORT void _simple_vdprintf(int fd, const char *fmt, va_list ap) {
  char stack[256];
  sbuf b = {stack, stack, stack + sizeof(stack), fd, false};
  vformat(&b, fmt, ap, false);
  flush(&b);
}
EXPORT void _simple_dprintf(int fd, const char *fmt, ...) {
  va_list ap;
  va_start(ap, fmt);
  _simple_vdprintf(fd, fmt, ap);
  va_end(ap);
}
EXPORT void _simple_put(sbuf *b, int fd) {
  char *s = _simple_string(b);
  sys3(SYS_write, fd, s, strlen(s));
}
EXPORT void _simple_putline(sbuf *b, int fd) {
  char *s = _simple_string(b);
  size_t n = strlen(s);
  char nl = '\n';
  sys3(SYS_write, fd, s, n);
  sys3(SYS_write, fd, &nl, 1);
}

EXPORT const char *_simple_getenv(const char *envp[], const char *var) {
  if (!envp) return NULL;
  size_t n = strlen(var);
  for (const char **e = envp; *e; e++) {
    const char *s = *e;
    size_t i = 0;
    while (i < n && s[i] == var[i]) i++;
    if (i == n && s[n] == '=') return s + n + 1;
  }
  return NULL;
}

/* Simple ASL messages: "[Key Value]" pairs sent to syslogd's socket. When
 * there is no syslogd (as under Sable) sending fails silently. */
EXPORT sbuf *_simple_asl_msg_new(void) { return _simple_salloc(); }
EXPORT void _simple_asl_msg_set(sbuf *b, const char *key, const char *val) {
  if (!b || !key) return;
  put(b, ' ');
  put(b, '[');
  _simple_esappend(b, key);
  if (val) {
    put(b, ' ');
    _simple_esappend(b, val);
  }
  put(b, ']');
}
struct sockaddr_un { uint8_t len, family; char path[104]; };
EXPORT void _simple_asl_send(sbuf *b) {
  if (!b) return;
  struct sys_ret s = sys3(97 /* socket */, 1 /* AF_UNIX */, 2 /* SOCK_DGRAM */, 0);
  if (s.err) return;
  struct sockaddr_un a;
  sable_bzero(&a, sizeof(a));
  const char path[] = "/var/run/syslog";
  sable_copy(a.path, path, sizeof(path));
  a.len = sizeof(a);
  a.family = 1;
  char *msg = _simple_string(b);
  struct sys_ret c = sys3(98 /* connect */, s.v, &a, sizeof(a));
  if (!c.err) sys6(133 /* sendto */, s.v, (long)msg, (long)strlen(msg), 0, 0, 0);
  sys1(SYS_close, s.v);
}
EXPORT void _simple_asl_log_prog(int level, const char *facility, const char *message, const char *prog) {
  sbuf *b = _simple_asl_msg_new();
  if (!b) return;
  char lv[2] = {(char)('0' + (level & 7)), 0};
  _simple_asl_msg_set(b, "Sender", prog ? prog : "unknown");
  _simple_asl_msg_set(b, "Level", lv);
  _simple_asl_msg_set(b, "Facility", facility ? facility : "user");
  _simple_asl_msg_set(b, "Message", message);
  _simple_asl_send(b);
  _simple_sfree(b);
}
EXPORT void _simple_asl_log(int level, const char *facility, const char *message) {
  _simple_asl_log_prog(level, facility, message, NULL);
}
EXPORT const char *_simple_asl_get_prog(void) { return NULL; }
EXPORT void _simple_asl_set_prog(const char *prog) { (void)prog; }

/* os_log's simple path sends to logd, which Sable does not run: the
 * message is formatted and dropped, as when logd is unreachable. */
EXPORT void _os_log_simple(uint8_t type, const char *subsystem, ...) {
  (void)type; (void)subsystem;
}
EXPORT void _os_log_simple_shim(uint8_t type, const char *subsystem, const char *message) {
  (void)type; (void)subsystem; (void)message;
}
