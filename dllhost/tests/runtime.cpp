// Windows integration harness. ports.py supplies exact sections of mods_dll.cpp.
// Game services outside those sections are intentionally small test doubles.
#define NOMINMAX
#include <windows.h>
#include <nxrt/hooks.h>
#include <nxrt/log.h>
#if PORT != 1
#include <nxrt/mod_notice.h>
#endif
#include <nxrt/mod_api.h>
#include <algorithm>
#include <atomic>
#include <cstdio>
#include <cstdlib>
#undef assert
#define assert(expr) do { if (!(expr)) { fprintf(stderr, "Failed: %s line %d: %s\n", __FILE__, __LINE__, #expr); std::_Exit(1); } } while (0)
#include <filesystem>
#include <fstream>
#include <mutex>
#include <set>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>
namespace fs = std::filesystem;
namespace nxrt {
bool log_enabled(LogLevel) { return false; }
void logf(LogLevel,const char*,const char*,...) {}
namespace services::modext {
void bind_owner(auto...) {}
void withdraw(auto...) {}
void mark_declined(auto...) {}
void mark_early(auto...) {}
void mark_started(auto...) {}
void emit_game_ready(auto...) {}
void emit_game_shutdown(auto...) {}
bool deps_ready(auto...) { return true; }
}
}
using namespace nxrt;
#undef NXLOG_E
#undef NXLOG_W
#undef NXLOG_I
#define NXLOG_E(...)
#define NXLOG_W(...)
#define NXLOG_I(...)
namespace os {
using DynLib = std::remove_pointer_t<HMODULE>;
bool file_times(auto...) { return false; }
const char* dynlib_error() { return "load"; }
HMODULE dynlib_open_module(std::string s) { return LoadLibraryExW(fs::path(s).c_str(), nullptr, 0x1100); }
void dynlib_close(HMODULE h) { FreeLibrary(h); }
auto dynlib_symbol(HMODULE h, const char* n) { return GetProcAddress(h, n); }
}
namespace platform {
auto library_symbol(HMODULE h, const char* n) { return GetProcAddress(h, n); }
void library_close(HMODULE h) { FreeLibrary(h); }
}
#include "types.inc"
struct State {
    std::mutex mu;
    Mod* in_init = nullptr;
    bool edits_closed = false, shut_down = false, started = false, ready_emitted = false;
    uint32_t frame_hook = 0;
    std::vector<Mod*> mods, init_order;
    std::vector<FrameFn> frame;
    std::vector<Editor> editors;
    std::vector<Panel> panels;
    std::atomic<size_t> live_panels{0};
    std::unordered_map<std::string, ModFn> fns;
    std::vector<std::pair<std::string,std::string>> failures;
#if PORT == 0
    std::vector<DllStatus> status;
#endif
};
State& st() { static State s; return s; }
#if PORT == 0
DllStatus& status_of(const Mod* m) { return st().status[m->status]; }
#endif
thread_local const Mod* t_starting = nullptr;
constexpr int kMaxCallbackFailures = 3;
void boot_mark(auto...) {}
void write_status(auto...) {}
void write_mods_report(auto...) {}
void flush_mods_report(auto...) {}
void diag_note_event(auto...) {}
void note_callback_failure(auto...) {}
void note_hook_clash(auto...) {}
std::string exception_text(const std::exception& e) { return e.what(); }
std::string describe_windows_load_failure(auto...) { return "load error"; }
bool mods_shut_down() { return st().shut_down; }
bool check_hook(auto...) { return true; }
int api_is_function(uint64_t addr) { return addr == 60; }
thread_local unsigned guest_calls;
void call_indirect(Ctx* c, uint64_t addr) {
    ++guest_calls;
    if (!nx_hook_entry(c, addr)) c->x[0] = 9;
}
std::string current_thunk;
const char* hle_current_name() { return current_thunk.c_str(); }
uint64_t hle_register(auto...) { return st().fns.size(); }
void make_mod_api(NxModApi*, uint64_t);
static Ctx* current;
namespace kernel { Ctx* current_ctx(){return current;} }
#if PORT==0
int open_list(Ctx* c,uint64_t item,const NxModList* list){
    assert(c==current && item==777 && !list);
    return 37;
}
#endif
void request_report_update(const char*) {}
#include "methods.inc"

