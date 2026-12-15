"""Run after cargo build --release. Use an isolated HOME and a stand-in for uv."""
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
    print('install ok')
