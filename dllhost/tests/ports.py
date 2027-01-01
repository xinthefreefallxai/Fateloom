"""Windows integration test. Requires three local runtime sources, clang++ and
the release binaries. All code copied from the ports stays in a temporary folder.
Run from the checkout. See docs/DLL_MODS.md. No user-provided mods are scanned.
"""
from pathlib import Path
import concurrent.futures as futures
import shutil
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent
SRC, BIN, WORK = [Path(item).resolve() for item in sys.argv[1:]]
ROOTS = [SRC / 'ObeliskChamber', SRC / 'fefw-recomp', SRC / 'EmblemWeave/engine/fefw-recomp']


def run(*args, cwd):
    sp.run(args, cwd=cwd, check=True, timeout=120 if args[0]=='clang++' else 45)


def extract(root, i, w):
    """Exact registration, dispatch, load_one, start, and withdrawal bodies.
    Keep test-only state and host services outside them. O inlines the API
    initializer, replace only that assignment block with the same test API.
    """
    src = (root / 'runtime/src/services/mods_dll.cpp').read_text(encoding='utf8').splitlines()

    def function(signature):
        start = next(j for j, s in enumerate(src)
                     if s.startswith(signature + '(') and '{' in s)
        end = start if src[start].endswith('}') else src.index('}', start)
        return '\n'.join(src[start:end + 1]) + '\n'

    spans = [[(82, 140)], [(50, 90)], [(63, 83), (96, 131)]][i]
    defs = ''.join('\n'.join(src[a-1:b]) + '\n' for a, b in spans)
    defs += '\n'.join(src[[488, 393, 953][i]:[493, 398, 958][i]]) + '\n'
    (w / 'types.inc').write_text(defs, encoding='utf8')
    methods = ['uint32_t track', 'uint32_t api_hook_inline', 'uint32_t api_hook_mid',
               'uint32_t api_hook_entry', 'int api_hook_remove', 'void api_on_frame',
               'void mod_function', 'uint64_t api_make_function', 'uint64_t api_call_guest',
               'std::string edit_key', 'int api_edit_file', 'void file_replace', 'void withdraw',
               'void start_all', 'int frame_hook', 'std::string u8', 'bool editor_matches',
               'bool file_edit_wanted', 'bool add_runtime_edit', 'bool file_edit_run']
    methods += ['int add_panel' if i == 1 else 'int api_add_panel']
    if i != 1:
        methods += ['std::string mod_name', 'void api_notice']
    if i == 0:
        methods += ['int list_or_panel_impl']
    body = ''.join(function(s) for s in methods)
    if i == 2:
        body += function('void shutdown_dll_mods')
    load = function('void load_one')
    if i == 0:
        lo, hi = load.index('    m->api.version'), load.index('    m->init = init;')
        load = load[:lo] + '    make_mod_api(&m->api, base);\n' + load[hi:]
    (w / 'methods.inc').write_text(body + load, encoding='utf8')


def check(i):
    port = 'OFE'[i]
    root = ROOTS[i]
    with tempfile.TemporaryDirectory(dir=WORK) as scratch:
        w = Path(scratch)
        extract(root, i, w)
        opts = ['clang++', '-std=c++20', '-O0', '-DPORT=' + str(i), '-I' + str(w),
                '-I' + str(root / 'runtime/include'), '-I' + str(root / 'recomp/include')]
        private = w / 'private'
        private.mkdir()
        (private / 'adjacent.cpp').write_text('extern "C" __declspec(dllexport) int adjacent() { return 87; }')
        # Limit compilers across all three ports. Only the ordinary fixture
        # needs the import library, so the other two builds can start now.
        runtime = compilers.submit(run, *opts, HERE / 'runtime.cpp', root / 'runtime/src/core/hooks.cpp',
                                   *([] if i == 1 else [root / 'runtime/src/services/mod_notice.cpp']),
                                   '-o', 'run.exe', cwd=w)
        dependency = compilers.submit(run, *opts, '-shared', 'adjacent.cpp', '-o', 'adjacent.dll', cwd=private)
        late = compilers.submit(run, *opts, '-shared', HERE / 'late.cpp', '-o', 'late.dll', cwd=w)
        dependency.result()
        fixture = compilers.submit(run, *opts, '-shared', HERE / 'mod.cpp', private / 'adjacent.lib',
                                   '-o', 'fixture.dll', cwd=w)
        futures.wait([runtime, fixture, late])
        for job in (runtime, fixture, late):
            job.result()
        run(BIN / 'examples/tables.exe', cwd=w)
        # Every group gets its own mode, trace, settings and reports. Keep a
        # reference or choice token in the same group as its consumers.
        groups = [
            ['native', 'alone', 'host', 'relative', 'pick-cell', 'three', 'pick-three'],
            ['native-late', 'late', 'native-load', 'load', 'warning', 'list', 'record'],
            ['pick', 'throw', 'update', 'stale', 'broken', 'damaged', 'interrupted',
             'interrupted-early', 'remove-native'],
        ]
        if port != 'F':
            groups.insert(0, ['overflow', 'frame-order'])
        else:
            groups[1].append('frame-order')
        if port == 'E':
            groups[0] += ['native-throw', 'stop']
        jobs = [scenarios.submit(check_group, w, port, cases) for cases in groups]
        futures.wait(jobs)
        for job in jobs:
            job.result()
        print(port, 'passed', flush=True)


