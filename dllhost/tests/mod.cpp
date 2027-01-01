// Locally compiled fixtures only. Same binary source in six distinct packages.
#define NOMINMAX
#include <windows.h>
#include <nxrt/mod_api.h>
#include <cstdio>
#include <cstdlib>
#undef assert
#define assert(expr) do { if (!(expr)) { fprintf(stderr, "Failed: %s line %d: %s\n", __FILE__, __LINE__, #expr); std::_Exit(1); } } while (0)
#include <cstring>
#include <fstream>
#include <filesystem>
#include <vector>
#include <string>
#define EXPORT extern "C" __declspec(dllexport)
extern "C" __declspec(dllimport) int adjacent();
static const NxModApi* api;
static int token;
static bool fixture_faults;
static unsigned failures[3];
EXPORT unsigned failure_count(int i) { return failures[i]; }

static char role;
static unsigned self_id, peer_id, hits;
static thread_local bool inside;
static bool faults, update, corrupt, stop_early;

static void note(Ctx* c) { c->x[1] = c->x[1] * 10 + role - 'A' + 1; }
static int observe(Ctx* c, uint64_t, void*) { note(c); return 0; }
static int replace(Ctx* c, uint64_t, void* u) { assert(u==&token); note(c); return 2; }
static void watch(Ctx* c, uint64_t pc, void* u) { assert(pc==10 && u==&token); note(c); }
static int mutate(Ctx* c, uint64_t pc, void*) {
    note(c);
    assert(api->hook_remove(self_id));
    assert(!api->hook_remove(self_id));
    if (role == 'B') assert(api->hook_entry(pc, observe, nullptr));
    return 0;
}
static int remove_peer(Ctx* c, uint64_t, void*) {
    note(c);
    auto peer = (unsigned(*)())GetProcAddress(GetModuleHandleA("B.dll"),"victim");
    assert(peer);
    api->hook_remove(peer());
    return 0;
}
static unsigned victim_id;
EXPORT unsigned victim() { return victim_id; }
static int wrap(Ctx* c, uint64_t pc, void*) {
    if (inside) return 0;
    inside = true;
    auto value = api->call_guest(c, pc, nullptr, 0);
    inside = false;
    c->x[0] = 10 * value + role - 'A' + 1;
    return 1;
}
static int fail(Ctx* c, uint64_t, void*) {
    ++c->x[2];
    throw 3;
}
static void forbidden(const NxModFile*, void*) { assert(false); }
static void table(const NxModFile* file, void* user) {
    assert(user==&token);
    assert(++hits == 1);
    if (role == 'B') {
        std::string mode;
        std::ifstream("mode") >> mode;
        auto name = "A.bin";
        std::ifstream expected(name, std::ios::binary);
        std::vector<char> input((std::istreambuf_iterator<char>(expected)), {});
        assert(file->size==input.size() && !memcmp(input.data(), file->data, file->size));
    }
    std::ifstream f(std::string(1,role) + ".bin", std::ios::binary);
    std::vector<char> bytes((std::istreambuf_iterator<char>(f)), {});
    assert(bytes.size() == file->size);
    if (corrupt && role == 'B') bytes.resize(4);
    file->replace(file, nullptr, 0);
    file->replace(file, bytes.data(), bytes.size());
    bytes[0] ^= 42;
}
static void increment(const NxModFile* f, void*) {
    auto b = uint8_t(f->data[0] + 1);
    f->replace(f, &b, 1);
}
static void broken(const NxModFile* f, void*) {
    uint8_t bad = 90;
    f->replace(f, &bad, 1);
    throw 1;
}
static void frame(Ctx* c, void* u) { assert(u==&token); note(c); if(fixture_faults) { ++failures[0]; throw 4; } }
static void thunk(Ctx* c, void* u) { assert(u==&token); if(fixture_faults) { ++failures[1]; throw 5; } c->x[0] = role; }
static void panel(const NxModUi* ui, void* u) {assert(ui && u==&token); if(fixture_faults) { ++failures[2]; throw 6; }}
EXPORT void check_list(Ctx* c) {
    using List=int(*)(Ctx*,uint64_t,const void*);
    int rc=reinterpret_cast<List>(api->add_panel)(c,777,nullptr);
    assert(rc==(PORT==0?37:0));
}

