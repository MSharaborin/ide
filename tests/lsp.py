"""PTY tests. Run with 'live' to also exercise installed clangd, rust-analyzer and Ruff."""
import ctypes
import json
import os
import re
import sys
import tempfile
import time
from pathlib import Path

from terminal import Session


def server():
    """Reply like a slow ty and log the actual wire messages, including document versions."""
    def send(**data):
        packet = json.dumps(dict(jsonrpc="2.0", **data)).encode()
        sys.stdout.buffer.write(f'Content-Length: {len(packet)}\r\n\r\n'.encode() + packet)
        sys.stdout.buffer.flush()

    stdin = sys.stdin.buffer
    for header in stdin:
        size = int(header.split(b':')[1])
        assert not stdin.readline().strip()
        req = json.loads(stdin.read(size))
        with open('events', 'a') as log:
            print(json.dumps(req), file=log)
        method = req.get('method')
        if method == 'initialize':
            send(id=req['id'], result={'capabilities': {'textDocumentSync': 1}})
        elif method == 'initialized':
            send(id=87, method='workspace/configuration', params={'items': [{'section': 'ty'}]})
        elif method in ('textDocument/didOpen', 'textDocument/didChange'):
            doc = req['params']['textDocument']
            for uri, version, msg in [(doc['uri'], doc['version'], 'current'),
                                      (doc['uri'], doc['version'] - 1, 'stale'),
                                      (doc['uri'] + '.closed', doc['version'], 'closed')]:
                issue = {'range': {'start': {'line': 1, 'character': 1}}, 'message': msg}
                send(method='textDocument/publishDiagnostics',
                     params={'uri': uri, 'version': version, 'diagnostics': [issue]})
        elif method == 'textDocument/completion':
            time.sleep(.15)
            send(id=req['id'], result={'items': [{'label': 'local_value'}, {'label': 'lookup'}]})
        elif method == 'textDocument/definition':
            send(id=req['id'], result={'uri': (Path.cwd() / 'other.py').as_uri(),
                                        'range': {'start': {'line': 60, 'character': 4}}})


def pid(s, name):
    s.send(':lsp\r')
    s.wait(f'{name} PID')
    return int(re.search(name + r' PID (\d+)', s.read(.02))[1])


def rss(pid):
    # macOS PROC_PIDTASKINFO starts with virtual and resident sizes in bytes.
    lib = ctypes.CDLL('/usr/lib/libproc.dylib')
    data = (ctypes.c_uint64 * 32)()
    assert lib.proc_pidinfo(pid, 4, 0, data, ctypes.sizeof(data)) > 0
    return data[1] // 1024


def simulated(root, settings):
    wrapper = root / 'fake-ty'
    wrapper.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{Path(__file__).resolve()}" "$@"\n')
    wrapper.chmod(0o755)
    (root/'demo.py').write_text('local_value = 1\nobj\n')
    (root/'other.py').write_text('\n' * 60 + 'def answer(): pass\n')
    (root/'note.md').write_text('test\n')
    config = {'lsp': {'idle_timeout': 1}, 'tools': {'ty': str(wrapper)},
              'projects': {str(root.resolve()): {'source_roots': ['src']}},
              'ruff': {'on_save': False}}
    settings.write_text(json.dumps(config))
    s = Session(root)
    try:
        s.send(' ffnote.md\r')
        assert not (root/'events').exists()
        s.send(' ffdemo.py\r')
        s.wait('!    2')
        s.wait('┃')
        # In a short file the scrollbar marker aligns with source line 2.
        assert '\x1b[4;38H\x1b[38;2;255;135;135;48;5;234m┃'.encode() in s.screen
        first = pid(s, 'ty')
        s.send(']d')
        s.wait('ty · current')
        s.wait('2:2')
        s.send('A.lo')
        s.wait('var local_value')
        s.wait('lsp lookup')
        assert 'lsp local_value' not in s.read(.01)
        s.send('\r\x1b:w\r')
        assert 'obj.local_value' in (root/'demo.py').read_text()
        s.send('A.\x05', .55)
        assert 'lsp lookup' not in s.read(.02)
        s.send('\x1bgd')
        s.wait('Определение · Ctrl+O назад')
        s.wait('def answer()')
        # In a 36-row terminal the editor spans rows 3–34.
        assert b'\x1b[19;44H\x1b[?25h' in s.screen
        assert pid(s, 'ty') == first
        s.send(':q\r:q!\r')
        assert pid(s, 'ty') == first
        s.wait('0 док.')
        events = [json.loads(line) for line in (root/'events').read_text().splitlines()]
        options = events[0]['params']['initializationOptions']
        assert options['diagnosticMode'] == 'openFilesOnly'
        assert options['configuration']['environment']['extra-paths'] == [str(root.resolve()/'src')]
        assert any(p.get('id') == 87 and p['result'] == [options] for p in events)
        methods = [p.get('method') for p in events]
        assert methods.count('initialize') == 1
        assert methods.count('textDocument/didOpen') == methods.count('textDocument/didClose') == 2
        assert 'textDocument/didSave' in methods and 'textDocument/didChange' in methods
        time.sleep(1.3)
        s.send(':lsp\r')
        s.wait('ty —')
        s.send(' ffdemo.py\r')
        assert pid(s, 'ty') != first
        s.send(':lsp-restart\r')
        current = pid(s, 'ty')
        config['lsp']['enabled'] = False
        settings.write_text(json.dumps(config))
        s.send(':reload\r:lsp\r')
        s.wait('LSP выключен')
        try:
            os.kill(current, 0)
        except ProcessLookupError:
            pass
        else:
            raise AssertionError('ty was not stopped')
        s.send(']d')
        s.wait('Нет диагностик')
        s.send('Gilo')
        s.wait('var local_value')
        print('LSP protocol and toggles ok')
    finally:
        s.close(keys='\x1b:qa!\r')


