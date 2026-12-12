/* Opt-in link-time tracing; not part of the normal build. See tls-key-trace.md. */
#include <errno.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdint.h>
#include <unistd.h>

static _Atomic unsigned long creates, deletes, failures, sequence;

int __real_pthread_key_create(pthread_key_t *, void (*)(void *));
int __real_pthread_key_delete(pthread_key_t);

static char *text(char *p, const char *s) {
    while (*s) *p++ = *s++;
    return p;
}

static char *number(char *p, uintptr_t n, unsigned base) {
    char reversed[3 * sizeof(uintptr_t) + 1];
    unsigned i = 0;
    do {
        reversed[i++] = "0123456789abcdef"[n % base];
        n /= base;
    } while (n);
    while (i) *p++ = reversed[--i];
    return p;
}

static void record(const char *op, int rc, uintptr_t key, uintptr_t pc) {
    int saved_errno = errno;
    char buf[256], *p = buf;
    unsigned long seq = atomic_fetch_add_explicit(&sequence, 1, memory_order_relaxed) + 1;
    p = text(p, "tls-key seq="); p = number(p, seq, 10);
    p = text(p, " op="); p = text(p, op);
    p = text(p, " rc="); p = number(p, (unsigned)rc, 10);
    p = text(p, " key=0x"); p = number(p, key, 16);
    p = text(p, " pc=0x"); p = number(p, pc, 16);
    p = text(p, " creates="); p = number(p, atomic_load_explicit(&creates, memory_order_relaxed), 10);
    p = text(p, " deletes="); p = number(p, atomic_load_explicit(&deletes, memory_order_relaxed), 10);
    p = text(p, " failures="); p = number(p, atomic_load_explicit(&failures, memory_order_relaxed), 10);
    *p++ = '\n';
    (void)write(STDERR_FILENO, buf, (size_t)(p - buf));
    errno = saved_errno;
}

__attribute__((noinline, visibility("hidden")))
int __wrap_pthread_key_create(pthread_key_t *key, void (*destructor)(void *)) {
    uintptr_t pc = (uintptr_t)__builtin_extract_return_addr(__builtin_return_address(0));
    int rc = __real_pthread_key_create(key, destructor);
    if (rc == 0) atomic_fetch_add_explicit(&creates, 1, memory_order_relaxed);
    else atomic_fetch_add_explicit(&failures, 1, memory_order_relaxed);
    record("create", rc, rc == 0 ? (uintptr_t)*key : 0, pc);
    return rc;
}

__attribute__((noinline, visibility("hidden")))
int __wrap_pthread_key_delete(pthread_key_t key) {
    uintptr_t pc = (uintptr_t)__builtin_extract_return_addr(__builtin_return_address(0));
    int rc = __real_pthread_key_delete(key);
    if (rc == 0) atomic_fetch_add_explicit(&deletes, 1, memory_order_relaxed);
    else atomic_fetch_add_explicit(&failures, 1, memory_order_relaxed);
    record("delete", rc, (uintptr_t)key, pc);
    return rc;
}
