"""Simulate one-shot UEFI selection without access to a real firmware store."""
import os,tempfile,subprocess,pathlib
with tempfile.TemporaryDirectory() as d:
 for tool,body in [('ssh','for last do :; done; exec sh -c "$last"'),('sudo','exec "$@"'),('efibootmgr','''if test "$#" -gt 0; then test "$*" = "-n 001C" || exit 5; echo "BootNext: 001C" > "$HOME/next"; fi
if test -f "$HOME/next"; then cat "$HOME/next"; fi
printf 'BootOrder: 0000,001C\\nBoot001C* PCI LAN\\tVenMsg(abc)\\n' ''')]:
  f=pathlib.Path(d)/tool;f.write_text('#!/bin/sh\n'+body);f.chmod(0o700)
 for inp,status in [('no',1),('pxe fake',0),('pxe fake',1)]:
  r=subprocess.run(['target/release/labencio','pxe','fake'],env=dict(os.environ,PATH=d+':/usr/bin',HOME=d),input=inp+'\n',text=True,capture_output=True)
  assert r.returncode==status,r
 print('Mock cancellation, one-time boot and overwrite protection passed')
