// One DLL without an early entry point. The L copy refuses to load.
#define NOMINMAX
#include <windows.h>
#include <nxrt/mod_api.h>
#include <thread>
#include <fstream>
#include <string>
#include <filesystem>
#include <cstdlib>

#define check(x) do { if (!(x)) std::_Exit(42); } while(0)
static const NxModApi* api;
static char role;
static bool first = true;
static void trace(const std::string& what) {
    std::ofstream("late.trace", std::ios::app) << role << " " << what << "\n";
}
BOOL WINAPI DllMain(HINSTANCE h, DWORD why, LPVOID) {
    if (why != DLL_PROCESS_ATTACH) return TRUE;
    wchar_t path[1024];
    GetModuleFileNameW(h, path, 1024);
    return std::filesystem::path(path).filename() != L"L.dll";
}
static void added(Ctx*, void*) { trace("added frame"); }
static void made(Ctx*, void*) { trace("function"); }
static void watch(Ctx*, uint64_t, void*) { trace("inline"); }
static int mid(Ctx*, uint64_t, void*) { trace("mid"); return 0; }
static int entry(Ctx*, uint64_t, void*) { trace("entry"); return 0; }
static void install(uint64_t pc) {
    api->on_frame(added, nullptr);
    check(api->make_function(made, nullptr));
    check(api->hook_inline(pc, watch, nullptr));
    check(api->hook_mid(pc, mid, nullptr));
    check(api->hook_entry(pc, entry, nullptr));
}
static void frame(Ctx*, void*) {
    trace("frame");
    if (!first) return;
    first=false;
    install(110);
    std::thread worker(install,120);
    worker.join();
}
static void panel(const NxModUi*, void*) { trace("panel"); }
static int boom(Ctx*, uint64_t, void*) { trace("throw"); throw 7; }
extern "C" __declspec(dllexport) int nxmod_init(const NxModApi* a, const char* dir) {
    api=a;
    role=dir[strlen(dir)-1];
    trace("init");
    std::string mode;
    std::ifstream("mode") >> mode;
    if(mode=="list") {
        auto ctx=(Ctx*(*)())GetProcAddress(GetModuleHandleW(nullptr),"game_context");
        check(ctx);
        using List=int(*)(Ctx*,uint64_t,const void*);
        check(reinterpret_cast<List>(a->add_panel)(ctx(),777,nullptr)==(PORT==0?37:0));
    }
    check(a->add_panel("Same",panel,nullptr));
    if(mode=="warning" && role=='M') check(a->hook_entry(105,boom,nullptr));
    a->on_frame(frame,nullptr);
    return 0;
}
