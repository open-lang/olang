/* malloc and its family for a boxed binary, handed to the jemalloc in the
 * runtime archive (allocator.rs). These are definitions, and not --defsym
 * names for jemalloc's functions: GNU ld leaves a --defsym name out of the
 * table other libraries look it up in, so libc and plugins would go on using
 * the system's malloc and free each other's memory.
 *
 * A sanitizer brings a malloc of its own, which must stay: under one, this
 * file is empty and jemalloc is not linked. */
#if defined(__SANITIZE_ADDRESS__) || defined(__SANITIZE_THREAD__) || defined(__SANITIZE_HWADDRESS__)
#define OL_SANITIZED 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer) || __has_feature(thread_sanitizer) || __has_feature(memory_sanitizer) \
    || __has_feature(hwaddress_sanitizer) || __has_feature(leak_sanitizer)
#define OL_SANITIZED 1
#endif
#endif

#ifndef OL_SANITIZED
#include <stddef.h>

#define OL_HAND_OVER(result, name, parameters, arguments) \
    extern result _rjem_##name parameters;                \
    __attribute__((visibility("default"))) result name parameters { return _rjem_##name arguments; }
#define OL_HAND_OVER_VOID(name, parameters, arguments) \
    extern void _rjem_##name parameters;               \
    __attribute__((visibility("default"))) void name parameters { _rjem_##name arguments; }

OL_HAND_OVER(void *, malloc, (size_t size), (size))
OL_HAND_OVER(void *, calloc, (size_t count, size_t size), (count, size))
OL_HAND_OVER(void *, realloc, (void *block, size_t size), (block, size))
OL_HAND_OVER_VOID(free, (void *block), (block))
OL_HAND_OVER_VOID(free_sized, (void *block, size_t size), (block, size))
OL_HAND_OVER_VOID(free_aligned_sized, (void *block, size_t alignment, size_t size), (block, alignment, size))
OL_HAND_OVER(int, posix_memalign, (void **block, size_t alignment, size_t size), (block, alignment, size))
OL_HAND_OVER(void *, aligned_alloc, (size_t alignment, size_t size), (alignment, size))
OL_HAND_OVER(void *, memalign, (size_t alignment, size_t size), (alignment, size))
OL_HAND_OVER(void *, valloc, (size_t size), (size))
OL_HAND_OVER(void *, pvalloc, (size_t size), (size))
OL_HAND_OVER(size_t, malloc_usable_size, (void *block), (block))
/* reallocarray is libc's: it calls the realloc above. malloc_trim, mallopt
 * and mallinfo are libc's too, and see its own heap, which is empty. */
#endif
