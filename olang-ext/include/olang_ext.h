/*
 * olang_ext.h: olang modules written in C, Zig or any language that can
 * make a C function.
 *
 * A module exports one function,
 *
 *     const OlModule *olang_ext_module_NAME(const OlApi *api);
 *
 * which keeps `api` for its calls and returns a description of the
 * module that lives as long as the process. olang calls it once, at
 * start, and checks what it describes as it checks a Rust module.
 *
 * Values are handles (`const OlValue *`). The arguments of a call, the
 * values the call makes and the memory it gets from `api->alloc` live
 * until the call returns, and olang frees them then: keep none of them.
 * A value of the module's own type (`api->object`) is the module's
 * pointer, owned by olang from then on and freed through its type's
 * `drop`. It must be safe to use from any thread, unless its type says
 * `confined`.
 *
 * A function returns a value, or returns what `api->raise` returns (a
 * null) to raise an error in the program. A panic or a crash in a module
 * ends the program.
 *
 * The table only grows: a later olang adds fields at its end, and
 * `api->size` says how much of it the running olang has.
 */
#ifndef OLANG_EXT_H
#define OLANG_EXT_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define OL_API_MAJOR 1
#define OL_API_MINOR 1

typedef struct OlValue OlValue;
typedef struct OlCall OlCall;
typedef struct OlText OlText;

typedef enum OlKind {
    OL_UNIT = 0,
    OL_BOOL = 1,
    OL_INT = 2,
    OL_FLOAT = 3,
    OL_STR = 4,
    OL_BYTES = 5,
    OL_LIST = 6,
    OL_TUPLE = 7,
    OL_MAP = 8,
    OL_OK = 9,
    OL_ERR = 10,
    OL_OBJECT = 11
} OlKind;

typedef const OlValue *(*OlFn)(OlCall *call);

typedef struct OlFunc {
    const char *name;
    const char *const *params; /* a name ending in '?' may be left out */
    size_t nparams;
    const char *const *caps;   /* "fs.read", "fs", "net", "db", "proc", "env" */
    size_t ncaps;
    const char *doc;           /* or NULL */
    OlFn call;
} OlFunc;

typedef struct OlType {
    const char *name;          /* what typeof says */
    const char *const *fields;
    size_t nfields;
    void (*drop)(void *data);                                   /* or NULL */
    void (*display)(const void *data, OlText *out);             /* or NULL */
    bool (*equals)(const void *a, const void *b);               /* or NULL */
    bool (*hash)(const void *data, uint64_t *out);              /* or NULL */
    const OlValue *(*field)(const void *data, const uint8_t *name, size_t len,
                            OlCall *call);                      /* or NULL */
    bool confined;
} OlType;

typedef struct OlModule {
    uint32_t api_major;        /* OL_API_MAJOR */
    uint32_t api_minor;        /* OL_API_MINOR */
    const char *name;
    const char *doc;           /* or NULL */
    const char *const *caps;
    size_t ncaps;
    const OlFunc *funcs;
    size_t nfuncs;
    const OlType *const *types;
    size_t ntypes;
} OlModule;

typedef struct OlApi {
    size_t size;
    uint32_t api_major;
    uint32_t api_minor;

    /* the call */
    size_t (*argc)(OlCall *call);
    const OlValue *(*arg)(OlCall *call, size_t i);           /* () past the end */
    const OlValue *(*raise)(OlCall *call, const uint8_t *msg, size_t len);
    const OlValue *(*raise_stopped)(OlCall *call);
    /* "NAME.FN: PARAM must be <expected>, got <type>" */
    const OlValue *(*arg_error)(OlCall *call, size_t i, const uint8_t *expected, size_t len);
    bool (*should_stop)(OlCall *call);
    void *(*alloc)(OlCall *call, size_t size, size_t align); /* freed when the call returns */

    /* reading a value */
    uint32_t (*kind)(const OlValue *v);                       /* an OlKind */
    const uint8_t *(*type_name)(const OlValue *v, size_t *len);
    bool (*get_bool)(const OlValue *v);
    int64_t (*get_int)(const OlValue *v);
    double (*get_float)(const OlValue *v);                    /* an Int too */
    const uint8_t *(*get_str)(const OlValue *v, size_t *len); /* String or Bytes */
    size_t (*len)(const OlValue *v);                          /* items, entries or bytes */
    const OlValue *(*at)(const OlValue *v, size_t i);         /* a list's, tuple's or map's */
    const uint8_t *(*map_key)(const OlValue *v, size_t i, size_t *len);
    const OlValue *(*map_get)(const OlValue *v, const uint8_t *key, size_t len); /* or NULL */
    const OlValue *(*inner)(const OlValue *v);                /* inside Ok or Err */
    void *(*object_data)(const OlValue *v, const OlType *type); /* NULL: not that type */

    /* making a value */
    const OlValue *(*unit)(OlCall *call);
    const OlValue *(*boolean)(OlCall *call, bool b);
    const OlValue *(*int_)(OlCall *call, int64_t i);
    const OlValue *(*float_)(OlCall *call, double x);
    const OlValue *(*str_)(OlCall *call, const uint8_t *s, size_t len); /* copied; UTF-8 */
    const OlValue *(*bytes)(OlCall *call, const uint8_t *s, size_t len); /* copied */
    const OlValue *(*list)(OlCall *call);
    const OlValue *(*tuple)(OlCall *call);
    const OlValue *(*map)(OlCall *call);
    /* only on a list, tuple or map this call made; the item is copied */
    bool (*push)(const OlValue *seq, const OlValue *item);
    bool (*put)(const OlValue *map, const uint8_t *key, size_t len, const OlValue *value);
    const OlValue *(*ok)(OlCall *call, const OlValue *v);
    const OlValue *(*err)(OlCall *call, const OlValue *v);
    /* data becomes olang's; `type` must be one the module lists */
    const OlValue *(*object)(OlCall *call, const OlType *type, void *data);

    /* a type's display */
    void (*text_write)(OlText *out, const uint8_t *s, size_t len);
} OlApi;

#ifdef __cplusplus
}
#endif

#endif /* OLANG_EXT_H */
