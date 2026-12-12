// macos-wakeup-sampler: non-privileged macOS rusage sampler.
//
// Reads one same-user PID via proc_pid_rusage(RUSAGE_INFO_V4) and emits
// cumulative native counters as CSV snapshots: row 0 is emitted
// immediately, then one row per INTERVAL_MS until COUNT rows. Because the
// counters are cumulative, a window rate is the endpoint difference, e.g.
// (row19.interrupt_wkups - row2.interrupt_wkups) /
// (row19.t_ns - row2.t_ns); likewise rows 39-26 and 44-0. t_ns is
// CLOCK_MONOTONIC. user_ns/system_ns are the raw native cpu-time values,
// not a latency oracle. PID reuse is detected by comparing
// ri_proc_start_abstime on every read; any read failure, reuse, or
// decreasing interrupt counter exits 1 with no row for that read.
//
// Usage:
//   xcrun clang -O2 -Wall -Wextra -Werror -o /tmp/macos-wakeup-sampler \
//     scripts/macos-wakeup-sampler.c
//   /tmp/macos-wakeup-sampler <pid> <interval_ms> <count>
//
// Output columns:
//   t_ns,pid,user_ns,system_ns,pkg_idle_wkups,interrupt_wkups,pageins,
//   phys_footprint
// Arguments must be positive integers no greater than INT_MAX (interval_ms
// is milliseconds). Exit 2 on bad arguments, 1 on read/reuse failure.
#include <errno.h>
#include <inttypes.h>
#include <libproc.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <time.h>
#include <unistd.h>

static int now_ns(uint64_t *out) {
  struct timespec ts;
  if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
    return -1;
  }
  *out = (uint64_t)ts.tv_sec * 1000000000ull + (uint64_t)ts.tv_nsec;
  return 0;
}

static int parse_positive_int(const char *text, const char *name,
                              long *out) {
  char *end = NULL;
  errno = 0;
  long value = strtol(text, &end, 10);
  if (errno != 0 || end == text || *end != '\0' || value <= 0 ||
      value > INT_MAX) {
    fprintf(stderr, "error: %s must be a positive integer <= %d\n", name,
            INT_MAX);
    return -1;
  }
  *out = value;
  return 0;
}

int main(int argc, char **argv) {
  if (argc != 4) {
    fprintf(stderr, "usage: %s PID INTERVAL_MS COUNT\n", argv[0]);
    return 2;
  }
  long pid_value = 0;
  long interval_ms = 0;
  long count = 0;
  if (parse_positive_int(argv[1], "PID", &pid_value) != 0 ||
      parse_positive_int(argv[2], "INTERVAL_MS", &interval_ms) != 0 ||
      parse_positive_int(argv[3], "COUNT", &count) != 0) {
    fprintf(stderr, "usage: %s PID INTERVAL_MS COUNT\n", argv[0]);
    return 2;
  }
  const pid_t pid = (pid_t)pid_value;

  printf("t_ns,pid,user_ns,system_ns,pkg_idle_wkups,interrupt_wkups,"
         "pageins,phys_footprint\n");
  uint64_t start_abstime = 0;
  uint64_t prev_interrupt = 0;
  for (long i = 0; i < count; i++) {
    uint64_t t_ns = 0;
    if (now_ns(&t_ns) != 0) {
      fprintf(stderr, "error: clock_gettime(CLOCK_MONOTONIC) failed: %s\n",
              strerror(errno));
      return 1;
    }
    struct rusage_info_v4 ri;
    memset(&ri, 0, sizeof(ri));
    if (proc_pid_rusage(pid, RUSAGE_INFO_V4, (rusage_info_t *)&ri) != 0) {
      fprintf(stderr, "error: proc_pid_rusage(pid=%d) failed: %s\n", (int)pid,
              strerror(errno));
      return 1;
    }
    if (i == 0) {
      start_abstime = ri.ri_proc_start_abstime;
    } else if (ri.ri_proc_start_abstime != start_abstime) {
      fprintf(stderr,
              "error: pid %d reused (ri_proc_start_abstime %" PRIu64
              " -> %" PRIu64 ")\n",
              (int)pid, start_abstime, ri.ri_proc_start_abstime);
      return 1;
    }
    if (i > 0 && ri.ri_interrupt_wkups < prev_interrupt) {
      fprintf(stderr,
              "error: interrupt wakeup counter decreased for pid %d "
              "(%" PRIu64 " -> %" PRIu64 ")\n",
              (int)pid, prev_interrupt, ri.ri_interrupt_wkups);
      return 1;
    }
    printf("%" PRIu64 ",%d,%" PRIu64 ",%" PRIu64 ",%" PRIu64 ",%" PRIu64
           ",%" PRIu64 ",%" PRIu64 "\n",
           t_ns, (int)pid, ri.ri_user_time, ri.ri_system_time,
           ri.ri_pkg_idle_wkups, ri.ri_interrupt_wkups, ri.ri_pageins,
           ri.ri_phys_footprint);
    fflush(stdout);
    prev_interrupt = ri.ri_interrupt_wkups;
    if (i + 1 < count) {
      struct timespec req = {interval_ms / 1000,
                             (interval_ms % 1000) * 1000000L};
      nanosleep(&req, NULL);
    }
  }
  return 0;
}
