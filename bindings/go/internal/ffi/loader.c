#include "loader.h"
#ifdef _WIN32
#include <windows.h>
#define OPEN(path) LoadLibraryA(path)
#define SYMBOL GetProcAddress
#define CLOSE FreeLibrary
#else
#include <dlfcn.h>
#define OPEN(path) dlopen(path, RTLD_LOCAL | RTLD_NOW)
#define SYMBOL dlsym
#define CLOSE dlclose
#endif

static void *(*start_turn)(const char *);
static void *(*start_completion)(const char *);
static void (*cancel_turn)(void *);
static char *(*next_frame)(void *, const char *);
static void (*release_string)(char *);
static void (*close_turn)(void *);

// Called once by Go. The SDK runtime lives until process exit.
int ez_load(const char *path) {
    void *library = OPEN(path);
    if (!library) return 0;
    start_turn = (void *(*)(const char *))SYMBOL(library, "ez_agent_v1_start");
    next_frame = (char *(*)(void *, const char *))SYMBOL(library, "ez_agent_v1_next");
    release_string = (void (*)(char *))SYMBOL(library, "ez_agent_v1_string_free");
    close_turn = (void (*)(void *))SYMBOL(library, "ez_agent_v1_close");
    start_completion = (void *(*)(const char *))SYMBOL(library, "ez_agent_v1_complete");
    cancel_turn = (void (*)(void *))SYMBOL(library, "ez_agent_v1_cancel");
    if (start_completion && cancel_turn && start_turn && next_frame && release_string && close_turn) return 1;
    CLOSE(library);
    return 0;
}

void *ez_start(const char *json) { return start_turn(json); }
void *ez_complete(const char *json) { return start_completion(json); }
void ez_cancel(void *turn) { cancel_turn(turn); }
char *ez_next(void *turn, const char *json) { return next_frame(turn, json); }
void ez_release(char *response) { release_string(response); }
void ez_close(void *turn) { close_turn(turn); }
