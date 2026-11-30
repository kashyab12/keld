// Sandbox microbenchmark for Sable-like workloads (docs/sandboxing.md, W1).
// Build: gcc -O2 -pthread -o sbench sbench.c   Run: ./sbench [ITERATIONS]
// Prints one "name value" line per measurement. Linux only.
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <pthread.h>
#include <signal.h>
#include <stdatomic.h>
#include <sys/mman.h>
#include <sys/syscall.h>
#include <sys/prctl.h>
#include <linux/futex.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <stddef.h>
#include <fcntl.h>
#include <sys/wait.h>
static double now(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec*1e9+t.tv_nsec;}
static long fut(atomic_int*a,int op,int v){return syscall(SYS_futex,a,op,v,NULL,NULL,0);}
static atomic_int turn; static int N;
static void* pong(void*x){for(int i=0;i<N;i++){while(atomic_load(&turn)!=1)fut(&turn,FUTEX_WAIT_PRIVATE,0);atomic_store(&turn,0);fut(&turn,FUTEX_WAKE_PRIVATE,1);}return 0;}
static void* nop(void*x){return 0;}
static volatile long traps;
static void onsys(int s, siginfo_t*si, void*uc){traps++;}
int main(int argc,char**argv){
  int n=argc>1?atoi(argv[1]):200000; double t;
  t=now(); for(int i=0;i<n;i++) syscall(SYS_getppid); printf("syscall_getppid_ns %.0f\n",(now()-t)/n);
  N=n/4; pthread_t th; pthread_create(&th,0,pong,0); t=now();
  for(int i=0;i<N;i++){atomic_store(&turn,1);fut(&turn,FUTEX_WAKE_PRIVATE,1);while(atomic_load(&turn)!=0)fut(&turn,FUTEX_WAIT_PRIVATE,1);}
  pthread_join(th,0); printf("futex_pingpong_roundtrip_ns %.0f\n",(now()-t)/N);
  int m=n/100; t=now(); for(int i=0;i<m;i++){pthread_create(&th,0,nop,0);pthread_join(th,0);} printf("thread_create_join_us %.1f\n",(now()-t)/m/1e3);
  int pages=16384; t=now(); char*p=mmap(0,pages*4096L,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0); for(long i=0;i<pages;i++)p[i*4096]=1; munmap(p,pages*4096L); printf("anon_page_fault_ns %.0f\n",(now()-t)/pages);
  int fd=open(argv[0],O_RDONLY); char buf[4096]; t=now(); for(int i=0;i<n/4;i++) pread(fd,buf,4096,0); printf("pread_4k_ns %.0f\n",(now()-t)/(n/4)); close(fd);
  t=now(); for(int i=0;i<m;i++){pid_t c=fork(); if(!c)_exit(0); int st; waitpid(c,&st,0);} printf("fork_exit_wait_us %.1f\n",(now()-t)/m/1e3);
  // seccomp: trap syscall 'getpgid' (like Sable traps guest svc) -> SIGSYS
  struct sigaction sa={0}; sa.sa_sigaction=onsys; sa.sa_flags=SA_SIGINFO; sigaction(SIGSYS,&sa,0);
  struct sock_filter f[]={BPF_STMT(BPF_LD|BPF_W|BPF_ABS,offsetof(struct seccomp_data,nr)),BPF_JUMP(BPF_JMP|BPF_JEQ|BPF_K,SYS_getpgid,0,1),BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_TRAP),BPF_STMT(BPF_RET|BPF_K,SECCOMP_RET_ALLOW)};
  struct sock_fprog pr={4,f}; prctl(PR_SET_NO_NEW_PRIVS,1,0,0,0);
  if(prctl(PR_SET_SECCOMP,SECCOMP_MODE_FILTER,&pr)){perror("seccomp");return 1;}
  t=now(); for(int i=0;i<n;i++) syscall(SYS_getpgid,0); printf("seccomp_trap_sigsys_roundtrip_ns %.0f (traps=%ld)\n",(now()-t)/n,traps);
  t=now(); for(int i=0;i<n;i++) syscall(SYS_getppid); printf("syscall_getppid_under_filter_ns %.0f\n",(now()-t)/n);
  return 0;}