def check_group(source, port, cases):
    with tempfile.TemporaryDirectory(dir=WORK) as scratch:
        w = Path(scratch)
        shutil.copytree(source, w, dirs_exist_ok=True)
        for mode in cases:
            mods = w / mode
            mods.mkdir()
            late = mode.endswith(('late','load')) or mode in ('list','warning')
            names = ['001-A', '002-B', '003-C', '004-D', '005-X', '006-Y']
            if late:
                names = (['001-L'] if mode.endswith('load') else []) + ['002-M', '003-N']
                (w/'late.trace').write_bytes(b'')
            for name in names:
                exefs = mods / name / 'exefs'
                exefs.mkdir(parents=True)
                # Distinct test packages from the same code, with a trailing
                # per-fixture tag so the duplicate-content guard stays active.
                dll = exefs / (name[-1] + '.dll')
                dll.write_bytes((w / ('late.dll' if late else 'fixture.dll')).read_bytes() + name.encode())
            cli = BIN / 'examples/dllmods.exe'
            if not mode.startswith('native'):
                picks = ''
                if mode == 'pick-three':
                    picks = 'cell\t' + three_token + '\t001-A/exefs/A.dll\n'
                if mode == 'pick-cell':
                    picks = 'cell\t' + token + '\t001-A/exefs/A.dll\n'

                if mode == 'frame-order':
                    picks += 'first\tentryhook\t710005d170\t002-B/exefs/B.dll\n'
                if mode == 'pick':
                    picks += 'first\tentryhook\t2d\t001-A/exefs/A.dll\n'
                    for kind, addr in [('entryhook', '14'), ('inline', 'a'), ('midhook', 'a'), ('entryhook','28')]:
                        picks += f'first\t{kind}\t{addr}\t002-B/exefs/B.dll\n'
                (w / 'choices').write_text(picks, encoding='utf8')
                run(cli, 'install', mods, port, BIN / 'fateloom_dllhost.dll', 'choices', cwd=w)
                folder = mods / '00-Fateloom DLLs'
                if mode == 'update':
                    folder.rename(mods / '103-Host')
                    folder = mods / '103-Host'
                    (folder / 'hooks_seen.tsv').write_text('obsolete\n')
                if mode == 'record':
                    mods.with_suffix('.fateloom-dlls.txt').unlink()
                if mode == 'damaged':
                    marker=folder / 'fateloom_dlls.txt'
                    saved=marker.read_bytes()
                    marker.write_bytes(b'broken')
                if mode == 'stale':
                    changed = mods / '002-B/exefs/B.dll.fateloom-off'
                    saved = changed.read_bytes()
                    changed.write_bytes(saved + b'changed')
            if mode.startswith('interrupted'):
                rc = sp.run([w / 'run.exe', mode], cwd=w, timeout=45).returncode
                assert rc == 77
                report = next(folder.glob('run-*.log')).read_text(encoding='utf8')
                step = 'early' if mode.endswith('early') else 'init'
                assert report.splitlines()[-1] == f'Starting 002-B/exefs/B.dll ({step})'
                run(cli, 'remove', mods, cwd=w)
                continue
            run(w / 'run.exe', mode, cwd=w)
            if late:
                trace = (w/'late.trace').read_text().splitlines()
                if mode.startswith('native'):
                    expected = trace
                    continue
                if mode in ('late','load'):
                    assert trace == expected, (trace, expected)
                if mode == 'warning':
                    assert trace.count('M throw') == 3
                run(cli, 'remove', mods, cwd=w)
                continue
            if mode.startswith('native'):
                if mode == 'native':
                    reference = (w / 'observed').read_bytes()
                continue
            if mode in ['alone', 'host', 'relative']:
                assert (w / 'observed').read_bytes() == reference
            if mode == 'damaged':
                marker.write_bytes(saved)
            elif mode == 'stale':
                changed.write_bytes(saved)
            else:
                report = next(folder.glob('run-*.log')).read_text(encoding='utf8')
                if mode == 'broken':
                    assert 'could not compare' in report
                elif mode != 'stop':
                    assert 'Loading 001-A' in report and 'Starting 001-A/exefs/A.dll (init)' in report
                    assert 'Conflict in gamedata/test.bin' in report
                    if mode in ('three','pick-three'):
                        lines = [line for line in report.splitlines() if 'Field0' in line and 'choice ' in line]
                        assert len(lines) == 1 and all(name in lines[0] for name in ['A.dll','B.dll','D.dll'])
                        three_token = lines[0].split('choice ')[1].split()[0]
                    if mode == 'host':
                        token = next(line.split('choice ')[1].split()[0] for line in report.splitlines()
                                     if 'Field0' in line and 'choice ' in line)
                if mode == 'frame-order':
                    assert 'every frame' in report
                if mode == 'record':
                    assert mods.with_suffix('.fateloom-dlls.txt').exists()
                if mode == 'throw':
                    for part in ['a frame update','a game callback','drawing a panel','a hook']:
                        assert 'failed during ' + part in report
                    assert '006-Y' in report and 'threw an exception' in report
                if mode == 'update':
                    (folder / 'hooks_seen.tsv').unlink()
            run(cli, 'remove', mods, cwd=w)
            assert len(list(mods.glob('*/exefs/*.dll'))) == 6
            assert not list(mods.glob('*/exefs/*.fateloom-off'))
            # Each test starts a separate process and creates a separate report.



with futures.ThreadPoolExecutor(max_workers=4) as compilers, futures.ThreadPoolExecutor(max_workers=6) as scenarios:
    with futures.ThreadPoolExecutor(max_workers=3) as pool:
        list(pool.map(check, range(3)))