std::vector<std::string> folders;
void make_mod_api(NxModApi* a, uint64_t base) {
    a->version = NXMOD_API_VERSION;
    a->size = sizeof(*a);
    a->main_base = base;
    a->game_id = "fixture";
    a->log = [](const NxModApi* a,int severity,const char* text) {
        assert(a && text);
        if (strstr(text,"probe")) assert(severity==3);
    };
    a->is_function = api_is_function;
    a->is_mapped = [](uint64_t p,uint64_t n){assert(p==123 && n==19);return 5;};
    a->make_writable = [](uint64_t p,uint64_t n){assert(p==456 && n==20);return 6;};
    a->panel_visible = [](){return 7;};
    a->read_file=[](const char* path,void* out,uint64_t size)->int64_t {
        assert(!strcmp(path,"in") && out && size==2); *(char*)out='Q';return 11;
    };
    a->write_file=[](const char* path,const void* data,uint64_t size){
        assert(!strcmp(path,"out") && size==1 && *(char*)data=='Q');return 12;
    };
    a->zstd_decompress=[](const void* src,uint64_t n,void* dst,uint64_t cap)->int64_t{
        assert(src && n==1 && !dst && !cap);return 13;
    };
    a->zstd_compress=[](const void* src,uint64_t n,void* dst,uint64_t cap,int level)->int64_t{
        assert(src && n==2 && !dst && !cap && level==4);return 14;
    };
    a->alloc=[](uint64_t n){assert(n==17);return calloc(1,n);};
    a->free_mem=[](void* p){assert(p && *(char*)p=='L');free(p);};
    a->hook_entry = api_hook_entry;
    a->hook_mid = api_hook_mid;
    a->hook_inline = api_hook_inline;
    a->hook_remove = api_hook_remove;
    a->on_frame = api_on_frame;
    a->make_function = api_make_function;
    a->call_guest = api_call_guest;
    a->edit_file = api_edit_file;
    a->mod_count = []() -> uint32_t {return folders.size();};
    a->mod_folder = [](uint32_t n){return n < folders.size() ? folders[n].c_str() : nullptr;};
#if PORT==0
    a->add_panel = reinterpret_cast<decltype(a->add_panel)>(list_or_panel_impl);
#elif PORT==1
    a->add_panel = add_panel;
#else
    a->add_panel = api_add_panel;
#endif
#if PORT!=1
    a->notice = api_notice;
#endif
    a->get_interface = [](const NxModApi* a,const char* name,uint32_t v)->const void* {
        if(!strcmp(name,"emblemweave.storage")) return (void*)1;
        return !strcmp(name,"nxp.nxmod") && v<=1 ? a : nullptr;
    };
}

std::vector<uint8_t> bytes(const char* name) {
    std::ifstream f(name, std::ios::binary);
    assert(f);
    return {std::istreambuf_iterator<char>(f), {}};
}
uint64_t play(uint64_t site) {
    Ctx c{};
    nx_hook_entry(&c, site);
    return c.x[1];
}
extern "C" __declspec(dllexport) Ctx* game_context() { return current; }

static void late_cases(const std::string& mode) {
    Ctx c{};
    current=&c;
    c.x[0]=1;
    frame_hook(&c,0,nullptr);
    frame_hook(&c,0,nullptr);
    current=nullptr;
    for (auto pc:{110,120}) {
        nx_hook_entry(&c,pc);
        nx_site_inline(&c,pc);
        nx_site_midhook(&c,pc);
    }
    assert(st().fns.size()==4);
    for (int i=0;i<4;++i) {
        current_thunk="mod.fn."+std::to_string(i);
        mod_function(&c);
    }
    if (mode=="warning") {
        assert(st().panels.size()==2);
        for(int i=0;i<5;++i) play(105);
        assert(st().panels.size()==3);
    }
    NxModUi ui{};ui.size=sizeof(ui);
    static std::string shown;
    ui.text=[](const char* msg){shown+=msg;};
    std::set<std::string> labels;
    for(auto& p:st().panels) {
        assert(p.live);
        if (!mode.starts_with("native") && p.title.starts_with("Same")) {
            assert(p.title.find(".dll")!=std::string::npos);
            labels.insert(p.title);
        }
        p.fn(&ui,p.user);
    }
    if(!mode.starts_with("native")) assert(labels.size()==2);
    if(mode=="warning") assert(shown.find("M.dll failed during a hook")!=std::string::npos);
    if(mode=="load") assert(shown.find("L.dll could not load")!=std::string::npos);
}