def live(root, settings):
    (root/'src').mkdir()
    (root/'Cargo.toml').write_text('[package]\nname="sample"\nversion="0.1.0"\nedition="2024"\n')
    (root/'src/main.rs').write_text('mod actions;\nfn main(){ actions::hello(); }\n')
    (root/'src/actions.rs').write_text('pub fn hello() {}\n')
    (root/'demo.py').write_text('import os\nprint(unknown)\n')
    config = {'lsp': {'enabled': False, 'ty': {'enabled': False}}}
    settings.write_text(json.dumps(config))
    s = Session(root)
    try:
        s.send(' ffmain.rs\r')
        if sys.platform == 'darwin':
            print('IDE with LSP off, KiB', rss(s.proc.pid))
        config['lsp']['enabled'] = True
        settings.write_text(json.dumps(config))
        s.send(':reload\rj' + 'l'*21 + 'gd')
        s.wait('Определение · Ctrl+O назад', 26)
        s.wait('pub fn hello()')
        rust = pid(s, 'rust-analyzer')
        if sys.platform == 'darwin':
            print('IDE with LSP on, KiB', rss(s.proc.pid), 'rust-analyzer, KiB', rss(rust))
        s.send('Golet x = ;\x1b', .8)
        s.send(']d')
        s.wait('rust-analyzer ·')
        s.send(' ffmain.rs\rGofn other() {actions::')
        s.wait('lsp hello')
        s.send('\x1b ffdemo.py\r]d')
        s.wait('Нет диагностик')
        s.send('jA \x1b:w\r', .7)
        s.send(']d')
        s.wait('ruff · F821')
        assert (root/'demo.py').read_text() == 'import os\nprint(unknown) \n'
        print('rust-analyzer and Ruff ok')
    finally:
        s.close(keys='\x1b:qa!\r')


def rust_completion(root, settings):
    (root/'src').mkdir()
    (root/'Cargo.toml').write_text('[package]\nname="sample"\nversion="0.1.0"\nedition="2024"\n')
    source = root/'src/main.rs'
    source.write_text('fn main() {\n    let mut list = Vec::<u32>::new();\n    list\n}\n')
    s = Session(root)
    try:
        s.send(' ffmain.rs\r:3\rA.pu')
        s.wait('lsp push(…)', 14)
        assert 'key pub' not in s.read(.01)
        s.send('\r42);\x1b:w\r')
        assert 'list.push(42);' in source.read_text()
        s.send('olist.le')
        s.wait('lsp len()')
        assert 'key let' not in s.read(.01)
        s.send('\r;\x1b:w\r')
        assert 'list.len();' in source.read_text()
        s.send('oString::ne')
        s.wait('lsp new()')
        s.send('\r;\x1b:w\r')
        assert 'String::new();' in source.read_text()
        print('rust-analyzer methods and associated functions ok')
    finally:
        s.close(keys='\x1b:qa!\r')


def clangd(root, settings):
    (root/'note.md').write_text('notes\n')
    (root/'user.h').write_text('struct User { int age; };\nstatic inline int twice(int n) { return n * 2; }\n')
    source = root/'main.c'
    source.write_text('#include "user.h"\n#include <stdio.h>\nint main(void) {\n'
                      '    struct User value = {21};\n    struct User *user = &value;\n'
                      '    return twice(1);\n}\n')
    settings.write_text(json.dumps({'lsp': {'idle_timeout': 1}}))
    s = Session(root)
    try:
        s.send(' ffnote.md\r:lsp\r')
        s.wait('clangd —')
        s.send(' ffmain.c\r')
        first = pid(s, 'clangd')
        s.send(':6\r0' + 'l'*12 + 'gd')
        s.wait('Определение · Ctrl+O назад', 12)
        s.wait('C  UTF-8')
        s.wait('static inline int twice')
        assert pid(s, 'clangd') == first
        s.send(' rr')
        s.wait('файл .c с функцией main')
        s.send('\x0f:5\rouser->')
        s.wait('lsp age')
        s.send('ag\r;\x1bovalue.a')
        s.wait('lsp age')
        s.send('\r;\x1bopri')
        s.wait('lsp printf(…)')
        s.send('\r"ok");\x1b:w\r')
        assert 'user->age;' in source.read_text()
        assert 'value.age;' in source.read_text()
        assert 'printf("ok");' in source.read_text()
        s.send('oint broken = ;\x1b')
        s.wait('!    9')
        s.send(']d')
        s.wait('clangd ·')
        s.send(':e!\r q')
        s.send(' q', 1.4)
        s.send(':lsp\r')
        s.wait('clangd —')
        s.send(' ffuser.h\r')
        assert pid(s, 'clangd') != first
        settings.write_text(json.dumps({'lsp': {'clangd': {'enabled': False}}}))
        s.send(':reload\r:lsp\r')
        s.wait('clangd —')
        s.send('ochar *name;\x1bona')
        s.wait('var name')
        print('clangd navigation, diagnostics, completions and lifecycle ok')
    finally:
        s.close(keys='\x1b:qa!\r')


if __name__ == '__main__':
    if sys.argv[1:] == ['server']:
        server()
    else:
        for case in ([simulated, live, rust_completion, clangd] if 'live' in sys.argv else [simulated]):
            with tempfile.TemporaryDirectory() as d:
                project = Path(d)/'project'
                project.mkdir()
                settings = Path(d)/'.config/ide/settings.json'
                settings.parent.mkdir(parents=True)
                case(project, settings)
