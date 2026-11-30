/* libsystem_platform: initialization, sigaction, security configuration. */
#include "sable_libsystem.h"

EXPORT void __libplatform_init(void *future, const char *envp[], const char *apple[], const void *vars) {
  (void)future; (void)envp; (void)apple; (void)vars;
}

/* sigaction(2) with this library's trampoline */
struct sigaction_user { void *handler; uint32_t mask; int flags; };
struct sigaction_kernel { void *handler; void *tramp; uint32_t mask; int flags; };
void _sigtramp(void);

EXPORT int __platform_sigaction(int sig, const struct sigaction_user *act, struct sigaction_user *oact) {
  if (sig <= 0 || sig >= 32 || sig == 9 /* SIGKILL */ || sig == 17 /* SIGSTOP */) {
    errno = EINVAL;
    return -1;
  }
  struct sigaction_kernel k, *kp = NULL;
  if (act) {
    k.handler = act->handler;
    k.tramp = (void *)_sigtramp;
    k.mask = act->mask;
    k.flags = act->flags;
    kp = &k;
  }
  struct sys_ret r = sys3(SYS_sigaction, sig, kp, oact);
  if (r.err) {
    errno = r.err;
    return -1;
  }
  return 0;
}

/* process security configuration (none under Sable) */
EXPORT uint64_t os_security_config_get(void) { return 0; }

int proc_pidinfo(int, int, uint64_t, void *, int);
EXPORT int os_security_config_get_for_proc(pid_t pid, uint64_t *config) {
  uint32_t info[34]; /* struct proc_bsdinfo */
  if (proc_pidinfo(pid, 3 /* PROC_PIDTBSDINFO */, 0, info, sizeof(info)) != (int)sizeof(info)) return -1;
  uint32_t flags = info[0]; /* pbi_flags */
  *config = 0x100 | ((flags >> 28) & 3) | ((flags >> 24) & 4);
  return 0;
}
kern_return_t task_info(mach_port_t, int, int *, mach_msg_type_number_t *);
EXPORT int os_security_config_get_for_task(mach_port_t task, uint64_t *config) {
  int info[1] = {0};
  mach_msg_type_number_t count = 1;
  kern_return_t kr = task_info(task, 32 /* TASK_SECURITY_CONFIG_INFO */, info, &count);
  *config = kr ? 0 : ((uint32_t)info[0] & 0x147);
  return kr ? -1 : 0;
}

/* script configuration storage (zero: no configuration) */
EXPORT __attribute__((aligned(16384))) uint8_t os_script_config_storage[16384];