int main(int argc,char** argv) {
    assert(argc == 2);
    const std::string mode = argv[1];
    assert(AddDllDirectory(fs::absolute("private").c_str()));
    SetErrorMode(SEM_FAILCRITICALERRORS|SEM_NOGPFAULTERRORBOX);
    std::ofstream("mode") << mode;
    std::ofstream("stopped").close();
    for (const auto& d : fs::directory_iterator(mode=="relative" ? fs::path(".") / mode : fs::absolute(mode)))
        folders.push_back(d.path().lexically_normal().string());
    std::sort(folders.begin(), folders.end());
    for (const auto& dir : folders) {
        for (const auto& p : fs::directory_iterator(fs::path(dir) / "exefs"))
            if (p.path().extension() == ".dll")
                load_one(fs::path(dir).filename().string(), mode=="relative" ? fs::path(".") / dir : fs::path(dir), p.path(), 0x7100000000);
    }
    if (mode.ends_with("late") || mode.ends_with("load") || mode=="list" || mode=="warning") {
        late_cases(mode);
        return 0;
    }
    const bool native = mode == "native" || mode == "native-throw";
    const bool faults = mode == "throw" || mode=="native-throw";
    assert(st().mods.size() == (native ? 6 : 1));
    if(mode=="damaged" || mode=="stale"){
        assert(!st().mods.front()->declined && !GetModuleHandleA("B.dll"));
        if(mode=="damaged") assert(st().editors.empty() && !GetModuleHandleA("A.dll"));
        else assert(GetModuleHandleA("A.dll"));
        if(mode=="stale"){
            auto table=bytes("base.bin");
            assert(file_edit_run("/gamedata/test.bin",table));
        }
        Ctx c{};
        frame_hook(&c,0,nullptr);
        auto panel=std::find_if(st().panels.begin(),st().panels.end(),[](auto& p){return p.live && p.title.find("Fateloom")!=std::string::npos;});
        assert(panel!=st().panels.end());
        static std::string shown;
        NxModUi ui{};ui.size=sizeof(ui);ui.text=[](const char* msg){shown+=msg;};
        panel->fn(&ui,panel->user);
        assert(shown.find(mode=="stale"?"002-B":"could not start")!=std::string::npos);
#if PORT!=1
        assert(!modnotice::entries_for_tests().empty());
#endif
        return 0;
    }
    assert(!st().mods.front()->declined);
#if PORT == 2
    if (mode=="stop") {
        shutdown_dll_mods();
        shutdown_dll_mods();
        assert(bytes("stopped")==std::vector<uint8_t>({'Y','D','B','A'}));
        return 0;
    }
#endif
    assert(add_runtime_edit("runtime", [](const std::string& k){return k == "/other";},
        [](const NxModFile* f, void*) { uint8_t b=5; f->replace(f,&b,1); },nullptr));
    assert(file_edit_wanted("other"));
    std::vector<uint8_t> other{0};
    assert(file_edit_run("other",other) && other.size()==1 && other[0]==7);
    constexpr uint64_t frame_address=0x710005d170;
    assert(play(frame_address)==1);
    // The port installs its frame boundary after early and before init.
    // A later handled entry must not jump ahead of this listener.
    assert(hook_add_entry(frame_address,[](Ctx* c,uint64_t,void*){c->x[1]=10*c->x[1]+3;return 0;}));
    auto table = bytes("base.bin");
    assert(file_edit_run("/gamedata/test.bin", table));
    if(mode=="broken") assert(table.size()==4);
    else if (mode=="three") assert(table==bytes("D.bin"));
    else assert(table==bytes(mode=="pick-cell" || mode=="pick-three" ? "picked.bin":"B.bin"));
    Ctx c{};
    frame_hook(&c,0,nullptr);
    assert(c.x[1]==12 && play(frame_address)==132);
    std::string titles;
    NxModUi ui{}; ui.size=sizeof(ui); ui.text=[](const char*){};
    for(auto& p: st().panels) {
        if(p.title.find("Fateloom")==0) continue;
        assert(p.live);
        titles+=p.title.front();
        p.fn(&ui,p.user);
    }
    assert(titles=="ABAB");
#if PORT!=1
    auto notices=modnotice::entries_for_tests();
    assert(std::any_of(notices.begin(),notices.end(),[](auto& n){return n.level==4 && n.text.find("accepted")!=std::string::npos;}));
    for(auto& n:notices) assert(n.text.find("declining")==std::string::npos);
    if(mode=="overflow"){
        assert(notices.size()==8);
        modnotice::View view{};
        for(int i=0;i<20;i++) modnotice::poll(100.,view);
        auto before=modnotice::stats_for_tests().posted;
        Sleep(9200);
        frame_hook(&c,0,nullptr);
        assert(modnotice::stats_for_tests().posted>before);
        auto delayed=modnotice::entries_for_tests();
        assert(std::any_of(delayed.begin(),delayed.end(),[](auto& n){return n.level==4 && n.text.find("extra")!=std::string::npos;}));
    }
#endif
    std::ofstream trace("observed",std::ios::binary);
    trace << titles << c.x[1] << play(10) << play(20);
    trace.write((char*)table.data(),table.size());
    for (int i=0;i<4;i++) {
        current_thunk = "mod.fn." + std::to_string(i);
        c.x[0] = 99;
        mod_function(&c);
        assert(c.x[0] == (i==0 ? (mode=="throw"?0:'A') : i==1 ? 'B' : 0));
    }
    assert(hook_count_at(10, HookKind::Entry) == 2);
    assert(play(10)==12);
    c.x[1]=0;
    nx_site_inline(&c,10);
    assert(c.x[1]==(mode=="pick"?21:12));
    c.x[1]=0;
    assert(nx_site_midhook(&c,10)==1 && c.x[1]==(mode=="pick"?2:1));
    for (int i=0;i<5;i++) {
        assert(play(20)==(mode=="pick"?2:1));
        assert(play(30)==(mode=="update"?12:1));
    }
    assert(play(45)==12 && play(45)==1);
    assert(play(40)==(mode=="pick"?21:12) && play(40)==2 && play(40)==2);
    auto a = GetModuleHandleA("A.dll");
    auto b = GetModuleHandleA("B.dll");
    assert(a && b);
    current=&c;
    ((void(*)(Ctx*))GetProcAddress(a,"check_list"))(&c);
    current=nullptr;
    auto drop = (int(*)(unsigned))GetProcAddress(a,"drop");
    auto peer = (unsigned(*)())GetProcAddress(b,"peer");
    if(mode=="throw") {
        auto count=(unsigned(*)(int))GetProcAddress(a,"failure_count");
        assert(count);
        for(int i=0;i<5;++i) {
            frame_hook(&c,0,nullptr);
            current_thunk="mod.fn.0";
            mod_function(&c);
            for(auto& p:st().panels) if(p.title=="A init" || p.title=="A early") p.fn(&ui,p.user);
        }
        assert(count(0)==3 && count(1)==3 && count(2)==6);
    }
    if(mode=="remove-native") {
        auto id=hook_add_entry(99,[](Ctx* c,uint64_t,void*){c->x[1]=8;return 0;});
        assert(id && play(99)==8 && drop(id) && !play(99));
    }
    assert(drop && peer && drop(peer()) && !drop(peer()) && play(50)==1);
    c = {};
    for (int i=0;i<5;i++) {
        c.x[1]=0;
        nx_hook_entry(&c,70);
        assert(c.x[1] == (faults ? 2 : 12));
    }
    assert(c.x[2]==(faults?3:0));
    std::vector<std::thread> workers;
    for (int t=0;t<8;t++) workers.emplace_back([] {
        for (int j=0;j<2000;j++) {
            Ctx local{};
            assert(play(10)==12);
            guest_calls=0;
            assert(nx_hook_entry(&local,60)==1 && local.x[0]==921 && guest_calls==2);
        }
    });
    // A later-mapped mod registers first. Registration must win from
    // the very first call, including when the same site is used again.
    auto add_a = (unsigned(*)(unsigned))GetProcAddress(a,"add");
    auto add_b = (unsigned(*)(unsigned))GetProcAddress(b,"add");
    assert(add_a && add_b);
    for (int i=0;i<40;i++) {
        auto second = add_b(80);
        assert(play(80)==2);
        auto first = add_a(80);
        assert(play(80)==21);
        assert(drop(second) && play(80)==1);
        assert(drop(first) && play(80)==0);
    }
    for (auto& worker:workers) worker.join();
    // Readers and a writer mutate the same site after first registration.
    auto permanent=add_a(90);
    std::atomic<bool> ready{false};
    workers.clear();
    for (int t=0;t<8;t++) workers.emplace_back([&] {
        while (!ready.load()) std::this_thread::yield();
        for (int i=0;i<2000;i++) {
            auto result = play(90);
            assert(result==1 || result==12);
        }
    });
    ready=true;
    for (int i=0;i<100;i++) {auto id=add_b(90); assert(id && drop(id));}
    for (auto& worker:workers) worker.join();
    assert(drop(permanent) && play(90)==0);
    assert(hook_count_at(90,HookKind::Entry)==0);
#if PORT == 2
    shutdown_dll_mods();
    shutdown_dll_mods();
    assert(bytes("stopped")==std::vector<uint8_t>({'B','A'}));
    assert(play(10)==0);
#endif
    printf("%d %s ok\n",PORT,mode.c_str());
}
