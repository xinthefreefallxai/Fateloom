// SPDX-License-Identifier: GPL-3.0-or-later
// Keep foreign exceptions out of Rust frames. E runtime/src/services/mods_dll.cpp
// 1004–1025, 1400–1425, 1635–1662 and runtime/src/core/hooks.cpp 212–239.
// /EHsc catches C++ throws, not access violations.
#include <stdint.h>
struct Ctx;
struct NxModFile;
struct NxModApi;
struct NxModUi;

extern "C" bool start_child(int (*fn)(const NxModApi*, const char*), const NxModApi* api, const char* dir, int* rc) {
    try { *rc = fn(api, dir); return true; } catch (...) { return false; }
}
extern "C" bool stop_child(void (*fn)()) {
    try { fn(); return true; } catch (...) { return false; }
}
extern "C" bool visit_site(int (*fn)(Ctx*, uint64_t, void*), Ctx* ctx, uint64_t pc, void* arg, int* result) {
    try { *result = fn(ctx, pc, arg); return true; } catch (...) { return false; }
}
extern "C" bool visit_inline(void (*fn)(Ctx*, uint64_t, void*), Ctx* ctx, uint64_t pc, void* arg) {
    try { fn(ctx, pc, arg); return true; } catch (...) { return false; }
}
extern "C" bool visit_frame(void (*fn)(Ctx*, void*), Ctx* ctx, void* arg) {
    try { fn(ctx, arg); return true; } catch (...) { return false; }
}
extern "C" bool visit_editor(void (*fn)(const NxModFile*, void*), const NxModFile* file, void* arg) {
    try { fn(file, arg); return true; } catch (...) { return false; }
}
extern "C" bool visit_panel(void (*fn)(const NxModUi*, void*), const NxModUi* ui, void* arg) {
    try { fn(ui, arg); return true; } catch (...) { return false; }
}
