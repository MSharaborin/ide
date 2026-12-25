"""Run with python3 tests/terminal.py after cargo build --release."""
import fcntl
import json
import os
import pty
import re
import resource
import select
import signal
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

BIN = Path(__file__).resolve().parents[1] / 'target/release/ide'
ESC = re.compile(rb'\x1b\[[?0-9;]*[a-zA-Z]')


def sgr(color):
    if isinstance(color, int):
        return f'5;{color}'
    r, g, b = bytes.fromhex(color[1:])
    return f'2;{r};{g};{b}'


class Session:
    def __init__(self, path, controlling=False, extra_env=None):
        self.controlling = controlling
        self.master, self.slave = pty.openpty()
        termios.tcsetwinsize(self.slave, (36, 124))
        self.attrs = termios.tcgetattr(self.slave)
        env = dict(os.environ, XDG_CONFIG_HOME=str(path.parent / '.config'))
        env.update(extra_env or {})
        options = {}
        if controlling:
            def attach_terminal():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)
                signal.signal(signal.SIGTTIN, signal.SIG_DFL)
                signal.signal(signal.SIGTTOU, signal.SIG_DFL)

            env['IDE_TEST_TTY'] = str(self.slave)
            options = dict(preexec_fn=attach_terminal, pass_fds=(self.slave,))
        self.proc = subprocess.Popen([BIN, path], stdin=self.slave, stdout=self.slave,
                                     stderr=self.slave, env=env, **options)
        self.screen = b''
        self.starts = 0
        self.wait('PROJECT')

    def read(self, delay):
        if select.select([self.master], [], [], delay)[0]:
            data = os.read(self.master, 65536)
            self.starts += data.count(b'\x1b[?1049h')
            self.screen = (self.screen + data).split(b'\x1b[2J')[-1]
        return ESC.sub(b'',self.screen).decode(errors='replace')

    def wait(self, pattern, seconds=5):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            output = self.read(.05)
            if pattern in output:
                return
        raise AssertionError(f'No {pattern!r} in {re.sub(" +"," ",output)}')

    def send(self, keys, delay=.15):
        os.write(self.master, keys.encode())
        end = time.monotonic()+delay
        while time.monotonic() < end:
            self.read(.02)

    def close(self, sig=False, keys=':qa!\r'):
        if sig:
            self.proc.send_signal(signal.SIGTERM)
        else:
            self.send(keys)
        try:
            self.proc.wait(timeout=3)
            assert self.proc.returncode == 0
            if self.controlling:
                # macOS revokes the slave when its session leader exits.
                return
            actual = termios.tcgetattr(self.slave)
            # macOS sets the transient PENDIN flag when restoring canonical input.
            actual[3] &= ~termios.PENDIN
            assert self.attrs == actual
            if sig:
                rss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
                print('Peak RSS', rss, 'bytes')
                assert 0 < rss < 150_000_000
        finally:
            if self.proc.poll() is None:
                self.proc.kill()
            os.close(self.master)
            os.close(self.slave)


