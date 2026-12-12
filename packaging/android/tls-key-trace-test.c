#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdio.h>

int main(void) {
    pthread_key_t key;
    errno = EDOM;
    assert(pthread_key_create(&key, NULL) == 0);
    assert(errno == EDOM);
    assert(pthread_key_delete(key) == 0);
    assert(errno == EDOM);
    /* An invalid key should fail without reading a nonexistent output key. */
    assert(pthread_key_delete((pthread_key_t)-1) != 0);
    pthread_key_t keys[4096];
    unsigned count = 0;
    int rc = 0;
    while (count < 4096 && (rc = pthread_key_create(&keys[count], NULL)) == 0)
        ++count;
    assert(count > 0 && count < 4096 && rc == EAGAIN);
    while (count) assert(pthread_key_delete(keys[--count]) == 0);
    puts("ok");
    return 0;
}
