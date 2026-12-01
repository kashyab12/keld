/* libsystem_pthread internals (this library's own layouts, except where
 * marked as fixed by the ABI). */
#ifndef SABLE_PTHREAD_INTERNAL_H
#define SABLE_PTHREAD_INTERNAL_H
#include "sable_libsystem.h"

#define PTHREAD_TSD_OFFSET 0xe0 /* fixed: Sable's loader and kernel use it */
#define PTHREAD_KEYS_MAX 768
#define PTHREAD_DYNAMIC_KEY_FIRST 256
#define DEFAULT_STACK_SIZE (512ul * 1024)
#define PTHREAD_T_OFFSET (12ul * 1024) /* between the stack and the pthread, as the kernel lays out workqueue threads */

/* signatures of the public opaque types (pthread/pthread_impl.h) */
/* pthread_s.cancel bits */
#define CANCEL_DISABLE 1
#define CANCEL_ASYNC 2
#define CANCELED 4

#define PTHREAD_SIG 0x54485244L /* 'THRD' */
#define PTHREAD_ATTR_SIG 0x54484441L
#define PTHREAD_MUTEX_SIG 0x4D555458L
#define PTHREAD_MUTEX_SIG_init 0x32AAABA7L
#define PTHREAD_ERRORCHECK_MUTEX_SIG_init 0x32AAABA1L
#define PTHREAD_RECURSIVE_MUTEX_SIG_init 0x32AAABA2L
#define PTHREAD_FIRSTFIT_MUTEX_SIG_init 0x32AAABA3L
#define PTHREAD_MUTEXATTR_SIG 0x4D545841L
#define PTHREAD_COND_SIG 0x434F4E44L
#define PTHREAD_COND_SIG_init 0x3CB0B1BBL
#define PTHREAD_CONDATTR_SIG 0x434E4441L
#define PTHREAD_RWLOCK_SIG 0x52574C4BL
#define PTHREAD_RWLOCK_SIG_init 0x2DA8B3B4L
#define PTHREAD_RWLOCKATTR_SIG 0x52574C41L
#define PTHREAD_ONCE_SIG 0x4F4E4345L
#define PTHREAD_ONCE_SIG_init 0x30B1BCBAL

/* pthread_priority_t (pthread/qos_private.h) */
#define PP_QOS_SHIFT 8
#define PP_QOS_MASK 0x003fff00u
#define PP_PRIORITY_MASK 0x000000ffu
#define PP_FLAGS_MASK 0xff000000u
#define PP_OVERCOMMIT 0x80000000u
#define PP_SCHED_PRI 0x20000000u
#define PP_COOPERATIVE 0x08000000u
#define PP_EVENT_MANAGER 0x02000000u
#define PP_NEEDS_UNBIND 0x01000000u

enum { F_MAIN = 1, F_DETACHED = 2, F_WQ = 4, F_EXITING = 8, F_JOINING = 16 };

struct pthread_s {
  long sig;                     /* 0x00 */
  void *cleanup_stack;          /* 0x08: fixed by pthread_cleanup_push */
  struct pthread_s *next;       /* 0x10 */
  mach_port_t kport;            /* 0x18 */
  uint32_t flags;               /* 0x1c */
  void *(*fun)(void *);         /* 0x20 */
  void *arg;                    /* 0x28 */
  void *exit_value;             /* 0x30 */
  uintptr_t stack_top;          /* 0x38 */
  uintptr_t stack_bottom;       /* 0x40 */
  uint64_t freeaddr;            /* 0x48 */
  uint64_t freesize;            /* 0x50 */
  uint64_t thread_id;           /* 0x58 */
  volatile uint32_t state;      /* 0x60: 1 once exited */
  mach_port_t joinsem;          /* 0x64 */
  int err_no;                   /* 0x68 */
  volatile uint32_t cancel;     /* 0x6c */
  uint64_t guardsize;           /* 0x70 */
  int policy, priority;         /* 0x78 */
  char name[64];                /* 0x80 */
  uint64_t reserved[4];         /* 0xc0 */
  void *tsd[PTHREAD_KEYS_MAX];  /* 0xe0: fixed */
};
typedef struct pthread_s *pthread_t;

typedef struct { long sig; char opaque[56]; } pthread_attr_t;
struct pthread_attr_impl {
  long sig;
  uint16_t workloop_flags; /* scheduler attributes explicitly set by the caller */
  uint16_t detached;  /* 1 when PTHREAD_CREATE_DETACHED (2) */
  uint32_t inherit;   /* PTHREAD_INHERIT_SCHED 1, PTHREAD_EXPLICIT_SCHED 2 */
  uint32_t policy;
  int priority;
  size_t stacksize;
  void *stackaddr;
  size_t guardsize;
  uint32_t qos;       /* pthread_priority_t, 0 when unset */
  uint32_t cpupercent;
  uint32_t refill_ms;
  mach_port_t workinterval;
};
_Static_assert(sizeof(struct pthread_attr_impl) <= 64, "pthread_attr_t size");

struct pthread_globals {
  uint32_t lock; /* os_unfair_lock */
  pthread_t threads, main;
  int count;
  bool is_threaded;
  uint32_t features;
  uint32_t main_pp;
  uint32_t mutex_policy;
  uint64_t ptr_munge;
};
extern struct pthread_globals G;

pthread_t pthread_self(void);
void list_lock(void);
void list_unlock(void);
bool pthread_valid(pthread_t t);
void thread_tsd_init(pthread_t t);
NORETURN void pthread_crash(const char *msg);
uint32_t pp_make(int qos, int relpri, uint32_t flags);
int pp_qos(uint32_t pp);
int pp_relpri(uint32_t pp);
int qos_from_class(unsigned cls);
unsigned class_from_qos(int qos);
extern struct pthread_attr_impl default_attr;

#endif