def test(root, what):
    settings = root.parent / '.config/ide/settings.json'
    # Measure the standalone editor and exercise the built-in analysis in isolation.
    if what in ('memory', 'shell', 'enter', 'wrap', 'drag-scroll', 'ruler', 'indent-guides', 'scrollbar', 'code-tools', 'shared-copy', 'external-edit', 'test-python', 'test-rust', 'rust-derive', 'c', 'c-dap'):
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({'lsp': {'enabled': False}, 'ruff': {'on_save': False}}))
    if what == 'settings':
        settings.parent.mkdir(parents=True)
        settings.with_name('config.toml').write_text('tab_size = 2\n')
    if what == 'docker-syntax':
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({'docker': {'enabled': False}, 'lsp': {'enabled': False}}))
    if what == 'docker':
        settings.parent.mkdir(parents=True)
        config = {'docker': {'socket': str(root.parent/'absent.sock')}, 'lsp': {'enabled': False}}
        settings.write_text(json.dumps(config))
    def drag(x, y, to_x, to_y):
        return f'\x1b[<0;{x};{y}M\x1b[<32;{to_x};{to_y}M\x1b[<0;{to_x};{to_y}m'
    (root/'src').mkdir(exist_ok=True)
    (root/'Cargo.toml').write_text('[package]\nname="sample"\nversion="0.1.0"\nedition="2024"\n')
    (root/'src/main.rs').write_text('fn main(){\n let number = 42;\n let result = number+1;\n println!("result {}", result);\n}\n')
    (root/'demo.py').write_text('number = 42\nresult = number+1\nprint("result", result)\n')
    if what in ('c', 'c-dap'):
        (root/'src/value.h').write_text('#define BASE 21\n')
        (root/'src/test file.c').write_text('#include "value.h"\n#include <stdio.h>\nint main(void){\n'
                                             '    int number=BASE*2;\n    printf("value=%d\\n",number);\n'
                                             '    return 0;\n}\n')
    if what in ('python-project', 'definition'):
        env = root.parent / 'test-env'
        subprocess.run([sys.executable, '-m', 'venv', '--without-pip', env], check=True)
        package = next((env / 'lib').glob('python*/site-packages')) / 'my_external.py'
        package.write_text('def extra():\n    return 17\n')
        (root/'src/my_module.py').write_text('def answer():\n    return 25\n')
        (root/'demo.py').write_text('from my_module import answer\n'
                                    'from my_external import extra\n'
                                    'total = answer() + extra()\n'
                                    'print("computed", total)\n'
                                    'import os, sys\n'
                                    'assert os.path.samefile(sys.prefix, os.environ["VIRTUAL_ENV"])\n')
        (root/'src/main.rs').write_text('mod actions;\nfn main(){ actions::hello(); }\n')
        (root/'src/actions.rs').write_text('pub fn hello() {}\n')
    if what == 'git-preview':
        subprocess.run(['git', 'init', '-q', '-b', 'feature/界-status', root], check=True)
    if what in ('git-operations', 'git-compare', 'git-branches', 'git-blame'):
        def history_git(*args):
            return subprocess.check_output(['git', *args], cwd=root, text=True).strip()
        history_git('init', '-q', '-b', 'main')
        for key, value in [('user.name', 'Test'), ('user.email', 'test@example.com'),
                           ('commit.gpgSign', 'false'), ('core.hooksPath', '/dev/null'),
                           ('rerere.enabled', 'false')]:
            history_git('config', key, value)
        conflict = root/'src/message.txt'
        conflict.write_text('base\n')
        history_git('add', '.')
        history_git('commit', '-qm', 'base')
        history_git('switch', '-qc', 'feature/test')
        conflict.write_text('incoming text\n')
        history_git('commit', '-qam', 'incoming change')
        history_git('switch', '-q', 'main')
        conflict.write_text('local text\n')
        history_git('commit', '-qam', 'local change')
        if what == 'git-blame':
            conflict.write_text('local text\nadded by second author\n')
            (root/'another.txt').write_text('different file\n')
            history_git('add', '.')
            history_git('commit', '-qm', 'second change', '--author=Анна <anna@example.invalid>')
            history_git('update-ref', 'refs/remotes/origin/release', 'HEAD')
            history_git('symbolic-ref', 'refs/remotes/origin/HEAD', 'refs/remotes/origin/release')
            short = history_git('rev-parse', 'HEAD')[:8]
        if what == 'git-branches':
            history_git('init', '--bare', '-q', '-b', 'main', '../central.git')
            history_git('push', '-q', '../central.git', 'main', 'feature/test:refs/heads/feature/remote')
            history_git('remote', 'add', 'origin', '../central.git')
    if what == 'git-services':
        def repo(where, *args):
            return subprocess.check_output(
                ['git', '-c', 'user.name=Test', '-c', 'user.email=test@example.com',
                 '-c', 'commit.gpgSign=false', '-c', 'core.hooksPath=/dev/null', *args],
                cwd=where, text=True).strip()
        service = root.parent/'physical service'
        service.mkdir()
        (root/'.gitignore').write_text('links/\nservices/\n')
        for folder, branch in [(root, 'main'), (service, 'feature/api')]:
            repo(folder, 'init', '-q', '-b', branch)
            (folder/'same.txt').write_text(f'{branch} base\n')
            repo(folder, 'add', '.')
            repo(folder, 'commit', '-qm', f'{branch} baseline')
            (folder/'same.txt').write_text(f'{branch} changed\n')
        (service/'new.txt').write_text('new\n')
        repo(service, 'branch', 'other-branch')
        (root/'links').mkdir()
        (root/'links/api').symlink_to('../../physical service')
        (root/'links/duplicate').symlink_to(service)
        (root/'links/loop').symlink_to(root)
        (root/'links/missing').symlink_to('absent')
        repo(service, 'worktree', 'add', '-q', '-b', 'worker', str(root/'services/tasks'))
        assert (root/'services/tasks/.git').is_file()
        (root/'services/tasks/worker.txt').write_text('staged\n')
        repo(root/'services/tasks', 'add', 'worker.txt')
    if what in ('git-review', 'git-tree', 'git-commit', 'git-explorer'):
        def git(*args):
            subprocess.run(['git', '-c', 'user.name=Test', '-c', 'user.email=test@example.com',
                            '-c', 'commit.gpgSign=false', '-c', 'core.hooksPath=/dev/null', *args],
                           cwd=root, check=True)
        git('init', '-q', '-b', 'main')
        if what == 'git-explorer':
            (root/'src/lib').mkdir()
            (root/'src/lib/item.txt').write_text('base\n')
        git('add', '.')
        git('commit', '-qm', 'baseline')
        demo = root / 'demo.py'
        original = demo.read_text()
        demo.write_text(original.replace('42', '77'))
        if what == 'git-explorer':
            (root/'src/main.rs').write_text('fn main() {}\n')
            git('add', 'demo.py', 'src/main.rs')
            demo.write_text(original.replace('42', '88'))
            (root/'src/lib/item.txt').write_text('changed\n')
            (root/'src/new.txt').write_text('new\n')
        if what == 'git-commit':
            for name, value in [('user.name', 'Test'), ('user.email', 'test@example.com'),
                                ('commit.gpgSign', 'false'), ('core.hooksPath', '/dev/null')]:
                git('config', '--local', name, value)
            git('add', 'demo.py')
            demo.write_text(original.replace('42', '88'))
        if what == 'git-tree':
            git('add', 'demo.py')
            demo.write_text(original.replace('42', '88'))
            new = root/'src/new'
            new.mkdir()
            for i in range(35):
                (new/f'item-{i:02}.txt').write_text(f'content-{i}\n')
    if what == 'project-search':
        history = root.parent / '.config/ide/projects.json'
        history.parent.mkdir(parents=True)
        paths = []
        for i in range(32):
            folder = root.parent / 'Архив' / f'work-{i:02}'
            folder.mkdir(parents=True)
            (folder / f'file-{i}.py').write_text('pass')
            paths.append(str(folder.resolve()))
        history.write_text(json.dumps(paths))
    if what == 'python-steps':
        (root/'demo.py').write_text('v = 1\nv += 1\nv += 1\nv += 1\n'
                                    'def show(value):\n    print(value)\nshow(v)\nv += 1\n')
    if what in ('python-tty', 'python-steps'):
        # Reproduce debugpy's foreground handoff even if /dev/tty is sandboxed.
        adapter = root.parent / 'test-adapter'
        backend = Path(__file__).resolve().parents[1] / 'src/bdb_adapter.py'
        adapter.write_text(f'''#!{sys.executable}
import os, signal, sys
signal.signal(signal.SIGTTOU, signal.SIG_IGN)
tty = int(os.environ['IDE_TEST_TTY'])
os.ttyname(tty)
try:
    os.tcsetpgrp(tty, os.getpgrp())
except OSError:
    pass
with open('.adapter-session', 'w') as marker:
    marker.write(str(os.getsid(0)))
os.execv(sys.executable, [sys.executable, '-u', {str(backend)!r}])
''')
        adapter.chmod(0o755)
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({'lsp': {'enabled': False},
                                        'tools': {'debugpy_adapter': str(adapter)}}))
    extra_env = {}
    if what == 'fonts':
        settings.parent.mkdir(parents=True)
        settings.write_text(json.dumps({'fonts': {'editor': {'family': 'Menlo', 'size': 12}},
                                        'lsp': {'enabled': False}}))
        extra_env.update(TERM_PROGRAM='iTerm.app')
    if what == 'test-python':
        extra_env['PYTEST_DISABLE_PLUGIN_AUTOLOAD'] = '1'
        env = root.parent / 'test-env'
        subprocess.run([sys.executable, '-m', 'venv', '--system-site-packages', '--without-pip', env], check=True)
        (root/'tests').mkdir()
        (root/'tests/test_default.py').write_text('def test_default(): print("default value", 42)\n')
        folder = root/'other tests'
        folder.mkdir()
        (root/'src/fixture_module.py').write_text('VALUE = 42\n')
        (folder/'test_one.py').write_text(
            'import os, sys, pytest\nfrom fixture_module import VALUE\n\n'
            'class TestDemo:\n'
            '    @pytest.mark.parametrize("i", [1, 2])\n'
            '    def test_selected(self, i):\n'
            '        assert VALUE == 42\n'
            '        print("значение", VALUE + i)\n'
            '        assert os.path.samefile(sys.prefix, os.environ["VIRTUAL_ENV"])\n'
            '    def test_other(self): pass\n')
        (folder/'test_two.py').write_text('def test_extra(): pass\n')
    if what == 'test-rust':
        with (root/'Cargo.toml').open('a') as manifest:
            manifest.write('\n[[test]]\nname="custom_suite"\npath="qa/custom.rs"\n')
        (root/'qa').mkdir()
        (root/'qa/custom.rs').write_text('#[test] fn custom_test() { println!("custom {}", 42); }\n')
        (root/'tests').mkdir()
        (root/'tests/first.rs').write_text(
            'mod a {\n    #[test]\n    fn same() {\n        println!("rust value {}", 42);\n    }\n}\n'
            'mod b { #[test] fn same() {} }\n')
        (root/'tests/second.rs').write_text('#[test] fn extra() {}\n')
        (root/'src/main.rs').write_text('mod unit;\nfn main() {}\n')
        (root/'src/unit.rs').write_text(
            '#[cfg(test)]\nmod nested {\n    #[test]\n    fn one() {}\n    #[test] fn two() {}\n}\n')
    # All editor sessions can copy. Keep the system clipboard untouched.
    clipboard = root.parent / 'clipboard'
    pbcopy = root.parent / 'pbcopy'
    pbcopy.write_text('#!/bin/sh\ncat > "$TEST_CLIPBOARD"\n')
    pbcopy.chmod(0o755)
    pbpaste = root.parent / 'pbpaste'
    pbpaste.write_text('#!/bin/sh\ncat "$TEST_CLIPBOARD"\n')
    pbpaste.chmod(0o755)
    extra_env.update(PATH=f'{root.parent}:{os.environ["PATH"]}', TEST_CLIPBOARD=str(clipboard))
    if what == 'log-copy':
        subprocess.run(['git', 'init', '-q', root], check=True)
        (root/'demo.py').write_text('for i in range(25): print(f"row-{i:02}")\n'
                                    'raise RuntimeError("ошибка界")\n')
        (root/'src/main.rs').write_text('fn main() { let n: u16 = "wrong"; }\n')
    if what in ('shell', 'wrap', 'drag-scroll'):
        extra_env.update(HOME=str(root.parent), ZDOTDIR=str(root.parent), HISTFILE='/dev/null')
        (root.parent/'.zshrc').write_text("PROMPT='myshell> '\nRPROMPT=''\n")
        (root/'.ide').mkdir()
        (root/'.ide/project.json').write_text(json.dumps({'source_roots': ['src']}))
        (root/'.venv/bin').mkdir(parents=True)
        (root/'.venv/bin/python').symlink_to(sys.executable)
    s = Session(root, controlling=what in ('python-tty', 'python-steps'), extra_env=extra_env)
    try:
        if what == 'shell':
            def pid(name):
                for _ in range(60):
                    path = root / name
                    if path.exists() and path.read_text().strip():
                        return int(path.read_text())
                    s.read(.05)
                raise AssertionError(name)

            def gone(process):
                for _ in range(100):
                    try:
                        os.kill(process, 0)
                    except ProcessLookupError:
                        return
                    time.sleep(.02)
                raise AssertionError(f'PID {process} survived terminal close')

            s.send(' ffdemo.py\r t')
            s.wait('myshell>')
            s.send('echo $$ >shell.pid; stty size; echo $PWD $VIRTUAL_ENV $PYTHONPATH\r')
            shell = pid('shell.pid')
            s.wait('14 124')
            s.wait('project/.venv')
            s.wait('project/src')
            s.send('echo cargo test $((21+21))\r')
            s.wait('cargo test 42')
            s.send('sleep 30\r')
            s.send('\x1d\x14')
            s.wait('Ctrl+W к коду')
            s.send('\x03')
            s.send("printf '\\033[2J\\033[Hcopy-me\\n'\r")
            s.wait('copy-me')
            s.send(drag(1, 21, 7, 21))
            s.wait("Скопировано в буфер обмена")
            assert clipboard.read_text() == 'copy-me'
            s.send('\x17')
            s.wait('NORMAL')
            s.send('\x1b')
            assert 'myshell>' not in s.read(.05)
            s.send(' ro')
            s.wait('Space r o к коду')
            s.send(' t')
            s.wait('myshell>')
            s.send('echo $$ >again.pid\r')
            assert pid('again.pid') == shell
            s.send('\x1b[119;5u z\x1b[A\r')
            s.wait('Размеры сохранены')
            assert json.loads(settings.read_text())['layout']['terminal_height'] == 16
            s.send(' tstty size\r')
            s.wait('15 124')
            s.send('sleep 60 &\recho $! >bg.pid\r')
            bg = pid('bg.pid')
            s.send('\x17:restart\r')
            s.wait('Завершить терминал')
            s.send("n t/bin/sh -c 'echo $$ >fg.pid; exec sleep 60'\r")
            fg = pid('fg.pid')
            for keys in ['\x17 T', ':qa!\r', ' o\rsrc\r']:
                s.send(keys)
                s.wait('Завершить терминал')
                s.send('n')
            for process in [shell, bg, fg]:
                os.kill(process, 0)
            s.send(':term-close\ry')
            s.wait('Терминал остановлен')
            for process in [shell, bg, fg]:
                gone(process)
            s.send(':term\r')
            s.wait('myshell>')
            s.send('\x1b[<0;118;19M\x1b[<0;118;19m')
            s.wait('Завершить терминал')
            s.send('\x1b[<0;113;36M\x1b[<0;113;36m')
            s.wait('Терминал остановлен')
            s.send(' t')
            s.wait('myshell>')
            s.send("echo $$ >hotkey.pid; /bin/sh -c 'echo $$ >child.pid; exec sleep 60'\r")
            shell, child = pid('hotkey.pid'), pid('child.pid')
            s.send('\x11')
            s.wait('Завершить терминал')
            s.send('n')
            s.wait('Ctrl+Q / [■]')
            for process in [shell, child]:
                os.kill(process, 0)
            s.send('\x1b[113;5u')
            s.wait('Завершить терминал')
            s.send('y')
            s.wait('Терминал остановлен')
            s.wait('NORMAL')
            gone(child)
            gone(shell)
            s.send(' t')
            s.wait('myshell>')
            s.send('\x04')
            s.wait('Сессия терминала завершена')
            config = json.loads(settings.read_text())
            config['terminal'] = {'enabled': False}
            settings.write_text(json.dumps(config))
            s.send(':reload\r t')
            s.wait('Терминал выключен')
            config['terminal'] = {'auto_start': True}
            settings.write_text(json.dumps(config))
            with (root.parent/'.zshrc').open('a') as rc:
                rc.write('echo $$ >idle.pid\n')
            s.close()
            s = Session(root, extra_env=extra_env)
            idle = pid('idle.pid')
            assert 'myshell>' not in s.read(.05)
            s.send(' techo $$ >reused.pid\r')
            assert idle == pid('reused.pid')
            s.send('\x17')
        elif what == 'test-python':
            s.send(' rl')
            s.wait('ещё не запускали тесты')
            s.send(' pv../test-env\r')
            s.wait('Py ▾ test-env')
            s.send(' ffdemo.py\r ra')
            s.wait('exit code 0', 15)
            s.wait('1 passed')
            s.wait('default value 42')
            s.send('\x1bEkkkkT')
            s.wait('[T] other tests')
            s.send('jS')
            s.wait('Source Root добавлен')
            s.wait('[S] src')
            s.send('T')
            s.wait('[S] [T] src')
            s.send('S')
            s.wait('◇▸ [T] src')
            s.send('ST')
            s.wait('[S] src')
            config = json.loads((root/'.ide/project.json').read_text())
            assert config['test_roots'] == ['other tests'] and config['source_roots'] == ['src']
            s.close()
            s = Session(root, extra_env=extra_env)
            s.wait('[T] other tests')
            s.wait('[S] src')
            s.send(' fftest_one.py\r ra')
            s.wait('exit code 0', 15)
            s.wait('4 passed')
            s.send(' rf ro')
            s.wait('exit code 0', 15)
            s.wait('3 passed')
            s.wait('PANEL')
            s.send('/test_selected\r')
            assert b'48;5;215mtest_selected' in s.screen
            s.send(' ro')
            s.wait('NORMAL')
            s.send('jjjjjj rt')
            s.wait('exit code 0', 15)
            s.wait('2 passed')
            s.wait('значение 44')
            s.send(' fftest_two.py\r rl')
            s.wait('exit code 0', 15)
            s.wait('2 passed')
            s.wait('TestDemo::test_selected')
            s.wait('значение 44')
            s.send(' rt')
            s.wait('exit code 0', 15)
            s.wait('1 passed')
            s.send('0i#\x1b rt')
            s.wait('Поставьте курсор на тест')
            assert (folder/'test_two.py').read_text().startswith('#def test_extra')
            s.send('u rl')
            s.wait('exit code 0', 15)
            s.wait('test_two.py::test_extra PASSED')
        elif what == 'test-rust':
            s.send(' fffirst.rs\r ra')
            s.wait('exit code 0', 25)
            s.wait('test extra ... ok')
            s.send(' rf')
            s.wait('exit code 0', 15)
            s.wait('2 passed')
            s.wait('rust value 42')
            s.send('jjj rt')
            s.wait('exit code 0', 15)
            s.wait('test a::same ... ok')
            s.wait('rust value 42')
            s.wait('1 filtered out')
            s.send(' ffunit.rs\r rl')
            s.wait('exit code 0', 15)
            s.wait('test a::same ... ok')
            s.wait('rust value 42')
            s.send(' rf')
            s.wait('exit code 0', 15)
            s.wait('test unit::nested::one ... ok')
            s.wait('2 passed')
            s.send('jj rt')
            s.wait('exit code 0', 15)
            s.wait('test unit::nested::one ... ok')
            s.wait('1 filtered out')
            s.send('\x1bEkkkkkkkk pt')
            s.wait('[T] qa')
            s.send(' ra')
            s.wait('exit code 0', 15)
            s.wait('test custom_test ... ok')
            s.wait('custom 42')
            assert 'test extra ... ok' not in s.read(.02)
        elif what == 'external-edit':
            file = root/'demo.py'
            s.send(' ffmain.rs\r ffdemo.py\rjll')
            s.wait('2:3')
            file.write_text(file.read_text().replace('42', '97'))
            s.wait('number = 97')
            s.wait('2:3')
            temp = root/'new.py'
            temp.write_text('замена\nновый текст\n')
            temp.replace(file)
            s.wait('новый текст')
            s.wait('2:3')
            s.send('gg0i# local \x1b')
            s.wait('# local замена')
            file.write_text('agent_edit = True\n')
            s.wait('Файл изменён извне')
            s.wait('! ● demo.py')
            s.wait('# local замена')
            s.send('\x13')
            s.wait('Сохранение отменено')
            assert file.read_text() == 'agent_edit = True\n'
            s.send(':e!\r')
            s.wait('agent_edit = True')
            file.unlink()
            s.wait('Файл недоступен')
            s.wait('agent_edit = True')
            file.write_text('restored = True\n')
            s.wait('restored = True')
            s.send('H')
            s.wait('fn main()')
            file.write_text('updated_in_background = True\n')
            (root/'src/main.rs').write_text('fn updated() {}\n')
            s.wait('fn updated()')
            s.send('L')
            s.wait('updated_in_background = True')
        elif what == 'wrap':
            txt = root/'long.txt'
            body = 'я'*85 + 'TAIL-ONE\nlast\n'
            txt.write_text(body)
            (root/'long.md').write_text('# ' + 'x'*83 + 'TAIL-MARKDOWN\n')
            (root/'demo.py').write_text('print("A"*123 + "TAIL-" + "OUTPUT")\n')
            s.send(' fflong.txt\r')
            s.wait('TAIL-ONE')
            s.send('j')
            s.wait('1:86')
            s.send('k')
            s.wait('1:1')
            s.send(drag(40, 3, 43, 4))
            s.wait('Скопировано в буфер обмена')
            assert clipboard.read_text() == 'я'*85 + 'TAIL', clipboard.read_text()
            s.send('\x1b')
            s.send('i!\x1b')
            s.send('\x13')
            s.wait('Сохранено')
            assert txt.read_text() == body.replace('TAIL', 'TAI!L'), txt.read_text()
            s.send('u0\x13')
            assert txt.read_text() == body
            termios.tcsetwinsize(s.slave, (36, 140))
            s.wait('я'*85 + 'TAIL-ONE')
            termios.tcsetwinsize(s.slave, (36, 124))
            s.wait('↪')
            s.send(':settings\r')
            options = json.loads(settings.read_text())['line_wrap']
            assert options == dict.fromkeys(('output','debug','terminal','docker','markdown','txt'), True)
            s.send(':s/"txt": true/"txt": false/f\r\x13')
            s.wait('Сохранено')
            s.send(' q')
            s.wait('я'*85)
            assert 'TAIL-ONE' not in s.read(.02)
            s.send(' fflong.md\r')
            s.wait('TAIL-MARKDOWN')
            s.send(' ffdemo.py\r rr')
            s.wait('exit code 0')
            s.wait('TAIL-OUTPUT')
            s.send(' ro')
            s.send('/AATAIL\rvllllly')
            assert clipboard.read_text() == 'AATAIL'
            s.send('y')
            assert clipboard.read_text() == 'A'*123 + 'TAIL-OUTPUT'
            s.send(' ro')
            config = json.loads(settings.read_text())
            config['line_wrap'].update(output=False, terminal=False, markdown=False)
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            s.wait('Настройки загружены')
            s.send('H')
            s.wait('x'*83)
            assert 'TAIL-MARKDOWN' not in s.read(.02)
            s.send('L')
            s.send(' rr')
            s.wait('exit code 0')
            assert 'A'*123 in s.read(.02)
            assert 'TAIL-OUTPUT' not in s.read(.02)
            s.send(' t')
            s.wait('myshell>')
            (root/'wide').write_text('B'*124 + 'SHELL-TAIL\n')
            s.send('cat wide\r')
            s.wait('B'*124)
            assert 'SHELL-TAIL' not in s.read(.02)
            config['line_wrap']['terminal'] = True
            settings.write_text(json.dumps(config))
            s.send('\x17:reload\r')
            s.wait('Настройки загружены')
            s.send(' t')
            s.send('cat wide\r')
            s.wait('SHELL-TAIL')
            s.send('\x17:term-close\ry')
            s.wait('Терминал остановлен')
        elif what == 'drag-scroll':
            def release(x, y, expected):
                s.screen = b''
                s.send(f'\x1b[<0;{x};{y}m')
                s.wait('Скопировано в буфер обмена')
                actual = clipboard.read_text()
                assert actual == expected, (actual, expected)

            body = '\n'.join([f'# item{i:02}' for i in range(50)] +
                             ['for i in range(50): print(f"log-{i:02}")'])
            (root/'demo.py').write_text(body)
            s.send(' ffdemo.py\r')
            s.wait('# item00')
            # A single drag event must keep extending the selection while held.
            s.send('\x1b[<0;40;3M\x1b[<32;96;34M')
            s.wait('# item49')
            s.wait(f'51:{len(body.splitlines()[-1])+1}')
            release(96, 34, body)
            s.send('\x1b')
            s.send('\x1b[<0;96;34M\x1b[<32;40;1M')
            s.wait('# item00')
            release(40, 1, body)
            s.send('\x1b')
            s.send('\x1b[<0;40;3M\x1b[<65;47;6M')
            release(47, 6, '\n'.join(body.splitlines()[:7]))

            s.send('\x1bgg rr')
            s.wait('exit code 0')
            s.send(' ro')
            s.wait('log-49')
            s.send('\x1b[<0;7;33M\x1b[<32;2;1M')
            s.wait('Run /')
            s.send('\x1b[<32;2;25M')
            release(2, 25, '\n'.join(f'log-{i:02}' for i in range(50)))

            s.send(' t')
            s.wait('myshell>')
            s.send("printf '\\033[2J\\033[3J\\033[H'; printf 'term-%02d\\n' {1..35}\r")
            s.wait('term-35')
            s.send('\x1b[<0;7;33M\x1b[<32;1;21M')
            s.wait('term-01')
            release(1, 21, '\n'.join(f'term-{i:02}' for i in range(1, 36)))
            s.send('\x1b[<0;1;21M\x1b[<65;7;24M')
            release(7, 24, '\n'.join(f'term-{i:02}' for i in range(1, 8)))
            s.send('\x17:term-close\ry')
            s.wait('Терминал остановлен')
        elif what == 'shared-copy':
            other = root.parent/'second'
            other.mkdir()
            source, target = root/'demo.py', other/'target.txt'
            source.write_text('привет мир\nsecond\n')
            target.write_text('A!\nold\n')
            t = Session(other, extra_env=extra_env)
            def copy_from(session, keys):
                session.screen = b''
                session.send(keys)
                session.wait('Скопировано в буфер обмена')

            def paste_into(keys, expected):
                t.screen = b''
                t.send(keys+'\x13')
                t.wait('Сохранено')
                assert target.read_text() == expected, target.read_text()

            try:
                t.send(' fftarget.txt\r')
                t.wait('NORMAL target.txt')
                copy_from(s, ' ffdemo.py\rvey')
                paste_into('p', 'Aпривет!\nold\n')
                copy_from(t, 'u0yy')
                copy_from(s, 'yy')
                paste_into('p', 'A!\nпривет мир\nold\n')
                t.send('ugg0')
                copy_from(s, 'j0vey')
                paste_into('P', 'A!\nsecond\nold\n')
                t.send('ugg0')
                copy_from(s, 'gg0vey')
                paste_into('j0viwP', 'A!\nпривет\n')
                t.send('ugg0')
                copy_from(s, 'j0vey')
                copy_from(t, drag(40, 4, 42, 4))
                paste_into('P', 'A!\nsecond\n')
                paste_into('ugg0ddp', 'old\nA!\n')
                # An external copy should not supersede the private cut for p.
                t.send('u')
                copy_from(s, 'ggVjy')
                assert 'привет' not in (settings.parent/'clipboard.meta').read_text()
                clipboard.write_text('external')
                paste_into('p', 'old\nA!\n')
                paste_into('gg0\x1b[200~:qa!\r\n界\x1b[201~', ':qa!\n界old\nA!\n')
                paste_into('ugg0viw\x1b[200~новый\x1b[201~', 'новый\nA!\n')
                t.send('ugg0')
                copy_from(s, 'ggVjy')
                paste_into('p', 'old\nпривет мир\nsecond\nA!\n')
            finally:
                t.close()
        elif what == 'editor-copy':
            file = root/'demo.py'
            file.write_text('life()\nпривет мир\n界abc\n')
            s.send(' ffdemo.py\rvey')
            s.wait('Скопировано в буфер обмена')
            assert clipboard.read_text() == 'life'
            s.send('j0ve\x03')
            assert clipboard.read_text() == 'привет'
            s.send('ggVjy')
            assert clipboard.read_text() == 'life()\nпривет мир'
            s.send('yy')
            assert clipboard.read_text() == 'life()'
            clipboard.unlink()
            s.send(drag(40, 3, 40, 3))
            assert not clipboard.exists()
            click = '\x1b[<0;42;4M\x1b[<0;42;4m'
            s.send(click * 2)
            s.wait('VISUAL')
            assert clipboard.read_text() == 'привет'
            s.send('\x1b[<0;41;3M\x1b[<0;41;3m' * 2)
            s.wait('VISUAL')
            assert clipboard.read_text() == 'life'
            # Mouse auto-copy still updates macOS. P uses the previous IDE text.
            for select in [drag(45, 4, 40, 4), click * 2]:
                s.send(select)
                s.wait('VISUAL')
                assert clipboard.read_text() == 'привет'
                s.send('P\x13')
                s.wait('NORMAL')
                assert file.read_text() == 'life()\nlife мир\n界abc\n'
                s.send('u\x13')
                assert file.read_text() == 'life()\nпривет мир\n界abc\n'
            s.send('\x1b')
            clipboard.unlink()
            s.send('\x1b[<0;60;3M\x1b[<0;60;3m' * 2)
            assert not clipboard.exists()
            s.send(drag(43, 3, 40, 3))
            s.wait('VISUAL')
            assert clipboard.read_text() == 'life'
            s.send('"\x13')
            s.wait('Сохранено')
            assert file.read_text().startswith('"life"()')
            assert clipboard.read_text() == 'life'
            s.send('u\x13')
            s.send(drag(42, 5, 47, 4))
            assert clipboard.read_text() == 'мир\n界a'
            s.send('\x1b')
            s.send('gg0iNEW ')
            s.send('\x1b')
            s.send('0vey')
            assert clipboard.read_text() == 'NEW'
            pbcopy.write_text('#!/bin/sh\nexit 1\n')
            s.send('wvey')
            s.wait('Не удалось скопировать')
            s.send('P\x13')
            assert file.read_text().startswith('NEW life()\nlife\n')
        elif what == 'log-copy':
            def position(prefix):
                match = re.search(rb'\x1b\[(\d+);(\d+)H\x1b\[[\d;]+m' + re.escape(prefix.encode()), s.screen)
                assert match, (prefix, s.read(.01))
                return int(match[2]), int(match[1])

            s.send(' ffdemo.py\r rr')
            s.wait('exit code 1')
            s.send(' ro')
            s.wait('PANEL')
            s.send('ggy')
            s.wait('Скопировано в буфер обмена')
            assert clipboard.read_text().startswith('Run ')
            s.send('/ROW-1\rny')
            assert clipboard.read_text() == 'row-11'
            s.send('NVjjy')
            assert clipboard.read_text() == 'row-10\nrow-11\nrow-12'
            s.send('0vll\x03')
            assert clipboard.read_text() == 'row'
            s.send('\x06ОШИБКА\rvlllllly')
            assert clipboard.read_text() == 'ошибка界'
            s.send('\x01y')
            text = clipboard.read_text()
            assert text.startswith('Run ') and text.endswith('exit code 1')
            assert 'row-00\nrow-01' in text
            s.send('Gy')
            assert clipboard.read_text().endswith('exit code 1')
            s.send(' ro')
            s.wait('NORMAL')
            s.wait('RuntimeError:')
            clipboard.unlink()
            x, y = position('RuntimeError:')
            first_x, first_y = position('Traceback')
            s.send(drag(x, y, x, y))
            assert not clipboard.exists()
            s.send(f'\x1b[<0;{x+20};{y}M\x1b[<32;{first_x};{first_y}M')
            assert b'48;5;24mTraceback' in s.screen
            s.send(f'\x1b[<0;{first_x};{first_y}m')
            s.wait('Скопировано в буфер обмена')
            text = clipboard.read_text()
            assert text.startswith('Traceback (most recent call last):\n'), text
            assert text.endswith('\nRuntimeError: ошибка界'), text
            assert '\x1b' not in text
            s.send('\x1b[5~')
            x, y = position('row-17')
            s.send(drag(x, y, x+5, y))
            assert clipboard.read_text() == 'row-17'
            s.send(f'\x1b[<0;{x+5};{y}M\x1b[<64;{x};{y}M\x1b[<0;{x};{y}m')
            assert clipboard.read_text() == 'row-14\nrow-15\nrow-16\nrow-17'
            s.send('\x1b[6~\x1b[6~\x1b[<0;14;23M')
            x, y = position('RuntimeError:')
            s.send(drag(x+14, y, x+19, y))
            assert clipboard.read_text() == 'ошибка'
            s.send(' gg')
            s.wait('Untracked (3)')
            s.send('3gga')
            s.wait('Добавлено в индекс')
            x, y = position('Добавлено в индекс')
            assert x > 40
            s.send(drag(x, y, x+8, y))
            assert clipboard.read_text() == 'Добавлено'
            s.send('\x1b ffmain.rs\r rr')
            s.wait('exit code 101', 30)
            if 'error[E0308]' not in s.read(.01):
                s.send('\x1b[5~')
            x, y = position('error[E0308]')
            s.send(drag(x, y, x+11, y))
            assert clipboard.read_text() == 'error[E0308]'
            pbcopy.write_text('#!/bin/sh\nexit 1\n')
            s.send(drag(x, y, x+11, y))
            s.wait('Не удалось скопировать')
        elif what == 'python-steps':
            f5, f8, f9, f10 = '\x1b[15~', '\x1b[19~', '\x1b[20~', '\x1b[21~'
            stop, previous, back = '\x1b[15;2~', '\x1b[19;2~', '\x1b[21;2:1~'
            s.send(' ffdemo.py\r')
            s.send('j' + f9 + 'jj' + f9 + '[b')
            s.wait('2:1')
            s.send(']b')
            s.wait('4:1')
            s.send(f5)
            s.wait('demo.py:2')
            s.send(back)
            s.wait('Нет более ранних остановок')
            s.send(f10)
            s.wait('v = 2')
            s.send(f8)
            s.wait('v = 3')
            s.send(back)
            s.wait('ИСТОРИЯ · LOCALS')
            s.wait('v = 2')
            s.send(previous)
            s.wait('demo.py:2')
            s.send(f10)
            s.wait('demo.py:3')
            s.send(f8)
            s.wait('demo.py:4')
            assert 'ИСТОРИЯ · LOCALS' not in s.read(.01)
            s.send(' dC')
            s.wait('demo.py:2')
            s.send(' dl')
            s.wait('v = 3')
            s.send(f5)
            s.wait('exit code 0')
            s.send(f5)
            s.wait('demo.py:2')
            s.send(stop)
            s.wait('Process finished')
            s.send(f9 + 'jj' + f9 + 'jjj' + f9 + f5)
            s.wait('demo.py:7')
            s.send('\x1b[23~')
            s.wait('demo.py:6')
            s.wait('value = 4')
            s.send('\x1b[23;2~')
            s.wait('demo.py:8')
            s.send(' dp')
            s.wait('value = 4')
            s.send(' ds')
            s.wait('Process finished')
            assert os.tcgetpgrp(s.master) == s.proc.pid
        elif what == 'python-tty':
            assert os.tcgetpgrp(s.master) == s.proc.pid
            s.send(' ffdemo.py\r')
            s.send('j db\x1b[<0;99;1M\x1b[<0;99;1m')
            s.wait('LOCALS')
            s.wait('demo.py:2')
            assert os.tcgetpgrp(s.master) == s.proc.pid
            assert int((root / '.adapter-session').read_text()) != s.proc.pid
            s.send(' dc')
            s.wait('exit code 0')
            s.send(' dd')
            s.wait('demo.py:2')
            s.send('\x1b[<0;89;1M\x1b[<0;89;1m')
            s.wait('Process finished')
            assert os.tcgetpgrp(s.master) == s.proc.pid
            assert not termios.tcgetattr(s.slave)[3] & (termios.ICANON | termios.ECHO)
            s.send('0i#edit\x1b')
            s.wait('#edit')
        elif what in ('python-project', 'definition'):
            s.send(' ps')
            s.wait('Source Root добавлен')
            s.send(' pr')
            s.wait('◆ PROJECT [S]')
            s.send(' pr')
            s.wait('Source Root снят')
            s.send(' pv../test-env\r')
            s.wait('Py ▾ test-env')
            config = json.loads((root/'.ide/project.json').read_text())
            assert str(root.resolve()) not in json.loads(settings.read_text()).get('projects', {})
            assert config == {'source_roots': ['src'], 'venv': str(env.resolve())}
            if what == 'python-project':
                s.send(':project\r')
                s.wait('Локальные настройки проекта')
                s.wait('"source_roots"')
                s.send(':project-share\r')
                s.wait('Корни импорта записаны')
                assert json.loads((root/'.ide/shared.json').read_text()) == {'source_roots': ['src']}
                s.send(' q')
            s.close()
            s = Session(root)
            s.wait('Py ▾ test-env')
            s.send(' ffdemo.py\r')
            if what == 'definition':
                s.send('jj' + 'l'*8 + 'gd')
                s.wait('Определение · Ctrl+O назад', 26)
                s.wait('def answer():')
                s.send('\x0f')
                s.wait('3:9')
                s.wait('Ctrl+O назад (0) · Ctrl+I/Ctrl+L вперёд (1)')
                s.send('\x1b[105;5u')  # Ctrl+I, distinct from Tab with CSI u
                s.wait('def answer():')
                s.wait('Ctrl+O назад (1) · Ctrl+I/Ctrl+L вперёд (0)')
                s.send('\x0f\x0c')  # Ctrl+O then Ctrl+L in a legacy terminal
                s.wait('def answer():')
                s.send('\x0f')
                s.wait('3:9')
                s.send('\x1b[<16;59;5M')
                s.wait('Определение · Ctrl+O назад', 26)
                s.wait('def extra():')
                s.wait('вперёд (0)')
                s.send('\x0f\x1b[27;5;105~')
                s.wait('def extra():')
                s.send(' ffmain.rs\rj' + 'l'*21 + 'gd')
                s.wait('Определение · Ctrl+O назад', 26)
                s.wait('pub fn hello()')
                s.send('\x0f')
                s.wait('2:22')
                s.send('\x0c')
                s.wait('pub fn hello()')
            else:
                s.send(' rr')
                s.wait('exit code 0', 10)
                s.wait('computed 42')
                s.send('\x1b')
                s.send('jjj db dd')
                s.wait('LOCALS', 15)
                s.wait('total = 42')
                s.send(' dc')
                s.wait('exit code 0', 10)
                other = root.parent / 'another'
                other.mkdir()
                s.send(' o\r../another\r')
                s.wait('Py ▾ авто')
                s.send(' o\r../project\r')
                s.wait('Py ▾ test-env')
                s.send(':venv auto\r')
                s.wait('Py ▾ авто')
                s.send(' ekkS')
                s.wait('Source Root снят')
                config = json.loads((root/'.ide/project.json').read_text())
                assert str(root.resolve()) not in json.loads(settings.read_text()).get('projects', {})
                assert config == {'source_roots': [], 'venv': None}
        elif what == 'text-search':
            (root/'src/кириллица.py').write_text('# тест\n# я Строка.1 строка.1\n')
            (root/'target').mkdir()
            (root/'target/generated.py').write_text('строка.1')
            (root/'binary.dat').write_bytes(b'\x00' + 'строка.1'.encode())
            s.send(' fgстрока.1')
            s.wait('Проект [2]')
            s.wait('src/кириллица.py:2:5')
            s.wait('src/кириллица.py:2:14')
            s.send('\x1b[B\r')
            s.wait('2:14')
            s.send('N')
            s.wait('2:5')
            s.send('n')
            s.wait('2:14')
            s.send('gg0i# черновик\x1b\x06черновик')
            s.wait('Файл [1]')
            s.send('\t')
            s.wait('Проект [1]')
            s.send('\x1b[<0;7;25M')
            s.wait('1:3')
            s.send(' fgprintln!\r')
            s.wait('main.rs ×')
            s.wait('4:2')
            s.send('/absent')
            s.wait('Ничего не найдено')
            s.send('\x1b')
            assert 'черновик' not in (root/'src/кириллица.py').read_text()
            (root/'long.txt').write_text('line\n' * 60 + 'needle\n' + 'line\n' * 42 + 'needle')
            s.send(' fgneedle\r')
            s.wait('long.txt ×')
            s.wait('61:1')
            # Rows 3–34 contain the code in our 36-row terminal.
            assert b'\x1b[19;40H\x1b[?25h' in s.screen
            s.send('n')
            s.wait('104:1')
            assert b'\x1b[19;40H\x1b[?25h' in s.screen
            s.send('N')
            s.wait('61:1')
            assert b'\x1b[19;40H\x1b[?25h' in s.screen
            s.send(' ffdemo.py\r')
            s.wait('demo.py ×')
            s.send('\x1b[<0;41;3M\x1b[<0;41;3m' * 2)
            s.wait('VISUAL')
            s.send('\x1b[102;6u')  # Ctrl+Shift+F
            s.wait('Файл [2]  number')
            s.send('\t')
            s.wait('Проект [4]  number')
            s.wait('src/main.rs:2:6')
            s.send('\r')
            s.wait('NORMAL')
        elif what == 'explorer-search':
            for name in ['src/один', 'src/два', 'target']:
                folder = root/name
                folder.mkdir()
                (folder/'пример.py').write_text(f'# {name}\n')
            s.wait('/ Поиск')
            s.send('/ПРИМЕР')
            s.wait('Поиск файла  2/5')
            s.wait('src/один/пример.py')
            s.wait('src/два/пример.py')
            s.send('\x1b[B\x1b[C')
            s.wait('▾ один')
            s.wait('FILES')
            assert 'пример.py ×' not in s.read(.02)
            s.send('\r')
            s.wait('# src/один')
            s.send('E\x06missing\r')
            s.wait('Ничего не найдено')
            s.send('\x15ДВА/Пр')
            s.wait('Поиск файла  1/5')
            s.send('\x1b')
            s.wait('▾ один')
            assert '▾ два' not in s.read(.02)
            s.send('\x1b[<0;26;2M')
            s.wait('Поиск файла  5/5')
            s.send('два/\x1b[<0;5;4M')
            s.wait('# src/два')
            s.wait('▾ два')
            s.send('\x06два')
            s.wait('Файл [1]')
            s.send('\x1b')
        elif what == 'file-copy':
            s.send('\x1b[<0;1;5M')
            s.wait('PROJECT  ✓ 1')
            s.send('kv')
            s.wait('PROJECT  ✓ 2')
            s.send('\x03k\x16')
            s.wait('Скопировано файлов: 2')
            for name in ['demo.py','Cargo.toml']:
                assert (root/'src'/name).read_bytes() == (root/name).read_bytes()
            s.send('P')
            s.wait('demo copy.py')
            s.send('P')
            s.wait('demo copy 2.py')
            assert (root/'demo copy 2.py').read_bytes() == (root/'demo.py').read_bytes()
        elif what == 'project-search':
            s.send(' o')
            s.wait('Поиск проектов')
            s.send('Work-27')
            s.wait('1/33')
            s.wait('work-27')
            s.send('\x1b')
            s.send(' o\x1b[B\r')
            s.wait('33/33')
            s.send('\x1b[B'*15)
            s.wait('work-15')
            s.send('АРХИВ/Work-3')
            s.wait('2/33')
            s.wait('work-30')
            s.wait('work-31')
            assert 'work-15' not in s.read(.02)
            s.send('x\r')
            s.wait('Ничего не найдено')
            s.send('\x7f')
            s.wait('2/33')
            s.send('\x15')
            s.wait('33/33')
            s.send('\x1b[200~WORK-3\x1b[201~\x1b[B\r')
            s.wait('file-31.py')
            s.send(' o\x1b[B\rwork-09')
            s.wait('1/33')
            s.send('\x1b[<0;4;3M')
            s.wait('file-9.py')
            saved = json.loads(history.read_text())
            assert len(saved) == 33 and saved[:2] == [paths[9], paths[31]]
            s.send(' owork-27\t')
            s.wait('file-27.py')
        elif what == 'projects':
            click = lambda row: f'\x1b[<0;4;{row}M\x1b[<0;4;{row}m'
            other = root / 'другой проект'
            other.mkdir()
            (other / 'local.py').write_text('pass')
            history = root.parent / '.config/ide/projects.json'
            s.send(' o\rДРУГ')
            s.wait('Поиск / путь')
            s.wait('▸ другой проект')
            assert '▸ src' not in s.read(.02).split('Поиск / путь')[-1]
            s.send('\x1b[C')
            assert '▸ другой проект' in s.read(.02)
            s.send('\t')
            s.wait('(другой проект)')
            s.send('\x1b o\t')
            s.wait('Tab в папку')
            s.send('\x1b')
            s.send(click(1))
            s.wait('Open project')
            s.wait('Projects')
            s.send(click(2))
            s.wait('Открыть эту папку')
            s.send(click(5))  # src
            s.wait('(src)')
            s.send(click(3))
            s.wait('main.rs')
            s.send(' ffmain.rs\ri// edit\x1b')
            s.send(' o\r../другой проект\r')
            s.wait('Сохранить правки')
            s.send('n')
            s.wait('// edit')
            assert (root / 'src/main.rs').read_text().startswith('fn main')
            s.send(f' o\r\x1b[200~{other}\x1b[201~\ry')
            s.wait('local.py')
            assert (root / 'src/main.rs').read_text().startswith('// edit')
            assert json.loads(history.read_text()) == [
                str(other.resolve()), str((root/'src').resolve()), str(root.resolve())]
            s.close()
            s = Session(root)
            s.send(click(1)+click(3))
            s.wait(str(other.resolve()))
            s.send(click(4))
            s.wait('local.py')
            assert json.loads(history.read_text()) == [
                str(other.resolve()), str(root.resolve()), str((root/'src').resolve())]
            s.send(' o\rnonexistent\r')
            s.wait('nonexistent')
            s.wait('local.py')
            s.send(' o\x1b[B\r\r')
            s.wait('demo.py')
        elif what == 'sessions':
            demo = root/'demo.py'
            rust = root/'src/main.rs'
            s.send(' ffdemo.py\rjll db ffmain.rs\rjjlllgt')
            s.wait('2:3')
            s.send(':restart\r')
            s.wait('2:3')
            assert s.starts == 2
            s.wait('●    2')
            assert s.read(.01).index('demo.py ×') < s.read(.01).index('main.rs ×')
            s.send('gt')
            s.wait('3:4')
            s.send('ggi// draft\x1b')
            s.send('gtggi# draft\x1b')
            s.send(':restart\r')
            s.wait('Сохранить все правки')
            s.send('n')
            assert s.starts == 2 and not demo.read_text().startswith('# draft')
            s.send(':restart\ry')
            s.wait('demo.py ×')
            assert s.starts == 3 and demo.read_text().startswith('# draft')
            assert rust.read_text().startswith('// draft')
            other = root.parent/'another'
            other.mkdir()
            (other/'local.py').write_text('pass')
            s.send(' o\r../another\r')
            s.wait('local.py')
            assert 'demo.py ×' not in s.read(.02)
            s.send(' fflocal.py\rll o\r../project\r')
            s.wait('demo.py ×')
            s.wait('main.rs ×')
            s.send(' o\r../another\r')
            s.wait('local.py ×')
            s.wait('1:3')
            s.send(':restart\r')
            s.wait('local.py ×')
            assert s.starts == 4
            s.send(' o\r../project\r')
            s.wait('demo.py ×')
            s.send('A saved\x1b')
            s.close(keys=':qa\rs')
            assert demo.read_text().splitlines()[0].endswith(' saved')
            s = Session(root)
            s.wait('demo.py ×')
            s.wait('main.rs ×')
            s.send('gt q')
            s.close()
            s = Session(root)
            s.wait('demo.py ×')
            assert 'main.rs ×' not in s.read(.02)
            s.send('i# draft\x1b')
            demo.write_text('external change\n')
            s.send(':restart\ry')
            s.wait('Файл изменён извне')
            assert s.starts == 1 and demo.read_text() == 'external change\n'
            s.close()
            demo.unlink()
            s = Session(root)
            s.wait('FILES')
            assert 'demo.py ×' not in s.read(.02)
        elif what == 'fonts':
            def images():
                import base64
                tiles = re.findall(rb'\x1b\[(\d+);(\d+)H\x1b\]1337;File=inline=1;'
                                   rb'width=(\d+);height=(\d+);preserveAspectRatio=0:([^\x07]+)\x07',
                                   s.screen)
                result = {}
                for y, x, cols, rows, payload in tiles:
                    png = base64.b64decode(payload, validate=True)
                    assert png.startswith(b'\x89PNG\r\n\x1a\n')
                    assert int.from_bytes(png[16:20], 'big') == int(cols)*20
                    assert int.from_bytes(png[20:24], 'big') == int(rows)*40
                    result[int(x), int(y)] = png
                return result

            def rendered(keys, expected):
                s.screen = b''
                s.send(keys)
                end = time.monotonic() + 6
                while time.monotonic() < end:
                    if expected.encode() in s.screen and b'\x1b[?2026l' in s.screen:
                        return
                    s.read(.03)
                raise AssertionError((expected, s.screen[:140], s.screen[-90:]))

            rendered(' ffdemo.py\r', 'number')
            before = images()
            assert (32, 3) in before and (1, 2) not in before
            config = json.loads(settings.read_text())
            config['fonts'].update(editor={'size': 18}, explorer={'family': 'Monaco'})
            settings.write_text(json.dumps(config))
            rendered(':reload\r', 'Настройки загружены')
            after = images()
            assert (1, 2) in after and after[32, 3] != before[32, 3]
            rendered(drag(40, 3, 45, 3), 'Скопировано в буфер обмена')
            assert clipboard.read_text() == 'number'
            config['fonts'] = {}
            settings.write_text(json.dumps(config))
            s.send('\x1b:reload\r', .5)
            s.wait('Настройки загружены')
            assert b'\x1b]1337;' not in s.screen
            s.send(':settings\r')
            assert set(json.loads(settings.read_text())['fonts']) == {'editor','explorer','git','terminal','docker'}
        elif what == 'docker':
            s.send(' ffdemo.py\r D')
            s.wait('DOCKER')
            s.wait('Docker недоступен')
            s.send('r')
            s.wait('Повторить')
            s.send(' D')
            s.wait('NORMAL')
            s.send(' D')
            s.wait('PANEL')
            s.send(drag(32, 21, 40, 21))
            s.wait('Размеры сохранены')
            config = json.loads(settings.read_text())
            assert config['layout']['docker_containers_width'] == 40
            config['docker'].update(enabled=False, auto_start=True)
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            s.wait('Настройки загружены')
            assert 'DOCKER' not in s.read(.02) and 'OUTPUT' not in s.read(.02)
            s.send(' ro')
            s.wait('OUTPUT')
            assert 'DOCKER' not in s.read(.02)
            # The former Docker tab is now part of the resize handle.
            s.send(drag(54, 23, 54, 20))
            s.wait('Размеры сохранены')
            config = json.loads(settings.read_text())
            assert config['layout']['output_height'] == 15
            s.send(':docker\r')
            s.wait('Docker выключен')
            assert 'DOCKER' not in s.read(.02)
            config['docker'].update(enabled=True, auto_start=False)
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            s.wait('DOCKER')
            s.send('\x1b[<0;54;20M\x1b[<0;54;20m')
            s.wait('Docker недоступен')
            s.send(' h')
            s.wait('Первые шаги')
            config['docker']['enabled'] = False
            settings.write_text(json.dumps(config))
            s.send(':reload\r\x1b')
            s.wait('NORMAL')
            assert 'DOCKER' not in s.read(.02)
            s.send(':settings\r')
            config = json.loads(settings.read_text())
            assert config['docker']['enabled'] is False
            assert config['docker']['log_tail'] == 200
            s.send('gg/"enabled": false\r' + 'l'*11 + 'xxxxxitrue\x1b\x13')
            s.wait('Сохранено')
            assert json.loads(settings.read_text())['docker']['enabled'] is True
            s.send(' ro')
            s.wait('DOCKER')
            s.send(' D D')
            s.wait('Docker недоступен')
            s.send('gg/"enabled": true\r' + 'l'*11 + 'xxxxifalse\x1b\x13')
            s.wait('Сохранено')
            assert json.loads(settings.read_text())['docker']['enabled'] is False
            assert 'DOCKER' not in s.read(.02) and 'OUTPUT' not in s.read(.02)
        elif what == 'paging':
            (root/'pages.txt').write_text('\n'.join(f'line{i:03}' for i in range(1, 86)))
            s.send(' ffpages.txt\r')
            s.wait('line032')
            up, down = '\x1b[5~', '\x1b[6~'
            s.send('ll' + down)
            s.wait('33:3')
            assert 'line033' in s.read(.02) and 'line032' not in s.read(.02)
            assert b'\x1b[3;42H\x1b[?25h' in s.screen
            s.send('v' + up)
            s.wait('VISUAL')
            s.wait('1:3')
            s.send('\x1bi\x1b[6;1~')
            s.wait('INSERT')
            s.wait('33:3')
            s.send('\x1b[5;1~\x1b')
            s.wait('1:3')
            # With OUTPUT open, the 36-row terminal has 20 rows of code.
            s.send(' ro ro' + down)
            s.wait('21:3')
            assert 'line021' in s.read(.02) and 'line020' not in s.read(.02)
            s.send(' ro' + up)
            s.wait('PANEL')
            assert 'line021' in s.read(.02) and 'line020' not in s.read(.02)
            s.send(' ro' + up)
            s.wait('1:3')
        elif what == 'scrollbar':
            cursor, track, change = '#87AFFF', '#4E4E4E', '#FFAF5F'
            file = root/'demo.py'
            file.write_text('\n'.join(f'value_{i} = 1' for i in range(94)))
            s.send(' ffdemo.py\r')
            s.wait('Python  UTF-8')
            def cell(row, fg, glyph, bg=234, x=38):
                return f'\x1b[{row};{x}H\x1b[38;{sgr(fg)};48;{sgr(bg)}m{glyph}'.encode()
            assert cell(3, cursor, '█') in s.screen
            assert cell(34, track, '│') in s.screen
            s.send(drag(38, 3, 38, 34))
            s.wait('94:1')
            assert cell(34, cursor, '█') in s.screen
            s.send('\x1b[<0;38;13M\x1b[<0;38;13m')
            s.wait('31:1')
            assert b'\x1b[19;40H\x1b[?25h' in s.screen
            s.send('A#\x1b')
            assert cell(13, change, '▌', cursor) in s.screen
            s.send('\x13gg')
            assert cell(13, change, '┃') in s.screen
            s.send('ugg')
            assert cell(13, track, '│') in s.screen
            s.send('\x12gg')
            assert cell(13, change, '┃') in s.screen
            # Nine consecutive edits must stay beside the code in a 32-row editor.
            (root/'short.txt').write_text('\n'.join(['old'] * 9))
            s.send(' ffshort.txt\r')
            s.wait('short.txt')
            s.send(':s/old/new/f\rgg')
            assert cell(3, change, '▌', cursor) in s.screen
            assert all(cell(row, change, '┃') in s.screen for row in range(4, 12))
            assert all(cell(row, track, '│') in s.screen for row in range(12, 35))
            s.send(drag(38, 3, 38, 8))
            s.wait('6:1')
            assert cell(8, change, '▌', cursor) in s.screen
            termios.tcsetwinsize(s.slave, (12, 124))
            s.send('G')
            assert cell(10, change, '▌', cursor) in s.screen
            termios.tcsetwinsize(s.slave, (36, 124))
            s.send('G')
            assert cell(11, change, '▌', cursor) in s.screen
            assert b'\x1b[11;40H\x1b[?25h' in s.screen
            s.send('u q')
            assert cell(13, change, '┃') in s.screen
            # A six-digit line number uses the next gutter cell.
            (root/'large.txt').write_text('\n' * 99_999 + 'last')
            s.send(' fflarge.txt\r')
            s.wait('large.txt')
            assert cell(3, cursor, '█', x=39) in s.screen
            s.send(drag(39, 3, 39, 34))
            s.wait('100000:1')
            assert cell(34, cursor, '█', x=39) in s.screen
            assert b'\x1b[19;41H\x1b[?25h' in s.screen
            s.send(' q')
            assert cell(13, change, '┃') in s.screen
            config = json.loads(settings.read_text())
            config['scrollbar'] = {'change_color': 205, 'cursor_color': 111}
            config['git_colors'] = {'staged': 78, 'untracked': 9}
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            assert cell(13, 205, '┃') in s.screen
            s.send(':settings\r')
            config = json.loads(settings.read_text())
            assert config['scrollbar']['show_errors'] is True
            assert config['scrollbar']['change_color'] == '#FF5FAF'
            assert config['git_colors'] == {'staged': '#5FD787', 'unstaged': '#FF8700', 'untracked': 9}
            s.send(':s/#87AFFF/#1a2B3c/f\r\x13')
            s.wait('Сохранено')
            s.send(' q')
            assert cell(3, '#1a2B3c', '█') in s.screen
            assert cell(13, '#FF5FAF', '┃') in s.screen
            config['scrollbar'].update(cursor_color=123, show_changes=False)
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            assert cell(3, 123, '█') in s.screen and cell(13, track, '│') in s.screen
            s.send(' e eG')
            assert cell(34, 123, '█', x=7) in s.screen
            config['scrollbar']['enabled'] = False
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            assert cell(34, 123, '█', x=7) not in s.screen and cell(3, track, '│', x=7) not in s.screen
            assert file.read_text().splitlines()[30] == 'value_30 = 1#'
        elif what == 'indent-guides':
            def guides(color='#555A70'):
                pattern = (r'\x1b\[(\d+);(\d+)H\x1b\[38;' + sgr(color) + r';48;5;\d+m│').encode()
                return {(int(y), int(x)) for y, x in re.findall(pattern, s.screen)}

            file = root/'demo.py'
            original = 'def f():\n    if n:\n        return n\n\n    return 0\nend\n' + 'x'*86
            file.write_text(original)
            s.send(' ffdemo.py\r')
            s.wait('Python  UTF-8')
            assert guides() == {(4, 40), (5, 40), (5, 44), (6, 40), (7, 40)}, guides()
            s.send('jj0vlll')
            s.wait('VISUAL')
            assert (5, 40) not in guides() and (5, 44) in guides()
            s.send('\x1b0Vy')
            s.wait('Скопировано в буфер обмена')
            assert clipboard.read_text() == '        return n'
            s.send('G$')
            assert guides() == {(5, 42)}, guides()
            s.send('gg/    if n\r')
            assert (4, 40) not in guides() and (5, 40) in guides()
            s.send('\x1b:settings\r')
            assert json.loads(settings.read_text())['indent_guides'] == {
                'enabled': True, 'step': 'auto', 'color': '#555A70'}
            s.send(':s/#555A70/#1278AB/f\r:s/"step": "auto"/"step": 2/f\r\x13')
            s.wait('Сохранено')
            s.send(' q')
            s.wait('Python  UTF-8')
            assert not guides() and (5, 46) in guides('#1278AB')
            assert file.read_text() == original
            config = json.loads(settings.read_text())
            config['indent_guides']['step'] = 'tab_size'
            config.update(tab_size=3, max_line_length=3)
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            s.wait('Настройки загружены')
            assert (5, 40) in guides('#1278AB') and (5, 43) not in guides('#1278AB')
            assert '\x1b[5;43H\x1b[38;5;240;48;5;234m│'.encode() in s.screen
            config['indent_guides']['enabled'] = False
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            assert not guides('#1278AB')
            config.pop('indent_guides')
            config['max_line_length'] = 0
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            for name, lang in [
                ('code.rs', 'Rust'), ('code.c', 'C'), ('code.go', 'Go'), ('code.toml', 'TOML'),
                ('code.json', 'JSON'), ('code.yml', 'YAML'), ('Dockerfile', 'Dockerfile'),
                ('compose.yaml', 'Docker Compose'), ('code.sql', 'SQL'), ('code.pgsql', 'PostgreSQL'),
                ('code.mongo', 'MongoDB'), ('code.md', 'Markdown'), ('code.txt', 'Text'),
            ]:
                # The last line has spaces *after* its first 85 columns, at the wrap boundary.
                body = 'outer\n  inner\n    value\n' if lang != 'Go' else 'outer\n\tinner\n\t\tvalue\n'
                (root/name).write_text(body + 'x'*85 + '    more')
                s.send(f' ff{name}\r')
                s.wait(f'{lang}  UTF-8')
                assert guides() == {(4, 40), (5, 40), (5, 44 if lang == 'Go' else 42)}, (name, guides())
        elif what == 'ruler':
            file = root/'demo.py'
            original = '\t界abCD\n123456界9\n\t\tq\n' + 'v'*90 + '\n' + 'z'*110
            file.write_text(original)
            s.send(' ffdemo.py\r')
            s.wait('Python  UTF-8')
            # Code starts in terminal column 40. An old settings file uses 80.
            def guide(row, column):
                return f'\x1b[{row};{column}H\x1b[38;5;240;48;5;234m│'.encode()
            assert guide(8, 120) in s.screen
            s.send(':settings\r')
            assert json.loads(settings.read_text())['max_line_length'] == 80
            s.send(':s/"max_line_length": 80/"max_line_length": 7/f\r\x13')
            s.wait('Сохранено')
            assert json.loads(settings.read_text())['max_line_length'] == 7
            s.send(' q')
            s.wait('Python  UTF-8')
            assert guide(8, 47) in s.screen and guide(5, 47) in s.screen
            assert b'\x1b[3;47H\x1b[38;5;189;48;5;238mb' in s.screen
            assert re.search(rb'\x1b\[4;46H\x1b\[38;5;\d+;48;5;238m' + '界'.encode(), s.screen)
            s.send('lllv')
            assert b'\x1b[3;47H\x1b[38;5;189;48;5;24mb' in s.screen
            s.send('\x1b/ab\r')
            assert b'48;5;215mab' in s.screen
            s.send('\x1bjjj$')
            assert guide(8, 41) in s.screen
            s.send('G$')
            assert b'38;5;240;' not in s.screen
            s.send('gg')
            assert guide(8, 47) in s.screen
            config = json.loads(settings.read_text())
            config['max_line_length'] = 0
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            s.wait('Настройки загружены')
            assert b'38;5;240;' not in s.screen and b'48;5;238m' not in s.screen
            assert file.read_text() == original
        elif what == 'settings':
            assert json.loads(settings.read_text())['tab_size'] == 2
            s.send(' ffdemo.py\ri\t#\x1b:w\r')
            assert (root/'demo.py').read_text().startswith('  #')
            s.send(':settings\r/tab_size\r')
            s.wait('"tab_size": 2')
            s.send('ggi!\x1b:w\r')
            s.wait('settings.json ·')
            assert json.loads(settings.read_text())['tab_size'] == 2
            s.send('u/tab_size\r$hhxi6\x1b:w\r')
            assert json.loads(settings.read_text())['tab_size'] == 6
            s.send(' qi\t#\x1b:w\r')
            assert (root/'demo.py').read_text().startswith('  #      #')
            s.send(' ,i!\x1b')
            s.send(' z\x1b[C\r')
            s.wait('Сначала сохраните правки в settings.json')
            assert json.loads(settings.read_text())['layout']['sidebar_width'] is None
            s.send(' qy')
            settings.write_text('{"tab_size": 3, "custom": true, "layout": {"sidebar_width": 40}}')
            s.send(':reload\r z')
            s.wait('Дерево 40')
            s.send('\x1b[C\r')
            s.wait('Размеры сохранены')
            assert json.loads(settings.read_text()) == {
                'tab_size': 3, 'custom': True, 'layout': {'sidebar_width': 41}}
            settings.write_text('{invalid')
            s.send(' z\x1b[D\r')
            s.wait('settings.json ·')
            assert settings.read_text() == '{invalid'
        elif what == 'resize':
            s.send(' ffdemo.py\r')
            s.send(drag(31, 4, 38, 4))
            s.wait('Размеры сохранены')
            s.send(' ro ro')
            s.send(drag(70, 23, 70, 20))
            data = json.loads(settings.read_text())
            assert data['layout']['sidebar_width'] == 38
            assert data['layout']['output_height'] == 15
            s.send(' z\x1b[D\x1b[B')
            s.wait('Дерево 37')
            s.wait('Высота 14')
            s.send('\x1b')
            assert json.loads(settings.read_text()) == data
            s.send(' z\x1b[C\x1b[A\r')
            s.wait('Размеры сохранены')
            s.send(' h')
            s.send(drag(60, 4, 60, 16))
            assert json.loads(settings.read_text())['layout']['help_height'] == 19
            s.send('\x1b')
            s.close()
            s = Session(root)
            s.send(' ro ro z')
            s.wait('Дерево 39')
            s.wait('Высота 16')
            s.send('\x1b')
            s.send(' h z')
            s.wait('Высота 19')
            s.send('\x1b\x1b')
            termios.tcsetwinsize(s.slave, (12, 48))
            s.send(' z')
            s.wait('Дерево 22')
            s.wait('Высота 6')
            s.send('\x1b')
            termios.tcsetwinsize(s.slave, (36, 124))
            s.send(' z')
            s.wait('Дерево 39')
            s.wait('Высота 16')
            s.send('\x1b:layout-reset\r')
            s.wait('Автоматические размеры восстановлены')
            assert all(v is None for v in json.loads(settings.read_text())['layout'].values())
        elif what == 'help-search':
            s.send(' h/MeRgE')
            s.wait('Поиск HELP')
            s.wait('Merge · как объединить ветки')
            s.wait('merge origin/master → feature/login')
            s.send('\x1b[B')
            s.wait('  2/')
            s.send('\x1b[A\r')
            s.wait('n/N далее/назад')
            s.send('n')
            s.wait('2/')
            s.send('N')
            s.wait('Merge · как объединить ветки')
            s.send('\x06РЕБЕЙЗ')
            s.wait('Rebase · перенос коммитов')
            s.send('\x15чери пик')
            s.wait('Cherry-pick · перенести один коммит')
            s.send('\x15конфликты')
            s.wait('Конфликты · как разрешить конфликт')
            s.send('\x15неттакогораздела')
            s.wait('Нет совпадений')
            s.send('\x1b')
            s.wait('Merge · как объединить ветки')
            s.send('\x1b[<0;119;5M')
            s.wait('Поиск HELP')
            s.send('revert\r')
            s.wait('Revert · отменить изменения коммита')
            s.send('/\x1b[200~max_line_length\x1b[201~')
            s.wait('max_line_length')
            s.send('\r')
            s.wait('n/N далее/назад')
            s.send('\x1b')
            s.wait('FILES')
        elif what == 'help':
            s.send(':help\r')
            s.wait('Первые шаги')
            s.wait('Space f f')
            s.send('\x1b[F')
            s.wait(':layout-reset')
            s.wait('max_line_length')
            s.wait('"sidebar_width": 30')
            s.wait('"debug_variables_width": 45')
            s.wait('debugpy_adapter')
            s.send('\x1b[5~')
            s.wait('Размеры панелей')
            s.send('\x1b[5~')
            s.wait('Go to Definition')
            s.wait('Space p r')
            s.wait('журнале DEBUG')
            s.send('\x1b[C')
            s.wait('От правки до отправки коммита')
            s.wait('Space g i / i')
            s.wait('Space g t')
            s.wait('3 gg a')
            s.wait('git_files_width')
            s.send('\x1b[6~')
            s.wait('Что означают статусы')
            s.wait('x · Откатить')
            s.wait('layout.diff_left_width')
            s.send('\x1b[F')
            s.wait('История коммитов')
            s.wait('Space g r / R')
            s.send('\x1b[<0;4;5M')
            s.wait('Первые шаги')
            s.send('\x1b[<0;13;5M')
            s.wait('От правки до отправки коммита')
            termios.tcsetwinsize(s.slave, (12, 48))
            s.wait('Строки 1–5')
            s.send('\x1b[F')
            s.wait('списку коммитов')
            assert re.search(r'Строки \d+–(\d+) из \1\b', s.read(.02))
            s.send('\x1b[D')
            s.wait('Первые шаги')
            s.send('\x1b[F')
            s.wait('tab_size')
            s.send('\x1b[H')
            s.wait('Первые шаги')
            s.send('\x1b')
            s.wait('FILES')
        elif what == 'code-tools':
            file = root/'demo.py'
            file.write_text('import os\nclass Demo:\n    def work(self):\n        number = 1\n        return 2\n')
            s.send(' ffdemo.py\r')
            s.wait('Нет обращений в файле · импорт os')
            s.send(']f')
            s.wait('3:5')
            s.send('[c')
            s.wait('2:1')
            s.send(']fj')
            s.wait('переменная number')
            assert re.search(rb'38;5;103;48;5;235mnumber', s.screen)
            s.send('O# above\x1b')
            s.send('jo# below\x1b')
            s.send('kVjJ\x13')
            s.wait('VISUAL')
            assert file.read_text().splitlines()[-4:] == [
                '        # above', '        return 2', '        number = 1', '        # below']
            s.send('K\x1b')
            s.send(':s/number/value/f\r')
            s.wait('Замен в файле · 1')
            s.send('u\x13')
            assert 'number = 1' in file.read_text()
            s.send(':s/number/value/p\r')
            s.wait('Записать? [y/N] · замен 3 · файлов 2')
            s.wait('src/main.rs')
            s.send('y')
            s.wait('несохранённых вкладок 0')
            assert 'value = 1' in file.read_text()
            assert 'let value = 42;' in (root/'src/main.rs').read_text()
            (root/'models.py').write_text(
                'from django.db import models\n'
                'MAX_SIZE = 64\n'
                'UNUSED_SIZE = 32\n'
                'class Product(models.Model):\n'
                '    title = models.CharField(max_length=MAX_SIZE)\n'
                '    def render(self):\n'
                '        title = 42\n'
                '        return self.title\n')
            s.send(' ffmodels.py\rjj')
            s.wait('константа UNUSED_SIZE')
            s.send('jj')
            s.wait('5:1')
            assert 'Нет обращений' not in s.read(.02)
            s.send('jj')
            s.wait('переменная title')
        elif what == 'rust-derive':
            file = root/'src/main.rs'
            file.write_text('struct Demo;\nfn main() {}\n')
            s.send(' ffmain.rs\rO#[der')
            s.wait('std derive(…)')
            s.send('\r')
            s.wait('#[derive()]')
            s.wait('std Debug')
            s.send('Deb')
            s.wait('std Debug')
            assert 'var Demo' not in s.read(.01)
            s.send('\r, ')
            s.wait('std Clone')
            assert 'std Debug' not in s.read(.01)
            s.send('Cl\r)]\x1b:w\r')
            assert file.read_text() == '#[derive(Debug, Clone)]\nstruct Demo;\nfn main() {}\n'
        elif what == 'go-syntax':
            file = root/'main_test.go'
            body = ('package main\nimport "fmt"\nfunc example() {\n'
                    '    var count int = 42 // число\n'
                    '    fmt.Println(`текст\n// внутри строки`, count)\n}\n')
            file.write_text(body)
            s.send(' ffmain_test.go\r')
            s.wait('Go  UTF-8')
            s.wait('// внутри строки`, count)')
            for color, token in [(141, 'package'), (111, 'example'), (117, 'int'),
                                 (215, '42'), (103, '// число'), (111, 'Println'),
                                 (150, '// внутри строки`')]:
                pattern = fr'38;5;{color};48;5;\d+m'.encode() + re.escape(token.encode())
                assert re.search(pattern, s.screen), token
            s.send('\x1f\x13')
            assert file.read_text() == '// ' + body
            s.send('gcc\x13')
            assert file.read_text() == body
            s.send('Gifu')
            s.wait('key func')
            s.send('\x1b:e!\rGifmt.')
            s.wait('var Println')
            s.send('\x1b:e!\r')
        elif what == 'database':
            for name, lang, marker, line, colors in [
                ('query.sql', 'SQL', '--', "SeLeCt count(*) FROM users WHERE id = 42; -- note",
                 [(141, 'SeLeCt'), (111, 'count'), (215, '42'), (103, '-- note')]),
                ('report.pgsql', 'PostgreSQL', '--', "SELECT $1::jsonb ->> 'имя' AS name",
                 [(215, '$1'), (117, '::'), (117, 'jsonb'), (117, '->>'), (150, "'имя'")]),
                ('users.mongodb.js', 'MongoDB', '//', 'db.users.aggregate([{ $match: { age: { $gt: 18 } } }])',
                 [(141, 'db'), (111, 'aggregate'), (141, '$match'), (117, 'age'), (141, '$gt')]),
                ('pipeline.mongo.json', 'MongoDB', '//', '[{"$group": {"_id": "$city"}}]',
                 [(141, '"$group"'), (117, '"_id"'), (117, '"$city"')]),
            ]:
                file = root/name
                file.write_text(line + '\n')
                s.send(f' ff{name}\r')
                s.wait(f'{lang}  UTF-8')
                s.wait(line)
                for color, token in colors:
                    pattern = fr'38;5;{color};48;5;\d+m'.encode() + re.escape(token.encode())
                    assert re.search(pattern, s.screen), (name, token)
                s.send('\x1f\x13')
                assert file.read_text() == f'{marker} {line}\n'
                s.send('gcc\x13')
                assert file.read_text() == line + '\n'
        elif what == 'docker-syntax':
            for name, lang, body, colors in [
                ('Dockerfile', 'Dockerfile',
                 'FROM python:${TAG} AS build\nCOPY --from=build /src /app\nRUN echo "$HOME"\n',
                 [(141, 'FROM'), (150, 'python:'), (215, '${TAG}'), (141, 'AS'),
                  (111, 'build'), (117, '--from'), (215, '$HOME')]),
                ('api.Dockerfile', 'Dockerfile',
                 'from alpine\nENV PORT=8080\n# инструкция\n',
                 [(141, 'from'), (117, 'PORT'), (103, '# инструкция')]),
                ('compose.yaml', 'Docker Compose',
                 'services:\n  app:\n    image: api:${TAG:-latest}\n    ports: ["8080:80"]\n',
                 [(141, 'services'), (117, 'app'), (141, 'image'), (215, '${TAG:-latest}'),
                  (141, 'ports'), (150, '"8080:80"')]),
                ('docker-compose.override.yml', 'Docker Compose',
                 'services:\n  db:\n    environment:\n      URL: "$DB_URL" # dev\n',
                 [(141, 'environment'), (117, 'URL'), (215, '$DB_URL'), (103, '# dev')]),
            ]:
                file = root/name
                file.write_text(body)
                s.send(f' ff{name}\r')
                s.wait(f'{lang}  UTF-8')
                s.wait(f'NORMAL {name}')
                for color, token in colors:
                    pattern = fr'38;5;{color};48;5;\d+m'.encode() + re.escape(token.encode())
                    assert re.search(pattern, s.screen), (name, token)
                s.send('\x1f\x13')
                assert file.read_text() == '# ' + body
                s.send('gcc\x13')
                assert file.read_text() == body
        elif what == 'yaml':
            for name in ['config.yml', 'deploy.yaml']:
                file = root/name
                file.write_text('services:\n  - port: 8080 # local\n    name: "api#1"\n')
                s.send(f' ff{name}\r')
                s.wait('YAML  UTF-8')
                for color, token in [(117, 'services'), (117, 'port'), (215, '8080'),
                                     (103, '# local'), (150, '"api#1"')]:
                    assert re.search(fr'38;5;{color};48;5;\d+m{token}'.encode(), s.screen)
                s.send('j\x1f\x13')
                assert file.read_text().splitlines()[1] == '  # - port: 8080 # local'
                s.send('gcc\x13')
                assert file.read_text().splitlines()[1] == '  - port: 8080 # local'
        elif what == 'words':
            file = root/'demo.py'
            file.write_text('первое user_id = value\nsecond_word\n')
            s.send(' ffdemo.py\rw')
            s.wait('1:8')
            s.send('w')
            s.wait('1:16')
            s.send('bllviw')
            s.wait('VISUAL')
            assert re.search(rb'48;5;24muser_id\x1b', s.screen)
            s.send('y$p\x13')
            s.wait('Сохранено')
            assert file.read_text().startswith('первое user_id = valueuser_id\n')
            s.send('u0vw')
            s.wait('VISUAL')
            s.wait('1:8')
            s.send('b')
            s.wait('VISUAL')
            s.wait('1:1')
            s.send('\x1b')
            s.send('wviwd\x13')
            assert file.read_text().startswith('первое  = value\n')
            s.send('u0wwww')
            s.wait('2:1')
            s.send('b')
            s.wait('1:18')
            file.write_text('life()\nnext\n')
            s.send(':e!\rve')
            s.wait('VISUAL')
            s.wait('1:4')
            s.send('yP\x13')
            assert file.read_text() == 'life()\nlife\nnext\n'
            s.send('u\x13')
            assert file.read_text() == 'life()\nnext\n'
            s.send('0de\x13')
            assert file.read_text() == '()\nnext\n'
            s.send('u\x13')
            assert file.read_text() == 'life()\nnext\n'
            s.send('0ve\x1b[57:40;2;40u\x13')
            s.wait('Сохранено')
            assert file.read_text() == '(life)()\nnext\n'
            settings.write_text('{"surround_selection":false}')
            s.send(':reload\ru0ve(\x13')
            assert file.read_text() == 'life()\nnext\n'
        elif what == 'enter':
            # Exercise Enter beyond both the ruler and the visible editor width.
            prefix = 'Длинная строка ' * 8
            for name, line, check in [
                ('example.py', f'message = f"{prefix}{{1 + 2}} конец"',
                 f'assert message == "{prefix}3 конец"'),
                ('example.rs', f'fn main() {{ let message = "{prefix}3 конец";',
                 f'assert_eq!(message, "{prefix}3 конец"); }}'),
            ]:
                file = root/name
                original = line + '\n' + check + '\n'
                file.write_text(original)
                s.send(f' ff{name}\r')
                s.wait(name + ' ×')
                s.send('A' + '\x1b[D' * (6 if name.endswith('.py') else 7))
                s.send('\r\x13')
                s.wait('Сохранено')
                assert len(file.read_text().splitlines()) == 3, file.read_text()
                if name.endswith('.py'):
                    subprocess.run([sys.executable, file], check=True)
                else:
                    binary = root/'assert-string'
                    subprocess.run(['rustc', file, '-o', binary], check=True)
                    subprocess.run([binary], check=True)
                s.send('\x1b')
                s.send('u\x13')
                assert file.read_text() == original
        elif what == 'line-edit':
            file = root/'demo.py'
            original = file.read_text()
            s.send(' ffdemo.py\r')
            s.send(':%d\r')
            assert file.read_text() == original
            s.send(':w\r')
            assert file.read_bytes() == b''
            s.send('u\x13')
            assert file.read_text() == original
            s.send('ldh\x13')
            assert file.read_text() == original[1:]
            s.send('udl\x13')
            assert file.read_text() == 'n' + original[2:]
            s.send('u0dj\x13')
            assert file.read_text() == 'number = 42\nprint("result", result)\n'
            s.send('p\x13')
            assert file.read_text() == original
            s.send('dk\x13')
            assert file.read_text() == original.split('\n', 1)[1]
            s.send('ugg\x13')
            assert file.read_text() == original
            s.send('viwr')
            s.wait('Нажмите символ для замены')
            s.send('я\x13')
            assert file.read_text().startswith('я = 42\n')
            s.send('u0viw~\x13')
            assert file.read_text().startswith('NUMBER = 42\n')
            s.send('~\x13')
            assert file.read_text() == original
            s.send('\x1b0e\x1b[13;2u\x13')
            assert file.read_text().startswith('number\n = 42\n')
            s.send('u0li\x1b[27;2;13~\x13')
            assert file.read_text().startswith('n\number = 42\n')
            s.send('\x1bu0\x13')
            assert file.read_text() == original
            s.send('vj\x1f\x13')
            s.wait('VISUAL')
            assert file.read_text() == '# number = 42\n# result = number+1\nprint("result", result)\n'
            s.send('\x1b[47;5u\t\x13')
            assert file.read_text().startswith('    number = 42\n    result =')
            s.send('\x1b[Z\x13')
            assert file.read_text() == original
            s.send('\x1b')
            s.send('>>\x13')
            assert file.read_text().startswith('number = 42\n    result')
            s.send('<<\x1b[1;2A>\x13')
            assert file.read_text().startswith('    number = 42\n    result =')
            s.send('<\x1b')
            s.send(drag(42, 3, 43, 5))
            s.wait('Скопировано в буфер обмена')
            s.wait('VISUAL')
            s.send('\x1f\x13')
            assert all(line.startswith('# ') for line in file.read_text().splitlines())
            s.send('u\x13')
            assert file.read_text() == original
            s.send(' ffmain.rs\rj\x1f\x13')
            assert (root/'src/main.rs').read_text().splitlines()[1] == ' // let number = 42;'
            s.send('gcc\x13')
            assert (root/'src/main.rs').read_text().splitlines()[1] == ' let number = 42;'
        elif what == 'auto-pairs':
            file = root/'demo.py'
            file.write_text('')
            s.send(' ffdemo.py\riprint(')
            s.wait('print()')
            s.wait('1:7')
            s.send('[{"')
            s.wait('print([{""}])')
            s.send('ключ": \'данные')
            s.wait('print([{"ключ": \'данные\'}])')
            s.send("'}])\x13")
            assert file.read_text() == """print([{"ключ": 'данные'}])"""
            s.send('\r{\r')
            s.wait('3:5')
            s.send('(\x7f\x1b[200~[\x1b[201~\x13')
            assert file.read_text().endswith('\n{\n    [\n}')
            s.send('\x1b')
            rust = root/'src/main.rs'
            rust.write_text('')
            s.send(' ffmain.rs\rilet list: Vec<')
            s.wait('Vec<>')
            s.send('Option<')
            s.wait('Vec<Option<>>')
            s.send('u8>> = Vec::new();\x13')
            assert rust.read_text() == 'let list: Vec<Option<u8>> = Vec::new();'
            s.send('\rif list.len() < 3 && 1<<2 == 4 {}\x13')
            assert rust.read_text().endswith('if list.len() < 3 && 1<<2 == 4 {}')
            s.send('\x1b')
        elif what in ('c', 'c-dap'):
            file = root/'src/test file.c'
            original = file.read_text()
            s.send(' fftest file.c\r')
            s.wait('C  UTF-8')
            s.send(':4\ronu')
            s.wait('var number')
            s.send('\x1b:e!\r:4\rore')
            s.wait('key return')
            s.send('\x1b:e!\r:4\rA // unsaved\x1b:fmt\r')
            s.wait('Файл отформатирован')
            s.wait('number = BASE * 2; // unsaved')
            assert file.read_text() == original
            s.send('u')
            s.wait('number=BASE*2; // unsaved')
            s.send(':e!\r rr')
            s.wait('exit code 0', 12)
            s.wait('value=42')
            assert not (root/'a.out').exists() and not (root/'src/a.out').exists()
            if what == 'c-dap':
                s.send(':5\r db dd')
                s.wait('LOCALS', 30)
                s.wait('number = 42')
                s.send(' dc')
                s.wait('exit code 0', 10)
            s.send(':4\rA invalid_name;\x1b rr')
            s.wait('exit code 1', 12)
            assert 'Run C' not in s.read(.01)
        elif what == 'completion':
            s.send(' ffdemo.py\rGi')
            s.send('nu')
            s.wait('var number')
            s.send('\r = ret')
            s.wait('key return')
            s.send('\x19\x1b:w\r')
            assert (root/'demo.py').read_text().endswith('number = return')
            s.send('of"Result: {nu')
            s.wait('var number')
            s.send('\r}"\x1b:w\r')
            s.wait('Сохранено')
            assert (root/'demo.py').read_text().endswith('f"Result: {number}"')
            assert re.search(rb'38;5;150;48;5;235mf"Result: ', s.screen)
            assert re.search(rb'38;5;189;48;5;235mnumber', s.screen)
            s.send(' ffmain.rs\rGif')
            s.wait('key fn')
            s.send('\x7fi')
            s.wait('key if')
            s.send('\x7fma')
            s.wait('key match')
            s.send('\x7f\x7fle')
            s.wait('key let')
            s.send('\r res')
            s.wait('var result')
            s.send('\r = n\x00\x1b[32;5u\x1b[27;5;32~')
            s.wait('Ctrl+N / Ctrl+P')
            assert 'var number' not in s.read(.02)
            s.send('\x0e')
            s.wait('var number')
            s.send('\x05')
            s.wait('Ctrl+N / Ctrl+P')
            s.send('\x10')
            s.wait('var number')
            s.send('\r;\x1b:w\r')
            assert (root/'src/main.rs').read_text().endswith('let result = number;')
            s.send('oprintln!("Итог {re')
            s.wait('var result')
            assert 'key return' not in s.read(.01)
            s.send('\r:?}");\x1b:w\r')
            assert (root/'src/main.rs').read_text().endswith('println!("Итог {result:?}");')
            assert re.search(rb'38;5;150;48;5;235m"' + 'Итог '.encode(), s.screen)
            assert re.search(rb'38;5;189;48;5;235mresult', s.screen)
            assets = root/'src/assets'
            assets.mkdir()
            (assets/'фото 1.jpg').write_bytes(b'\xff\xd8')
            (assets/'other.png').touch()
            s.send('o"./')
            s.wait('dir assets/')
            s.send('\t')
            s.wait('file other.png')
            s.send('фо')
            s.wait('file фото 1.jpg')
            s.send('\r\x1b:w\r')
            assert (root/'src/main.rs').read_text().endswith('"./assets/фото 1.jpg"')
            s.send('o"../')
            s.wait('file demo.py')
            s.send('dem\t\x1b:w\r')
            assert (root/'src/main.rs').read_text().endswith('"../demo.py"')
            (root.parent/'pictures').mkdir()
            (root.parent/'pictures/верх.jpg').touch()
            s.send('o"../../')
            s.wait('dir pictures/')
            s.send('pic\t')
            s.wait('file верх.jpg')
            s.send('\r\x1b:w\r')
            assert (root/'src/main.rs').read_text().endswith('"../../pictures/верх.jpg"')
        elif what == 'edit':
            s.send(' ffде')
            s.send('\x1b')
            s.send(' ffdemo\r')
            s.send('i# Привет\r\x1bu\x12 w')
            assert (root/'demo.py').read_text().startswith('# Привет\n# number')
            # Undo the automatic comment continuation and split literally with Shift+Enter.
            s.send('ui\x1b[13;2u\x1bu\x12 w')
            assert (root/'demo.py').read_text().startswith('# Привет\nnumber')
            s.send('/result\r')
            s.wait('3:1')
            s.send('dd:qa\r')
            s.wait('Есть правки')
            s.send('n')
            s.send('u')
            s.send(' h')
            s.wait('Первые шаги')
            s.send('/НАВИГАЦИЯ\r')
            s.wait('НАВИГАЦИЯ · Проекты и дерево файлов')
            s.send('/Ctrl+I / Ctrl+L\r')
            s.wait('Шаг вперёд в NORMAL')
            s.send('\x1b')
        elif what == 'git-commit':
            s.send(' ffdemo.py\r gc')
            s.wait('Сообщение коммита')
            s.wait('Enter создать коммит')
            s.send('Правка')
            s.wait('MM demo.py')
            # At 124x36, the first message row sits below the right pane heading.
            assert re.search(rb'\x1b\[21;43H\x1b\[[\d;]+m' + 'Правка'.encode(), s.screen)
            assert b'\x1b[21;49H\x1b[?25h' in s.screen
            s.send('\x1b')
            s.wait('Черновик · Правка')
            s.send('\x1b[<0;55;20M\x1b[<0;55;20m')
            s.wait('Enter создать коммит')
            s.send('\x15\r')
            s.wait('Введите сообщение коммита')
            msg = 'Обновление примера ' + 'строка ' * 14 + 'конец'
            s.send(f'\x1b[200~{msg}\x1b[201~')
            s.wait('конец')
            s.send('\r')
            s.wait('Коммит создан')
            s.wait('Unstaged (1)')
            assert 'Черновик' not in s.read(.02)
            def read_git(*args):
                return subprocess.check_output(['git', *args], cwd=root).decode().strip()
            assert read_git('log', '-1', '--format=%s') == msg
            assert read_git('rev-list', '--count', 'HEAD') == '2'
            assert 'number = 77' in read_git('show', 'HEAD:demo.py')
            assert 'number = 88' in demo.read_text()
            s.send('c')
            s.wait('Нет файлов в Staged')
            s.send('Черновой текст\x1b')
            s.wait('Черновик · Черновой текст')
            remote = root.parent/'remote.git'
            git('init', '-q', '--bare', '-b', 'main', str(remote))
            git('remote', 'add', 'origin', str(remote))
            s.send('P')
            s.wait('P  Push · готово')
            assert read_git('--git-dir', str(remote), 'rev-parse', 'main') == read_git('rev-parse', 'HEAD')
            s.send('f')
            s.wait('f  Fetch · готово')
            assert 'number = 88' in demo.read_text()
            s.send('p')
            s.wait('p  Pull · готово')
            s.wait('git · exit 0')
            s.send('r')
            s.wait('p  Pull · готово')
            assert 'Сообщение коммита' not in s.read(.02)
            s.send('c')
            s.wait('Сообщение коммита')
            s.wait('Черновой текст')
            s.send('\x1b')
            s.send('\x1b')
            s.send(' gP')
            s.wait('P  Push · готово')
            git('remote', 'remove', 'origin')
            s.send(' gp')
            s.wait('p  Pull · ошибка')
        elif what == 'git-compare':
            s.send(' gx')
            s.wait('Нет конфликтов в индексе')
            s.send(' gd')
            s.wait('Сравнить с веткой')
            s.send('test\r')
            s.wait('feature/test ↔ main')
            s.wait('Прогноз Merge · конфликтов 1')
            s.wait('! Прогноз')
            s.wait('src/message.txt')
            s.send('\t')
            s.wait('< incoming change')
            s.wait('> local change')
            s.send('\t')
            s.wait('! Прогноз')
            s.send('\r')
            s.wait('Diff · message.txt')
            s.wait('incoming text')
            s.wait('local text')
            s.send(':restart\r', .5)
            s.wait('feature/test ↔ main')
            s.wait('Diff · message.txt')
            assert s.starts == 2
            s.send('\x1b')
            s.wait('! Прогноз')
            assert not history_git('status', '--porcelain')
            s.send('m')
            s.wait('merge feature/test → main')
            s.send('y')
            s.wait('Conflicts (1)')
            s.send(' gx')
            s.wait('! Конфликт')
            s.send('\r')
            s.wait('ours / верх')
            s.wait('theirs / низ')
            s.send('\r')
            s.wait('<<<<<<< HEAD')
            s.send(' g2')
            s.wait('Блоки разобраны')
            s.send('\x13')
            s.send(' gg')
            s.wait('Conflicts (1)')
            s.send('a')
            s.wait('Staged (1)')
            s.send('Cy')
            s.wait('merge · готово')
            assert history_git('show', 'HEAD:src/message.txt') == 'incoming text'
            assert not history_git('status', '--porcelain')
        elif what == 'git-operations':
            s.send(' gm')
            s.wait('Merge · влить ветку')
            s.send('test\r')
            s.wait('[y/N] merge feature/test')
            s.wait('Git · project · main')
            s.send('y')
            s.wait('Conflicts (1)')
            s.wait('merge · C продолжить')
            s.send('\r')
            s.wait('<<<<<<< HEAD')
            s.wait('Space g 1')
            s.send(' g3')
            s.wait('Блоки разобраны')
            s.send('\x13')
            s.send(' gg')
            s.wait('Conflicts (1)')
            s.send('a')
            s.wait('Staged (1)')
            s.send('C')
            s.wait('merge --continue')
            s.send('y')
            s.wait('merge · готово')
            assert history_git('show', 'HEAD:src/message.txt') == 'local text\nincoming text'
            assert len(history_git('log', '-1', '--format=%P').split()) == 2
            s.send('h')
            s.wait('p cherry-pick')
            s.send('v')
            s.wait('родитель 1')
            s.send('y')
            s.wait('revert · готово')
            assert conflict.read_text() == 'local text\n'
            s.send('h')
            s.wait('История · main')
            s.send('b')
            s.wait('История ветки')
            s.send('test\r')
            s.wait('История · feature/test')
            s.wait('incoming change')
            s.send('p')
            s.wait('[y/N] cherry-pick')
            s.send('\x1b')
            assert history_git('branch', '--show-current') == 'main'
            assert not history_git('status', '--porcelain')
        elif what == 'git-blame':
            def footer_row(n):
                parts = re.findall(rb'\x1b\[' + str(n).encode() + rb';\d+H([^\x1b]*(?:\x1b\[[\d;]*m[^\x1b]*)*)', s.screen)
                return ESC.sub(b'', b''.join(parts)).decode(errors='replace').strip()

            s.send(' ffmessage.txt\r')
            s.wait('local text')
            s.wait('local change')
            assert 'NORMAL' in footer_row(34) and 'src/message.txt' in footer_row(34)
            assert 'Test' in footer_row(35) and 'local change' in footer_row(35)
            assert 'по словам' in footer_row(36)
            assert 'Анна' not in s.read(.03)
            s.send('j')
            s.wait('second change')
            assert 'Анна' in footer_row(35) and short in footer_row(35)
            assert re.search(r'\d{2}\.\d{2}\.\d{4}', footer_row(35))
            s.send('\x1b[<0;10;35M\x1b[<0;10;35m')
            s.wait('Коммит · ' + short)
            s.send('qk')
            s.wait('local change')
            s.send(' gb')
            s.wait('Анна')
            screen = s.read(.05)
            assert screen.index('Test') < screen.index('local text') < screen.index('Анна') < screen.index('added by second author')
            assert short in screen
            assert json.loads(settings.read_text())['git_blame']['enabled']
            s.send('j gB')
            s.wait('Коммит · ' + short)
            s.wait('Ветки с коммитом (2)')
            s.wait('second change')
            s.wait('▸ M  src/message.txt')
            s.wait('A  another.txt')
            s.send('borigin/')
            s.wait('Ветки с коммитом  1/2')
            s.wait('↗ origin/release')
            assert 'origin/HEAD' not in s.read(.02)
            s.send('\x1b\r')
            s.wait('После коммита')
            s.wait('added by second author')
            s.send('\x1bk\r')
            s.wait('different file')
            s.send('q')
            s.wait('NORMAL')
            s.wait('2:1')
            s.send(' gb')
            s.wait('Колонка авторов скрыта')
            assert not json.loads(settings.read_text())['git_blame']['enabled']
            s.wait('second change')
            assert 'Анна' in footer_row(35)
            assert 'Анна' not in footer_row(4)
            config = json.loads(settings.read_text())
            config['git_blame'].update(show_message=False, show_hash=False)
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            s.wait('Анна')
            assert 'Анна' in footer_row(35)
            assert 'second change' not in footer_row(35) and short not in footer_row(35)
            config['git_blame']['show_status_line'] = False
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            s.wait('Настройки загружены')
            assert 'NORMAL' in footer_row(35) and 'src/message.txt' in footer_row(35)
            assert 'Анна' not in s.read(.03)
            s.send(' gB')
            s.wait('▸ M  src/message.txt')
            s.send('\x1biNEW \x1b gB')
            s.wait('Не закоммичено')
            assert history_git('status', '--porcelain') == ''
        elif what == 'git-branches':
            s.send(' ffmessage.txt\r ggb')
            s.wait('Ветки  2/2')
            s.wait('✓ main')
            assert 'origin/feature/remote' not in s.read(.02)
            s.send('\x1bf')
            s.wait('f  Fetch · готово')
            s.send('b')
            s.wait('Ветки  4/4')
            s.wait('↗ origin/feature/remote')
            assert b'38;5;210;48;5;237m' + ' ↗ origin/feature/remote'.encode() in s.screen
            assert '↗ origin/HEAD' not in s.read(.01)
            s.send('ORIGIN/feature')
            s.wait('Удалённая · origin/feature/remote')
            s.send('\r')
            s.wait('R ▾ project · feature/remote')
            s.wait('incoming text')
            assert history_git('branch', '--show-current') == 'feature/remote'
            assert history_git('rev-parse', '--symbolic-full-name', '@{u}') == 'refs/remotes/origin/feature/remote'
            s.send('bmain')
            s.wait('Локальная · main')
            s.send('\x1b[<0;25;4M\x1b[<0;25;4m')
            s.wait('R ▾ project · main')
            s.wait('local text')
            assert history_git('branch', '--show-current') == 'main'
        elif what == 'git-services':
            s.send(' ffsame.txt\rA draft\x1b gr')
            s.wait('Репозитории  3/3')
            s.wait('project [проект] · main · +0 ~1 ?0')
            s.wait('links/api ↗ · feature/api · +0 ~1 ?1')
            s.wait('services/tasks · worker · +1 ~0 ?0')
            s.send('feaTURE/')
            s.wait('1/3')
            s.send('\r')
            s.wait('R ▾ links/api · feature/api')
            s.wait('?? new.txt')
            s.send('b')
            s.wait('other-branch')
            s.send('\x1b\r')
            s.wait('Diff · same.txt')
            s.wait('feature/api changed')
            s.send('\x1ba')
            s.wait('Добавлено в индекс')
            assert repo(service, 'diff', '--cached', '--name-only') == 'same.txt'
            assert not repo(root, 'diff', '--cached', '--name-only')
            s.send('cservice draft\x1bR')
            s.wait('links/api ↗ · feature/api · +1 ~0 ?1')
            s.send('project\r')
            s.wait('R ▾ project · main')
            s.wait('c  Сообщение коммита')
            s.wait('main changed draft')
            assert 'Diff · same.txt' not in s.read(.02)
            s.send('\x1b[<0;75;19M')
            s.wait('Репозитории  3/3')
            s.send('links/api\r')
            s.wait('Черновик · service draft')
            s.send('o')
            s.wait('feature/api changed')
            s.wait('NORMAL links/api · feature/api  ')
            s.send('H')
            s.wait('main changed draft')
            s.send('\x13 gr')
            assert (root/'same.txt').read_text() == 'main changed draft\n'
            assert (service/'same.txt').read_text() == 'feature/api changed\n'
            s.wait('services/tasks · worker')
            s.send('worker\r')
            s.wait('A  worker.txt')
            s.send('h')
            s.wait('feature/api baseline')
            s.send(':restart\r', .5)
            s.wait('feature/api baseline')
            assert s.starts == 2
            s.send('\x1b')
            s.wait('R ▾ services/tasks · worker')
        elif what == 'git-explorer':
            def wait_color(name, color):
                pattern = rb'\x1b\[38;%s;48;5;\d+m[^\x1b]*' % sgr(color).encode() + re.escape(name.encode())
                end = time.monotonic() + 5
                while time.monotonic() < end:
                    s.read(.05)
                    if re.search(pattern, s.screen):
                        return
                raise AssertionError((name, color, s.read(.02)))
            s.wait('▸ [G] src')
            wait_color('demo.py', '#FF8700')
            s.send('STljl')
            s.wait('[G] [S] [T] src')
            s.wait('[G] lib')
            wait_color('main.rs', '#5FD787')
            wait_color('new.txt', '#FF5F5F')
            wait_color('item.txt', '#FF8700')
            config = json.loads(settings.read_text())
            config['git_colors'] = {'untracked': '#cb125a', 'staged': 46, 'unstaged': 214}
            settings.write_text(json.dumps(config))
            s.send(':reload\r')
            wait_color('main.rs', 46)
            wait_color('new.txt', '#cb125a')
            wait_color('item.txt', 214)
            s.send(' gt')
            s.wait('Подсветка Git отключена')
            s.wait('▾ [S] [T] src')
            assert '[G]' not in s.read(.02)
            for name in ['main.rs', 'new.txt', 'item.txt']:
                wait_color(name, 189)
            assert json.loads(settings.read_text())['highlight_git'] is False
            s.send(' gt')
            s.wait('Подсветка Git включена')
            s.wait('[G] [S] [T] src')
            wait_color('item.txt', 214)
            git('add', 'src/lib/item.txt')
            s.send('R')
            wait_color('item.txt', 46)
            assert '[G]' not in s.read(.02)
            s.send('j\ri!\x1b:w\r')
            s.wait('[G] [S] [T] src')
            wait_color('item.txt', 214)
            s.send('Eaadded.txt\r')
            wait_color('added.txt', '#cb125a')
            s.send(' gt')
            s.wait('Подсветка Git отключена')
            s.close()
            s = Session(root)
            s.wait('[S] [T] src')
            wait_color('demo.py', 189)
            assert '[G]' not in s.read(.02)
            s.send(' gt')
            s.wait('[G] [S] [T] src')
            wait_color('demo.py', 214)
            saved = json.loads(settings.read_text())
            assert saved['highlight_git'] is True and saved['git_colors'] == config['git_colors']
        elif what == 'git-tree':
            s.send(' gg')
            s.wait('Staged (1)')
            s.wait('Unstaged (1)')
            s.wait('Untracked (35)')
            assert s.read(.02).count('MM demo.py') == 2
            s.send('3')
            s.wait('▸ src/')
            assert '?? item-' not in s.read(.02)
            s.send('\x1b[<0;4;21M')
            s.wait('▸ new/')
            s.send('\x1b[<0;6;22M')
            s.wait('?? item-00.txt')
            s.send('G')
            s.wait('?? item-34.txt')
            s.send('gg')
            s.wait('Untracked (35)')
            s.send('\x1b[6~')
            s.wait('?? item-12.txt')
            assert '?? item-00.txt' not in s.read(.02)
            s.send('\x1b[<0;10;20M')
            s.wait('content-12')
            s.send('o')
            s.wait('NORMAL')
            s.wait('content-12')
            s.send('gt')
            s.wait('DIFF')
            s.send('\x1b')
            s.send('\x1b[5~')
            s.wait('Untracked (35)')
            s.send('\x1b[<0;6;22M')
            s.wait('▸ new/')
            assert '?? item-' not in s.read(.02)
            s.send('1\r')
            s.wait('HEAD → индекс')
            s.wait('number = 77')
            s.send('\x1b2\r')
            s.wait('Индекс → рабочая копия')
            s.wait('number = 88')
            s.send('\x1b0')
            s.wait('Untracked (35)')
            s.send('3a')
            s.wait('Untracked (0)')
            s.wait('файлов 35')
            s.send('1ggu')
            s.wait('Staged (0)')
            s.wait('файлов 36')
            s.send('0')
            s.wait('Untracked (35)')
            s.wait('Unstaged (1)')
        elif what == 'git-review':
            s.send(' ffdemo.py\r')
            s.send(' gg')
            s.wait(' M demo.py')
            s.send(' z\t\x1b[C\r')
            s.wait('Размеры сохранены')
            assert json.loads(settings.read_text())['layout']['git_files_width'] == 42
            s.send(' h')
            s.wait('От правки до отправки коммита')
            s.send('\x1b')
            s.wait(' M demo.py')
            s.send('\r')
            s.wait('Diff · demo.py')
            s.send(drag(62, 6, 70, 6))
            assert json.loads(settings.read_text())['layout']['diff_left_width'] == 70
            s.send(' h')
            s.wait('От правки до отправки коммита')
            s.send('\x1b')
            s.wait('DIFF')
            s.wait('Индекс → рабочая копия')
            s.wait('number = 42')
            s.wait('number = 77')
            s.send('gt')
            s.wait('NORMAL')
            s.send('gt')
            s.wait('DIFF')
            s.send('\x1b[<0;4;3M')
            s.wait('Нет изменений')
            s.send('\x1b')
            s.wait('M  demo.py')
            s.send('D')
            s.wait('HEAD → индекс')
            s.send('\x1b[<0;15;3M')
            s.wait('Откатить фрагмент')
            s.send('\x1b[<0;112;36M')
            s.wait('Нет изменений')
            assert demo.read_text() == original
            s.send('\x1b')
            s.wait('История h')
            s.send('\x1b[<0;32;19M')
            s.wait('baseline')
            s.send('\x1b[<0;4;4M')
            s.wait('Cargo.toml')
            s.send('\x1b[<0;4;4M')
            s.wait('После коммита')
            s.send(':restart\r')
            s.wait('После коммита')
            assert s.starts == 2
            s.wait('История ×')
            s.wait('demo.py ×')
            s.send(' ft')
            s.wait('Вкладки  3/3')
            s.wait('История Git')
            s.send('git\r')
            s.wait('LOG ')
            s.send('L')
            s.wait('После коммита')
            s.send('E')
            s.wait('FILES')
            s.send('E')
            s.wait('DIFF')
            s.send('\x1b')
            s.wait('LOG ')
        elif what == 'git-init':
            s.send(' gg')
            s.wait('i создать и подключить origin')
            assert not (root/'.git').exists()
            s.send('i')
            s.wait('Ссылка Git (origin)')
            s.wait('Untracked (3)')
            assert (root/'.git').is_dir()
            s.send('\x1b')
            assert not subprocess.check_output(['git', 'remote'], cwd=root)
            s.send(' gi')
            s.wait('Ссылка Git (origin)')
            s.send('not-a-url\r')
            s.wait('Нужна ссылка HTTPS/SSH')
            url = 'https://example.org/' + 'long-group/' * 12 + 'test.git'
            s.send(f'\x15\x1b[200~{url}\n\x1b[201~')
            s.wait('test.git')
            s.send('\r')
            s.wait('origin подключён')
            s.send('i')
            s.wait('origin уже настроен')
            actual = subprocess.check_output(['git', 'config', '--get', 'remote.origin.url'], cwd=root)
            assert actual.decode().strip() == url
            assert not subprocess.check_output(['git', 'ls-files'], cwd=root)
        elif what in ('git-preview', 'no-git'):
            s.send(' ffdemo.py\r')
            if what == 'git-preview':
                s.wait('NORMAL feature/界-status  demo.py')
                assert 'Git  feature/' not in s.read(.02)
                s.send('v')
                s.wait('VISUAL feature/界-status  demo.py')
                s.send('\x1b')
                termios.tcsetwinsize(s.slave, (12, 48))
                s.wait('NORMAL …界-status  demo.py')
                s.wait('Python  UTF-8   1:1')
                termios.tcsetwinsize(s.slave, (36, 124))
                s.wait('NORMAL feature/界-status  demo.py')
            else:
                s.wait('NORMAL demo.py')
                assert b'\x1b[35;10H\x1b[38;5;189;48;5;235mdemo.py' in s.screen
            s.send('i')
            if what == 'git-preview':
                s.wait('INSERT feature/界-status  demo.py')
            git_click = '\x1b[<0;106;1M\x1b[<0;106;1m'
            s.send(git_click)
            s.wait('Git · просмотр' if what == 'git-preview' else 'нет репозитория Git')
            s.send('commit')
            s.wait('commitnumber')
            assert not termios.tcgetattr(s.slave)[3] & (termios.ICANON | termios.ECHO)
            if what == 'git-preview':
                s.send(git_click)
                assert 'Git · просмотр' not in s.read(.02)
                s.send('\x1b gg')
                s.wait('PANEL')
                s.send('\x1b')
            else:
                s.send('\x1b')
            s.send(' q')
            s.wait('Есть правки')
            s.send('n')
            s.wait('commitnumber')
            s.send(' qy')
            s.wait('FILES')
            assert (root/'demo.py').read_text().startswith('number')
        elif what == 'tab-search':
            shift = '\x1b[57441;2u'
            release = '\x1b[57441;1:3u'
            double_shift = (shift + release) * 2
            s.send(' ffdemo.py\r ffmain.rs\r')
            s.send(shift + '\x1b[101:69;2;69u\x1b[101:69;2:3u' + release)
            s.wait('FILES')
            s.send('E')
            s.wait('NORMAL')
            s.send('L')
            s.wait('print("result"')
            s.send('H')
            s.wait('fn main()')
            s.send(double_shift)
            s.wait('Вкладки  2/2')
            s.wait('src/main.rs')
            s.send('missing\r')
            s.wait('Ничего не найдено')
            s.send('\x1b[117;5uDEMO\x1b[13u')
            s.wait('print("result"')
            s.send(' ftSRC/')
            s.wait('Вкладки  1/2')
            s.send('\x1b[<0;24;4M')
            s.wait('fn main()')
            s.send(double_shift + '\x1b[A\r')
            s.wait('print("result"')
            s.send('\x1b[105;;105u' + shift + '\x1b[104:72;2;72u' + release +
                   shift + '\x1b[108:76;2;76u' + release + '\x1b[1103::122;;1103u')
            s.wait('HLяnumber')
            s.send(double_shift + '\x1b[27u')
            s.wait('INSERT')
            s.send('\x1b[27u\x1b[115;5u')
            assert (root/'demo.py').read_text().startswith('HLяnumber')
        elif what == 'tabs':
            s.send(' ffdemo.py\r ffmain.rs\r')
            s.wait('main.rs ×')
            s.send('i// draft\x1bH')
            s.send('i# keep\x1b Q')
            s.wait('s сохранить')
            s.send('\x1b')
            s.wait('● main.rs ×')
            s.send(' Qs')
            s.wait('● demo.py ×')
            assert 'main.rs ×' not in s.read(.02)
            assert (root/'src/main.rs').read_text().startswith('// draft')
            assert (root/'demo.py').read_text().startswith('number')
            s.send(':e!\r ffmain.rs\r')
            s.send(' q')
            s.wait('demo.py ×')
            assert 'main.rs ×' not in s.read(.02)
            s.send('i#\x1b')
            s.wait('● demo.py ×')
            s.send('\x1b[<0;43;2M')
            s.wait('Есть правки')
            s.send('y')
            s.wait('FILES')
        elif what == 'mouse':
            s.send('\x1b[<0;4;5M')
            s.wait('NORMAL')
            s.send('\x1b[<0;32;4M')
            s.wait('●    2')
            s.send(' eaновый.py\r')
            s.send('i# file\x1b:w\r')
            assert (root/'новый.py').read_text() == '# file'
            s.send(' er' + '\x7f'*8 + 'test.py\r')
            assert (root/'test.py').is_file()
            s.send('Dn')
            assert (root/'test.py').is_file()
            s.send('Dy')
            assert not (root/'test.py').exists()
            s.send('Aпапка\r')
            assert (root/'папка').is_dir()
            s.send('Dy')
            assert not (root/'папка').exists()
        elif what == 'memory':
            for n in range(10):
                (root/f't{n}.rs').write_text('fn test() { let x = "привет"; }\n'*1000)
                s.send(f' fft{n}.rs\r',.08)
                s.wait(f't{n}.rs')
            s.send(' h')
        else:
            rs = what.startswith('rust')
            s.send(' ffmain.rs\r' if rs else ' ffdemo.py\r')
            s.wait('NORMAL')
            s.send(' rr')
            s.wait('exit code 0',30)
            s.wait('result 43')
            if what.endswith('dap'):
                s.send(('jj' if rs else 'j')+' db dd')
                s.wait('LOCALS',10)
                s.wait('number = 42')
                s.send(drag(62, 20, 67, 20))
                assert json.loads(settings.read_text())['layout']['debug_variables_width'] == 67
                s.send(' dn')
                s.wait('result = 43')
                s.send('\x1b[<0;14;19M')
                s.wait('PANEL')
                s.send(' dc')
                s.wait('exit code 0',10)
                s.wait('NORMAL')
                assert not termios.tcgetattr(s.slave)[3] & (termios.ICANON | termios.ECHO)
                s.send('0i#edit\x1b')
                s.wait('#edit')
    finally:
        # A failed terminal assertion may leave the shell reading keystrokes.
        s.close(what == 'memory' or (what in ('shell', 'drag-scroll') and sys.exc_info()[0] is not None))
    if what == 'shell':
        gone(idle)
    print(what, 'ok',flush=True)


if __name__ == '__main__':
    fonts = ['fonts'] if sys.platform == 'darwin' and not {'TMUX', 'STY'}.intersection(os.environ) else []
    for what in (sys.argv[1:] or ['memory','shell','projects','sessions','project-search','text-search','explorer-search','file-copy','settings','ruler','indent-guides','wrap','paging','scrollbar','docker',*fonts,'resize','help','help-search','code-tools','rust-derive','yaml','docker-syntax','go-syntax','database','words','external-edit','editor-copy','shared-copy','drag-scroll','enter','line-edit','auto-pairs','completion','edit','mouse','tabs','tab-search','no-git','git-init','git-preview','git-review','git-operations','git-compare','git-branches','git-blame','git-services','git-explorer','git-tree','git-commit','log-copy','python-project','python-dap','python-tty','python-steps','rust']):
        with tempfile.TemporaryDirectory() as d:
            project = Path(d) / 'project'
            project.mkdir()
            test(project, what)

