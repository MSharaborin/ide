"""Run after cargo build --release. Use an isolated HOME and stand-ins for Cargo and uv."""
import json
import os
from pathlib import Path
import subprocess
import tempfile

launcher = Path(__file__).resolve().parents[1] / 'ide'
with tempfile.TemporaryDirectory(prefix='IDE install ') as folder:
    home = Path(folder)
    tools = home / '.local/bin'
    tools.mkdir(parents=True)
    env = dict(os.environ, HOME=folder, XDG_CONFIG_HOME=str(home/'.config'),
               PATH=f'{tools}:/usr/bin:/bin')
    link = tools/'ide'
    cargo = tools/'cargo'
    cargo.write_text('''#!/bin/sh
set -eu
[ "$1" = build ]
echo build >> "$HOME/builds"
''')
    cargo.chmod(0o755)
    ty = tools/'ty'
    uv = tools/'uv'
    uv.write_text('''#!/bin/sh
set -eu
[ "$*" = "tool install ty" ]
echo install >> "$HOME/log"
printf '#!/bin/sh\\necho ty 1.0\\n' > "$UV_TOOL_BIN_DIR/ty"
chmod +x "$UV_TOOL_BIN_DIR/ty"
''')
    uv.chmod(0o755)

    def run(*args, success=True):
        result = subprocess.run(args, env=env, cwd=home, capture_output=True, text=True)
        assert (result.returncode == 0) == success, result
        return result

    link.write_text('existing')
    run(launcher, '--install', success=False)
    assert link.read_text() == 'existing' and not ty.exists()
    link.unlink()
    run(launcher, '--install')
    assert link.resolve() == launcher and ty.is_file()
    run(link, '--install')
    assert (home/'log').read_text() == 'install\n'
    ty.unlink()
    run(link, '--help')
    config = home/'.config/ide/settings.json'
    for lsp in [{'enabled': False}, {'ty': {'enabled': False}}]:
        config.write_text(json.dumps({'lsp': lsp}))
        run(link, '--install')
        assert not ty.exists()
    config.write_text('{}')
    uv.unlink()
    run(link, '--install', success=False)
    run(link, '--help')

    # Even newer sources must not trigger Cargo on a normal launch.
    checkout = home/'source tree'
    binary = checkout/'target/release/ide'
    binary.parent.mkdir(parents=True)
    script = checkout/'ide'
    script.write_bytes(launcher.read_bytes())
    script.chmod(0o755)
    link.unlink()
    link.symlink_to(script)
    (home/'builds').unlink()
    assert '--build' in run(link, success=False).stderr
    binary.write_text('#!/bin/sh\nprintf "%s\\n" "$PWD" "$#" "$@"\n')
    binary.chmod(0o755)
    os.utime(binary, (1, 1))
    (checkout/'src').mkdir()
    (checkout/'src/main.rs').touch()
    assert run('ide').stdout.splitlines() == [str(home.resolve()), '0']
    assert run('ide', 'my project').stdout.splitlines() == [str(home.resolve()), '1', 'my project']
    assert not (home/'builds').exists()
    run('ide', '--build')
    assert (home/'builds').read_text() == 'build\n'
    print('install ok')