EXPORT int nxmod_early(const NxModApi* a, const char* dir) {
    assert(adjacent()==87);
    api = a;
    assert(!strcmp(a->game_id,"fixture") && a->main_base==0x7100000000);
    a->log(a,3,"probe");
    assert(a->is_mapped(123,19)==5 && a->make_writable(456,20)==6);
    assert(a->is_function(60) && !a->is_function(61) && a->panel_visible()==7);
    char buf[2]={};
    assert(a->read_file("in",buf,2)==11 && buf[0]=='Q' && a->write_file("out",buf,1)==12);
    assert(a->zstd_decompress(buf,1,nullptr,0)==13 && a->zstd_compress(buf,2,nullptr,0,4)==14);
    char* mem=(char*)a->alloc(17);
    assert(mem && !mem[0]);mem[0]='L';a->free_mem(mem);
    role = dir[strlen(dir) - 1];
    assert(a->version == NXMOD_API_VERSION && a->size == sizeof(NxModApi));
    assert(a->get_interface(a, "nxp.nxmod", 1) == a);
    assert(!a->get_interface(a, "nxp.nxmod", 2));
    assert(a->mod_count() == 6 && !a->mod_folder(6));
    assert(std::filesystem::path(dir).lexically_normal() == a->mod_folder(std::string("ABCDXY").find(role)));
    std::string mode;
    std::ifstream("mode") >> mode;
    if(mode=="interrupted-early" && role=='B') std::_Exit(77);
    fixture_faults=mode=="throw" && role=='A';
    if(!mode.starts_with("native")) {
        std::string private_name=mode.empty() ? "" : "emblemweave.";
        private_name+="storage";
        assert(!a->get_interface(a,private_name.c_str(),1));
    }
    if(role=='A') assert(a->hook_entry(a->main_base+0x5d170,observe,&token));
#if PORT!=1
    if(role=='A' || role=='B') {
        a->notice(a,4,"accepted");
        if(mode=="overflow") for(int i=0;i<4;i++)
            a->notice(a,4,("extra "+std::to_string(i)).c_str());
    }
    else a->notice(a,2,"declining");
#endif
    faults = mode == "throw" || mode == "native-throw";
    stop_early = mode == "stop";
    update = mode == "update";
    corrupt = mode == "broken";
    if (role == 'C' || role == 'X') {
        assert(a->edit_file("other", forbidden, nullptr));
        if (faults && role == 'X') throw 1;
        return 1;
    }
    if (role=='D' && (mode=="three" || mode=="pick-three"))
        assert(a->edit_file("GameData/Test.bin", table, &token));
    if (role == 'A' || role == 'B') {
        assert(a->add_panel((std::string(1,role)+" early").c_str(),panel,&token));
        assert(a->edit_file(role == 'A' ? "GameData/Test.bin" : "/gamedata\\TEST.BIN", table, &token));
        assert(a->edit_file("other", increment, nullptr));
        if (role == 'A' && faults) assert(a->edit_file("other", broken, nullptr));
    }
    return 0;
}

EXPORT int nxmod_init(const NxModApi* a, const char* dir) {
    std::string mode;
    std::ifstream("mode") >> mode;
    if(mode=="interrupted" && role=='B') std::_Exit(77);
    assert(a == api && role == dir[strlen(dir)-1] && role != 'C' && role != 'X');
    assert(!a->edit_file("other", forbidden, nullptr));
    assert(!a->hook_entry(10, nullptr, nullptr));
    assert(a->hook_entry(10, observe, nullptr));
    a->on_frame(frame, &token);
    assert(a->make_function(thunk, &token));
    assert(a->add_panel((std::string(1,role)+" init").c_str(), panel, &token));
    if (role == 'D' || role == 'Y') {
        if (faults && role == 'Y') throw 2;
        return 1;
    }
    assert(hits == 1);
    if(role=='B') assert(GetModuleHandleA("A.dll"));
    assert(a->hook_inline(10, watch, &token));
    assert(a->hook_mid(10, replace, &token));
    assert(a->hook_entry(20, replace, &token));
    if(role=='B') assert(a->hook_entry(a->main_base+0x5d170,replace,&token));
    assert(a->hook_entry(30, update && role == 'A' ? observe : replace, &token));
    victim_id = a->hook_entry(45, role == 'A' ? remove_peer : observe, nullptr);
    self_id = a->hook_entry(40, mutate, nullptr);
    assert(self_id);
    peer_id = a->hook_entry(50, observe, nullptr);
    assert(peer_id);
    assert(a->hook_entry(60, wrap, nullptr));
    assert(a->hook_entry(70, faults && role == 'A' ? fail : observe, nullptr));
    return 0;
}
EXPORT unsigned peer() { return peer_id; }
EXPORT int drop(unsigned id) { return api->hook_remove(id); }
EXPORT void nxmod_shutdown() {
    assert(role == 'A' || role == 'B' || (stop_early && (role == 'D' || role == 'Y')));
    if(!stop_early) {
        Ctx c{};
        assert(api->call_guest(&c,60,nullptr,0)==(role=='B'?921:91));
    }
    std::ofstream("stopped", std::ios::app) << role;
    if (faults && role == 'B') throw 9;
}

EXPORT unsigned add(unsigned address) { return api->hook_entry(address, observe, nullptr); }
