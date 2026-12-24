"""Remote SSH shortcut writer, supplied as a constant by Labencio."""
from pathlib import Path
import os, stat, subprocess, sys, tempfile, fcntl

mode, block = sys.argv[1:]
base = Path.home()/'.ssh'
config = base/'config'
start = '# BEGIN Labencio LAN shortcuts'
end = '# END Labencio LAN shortcuts'
names = [line.split()[1] for line in block.splitlines() if line.startswith('Host ')]
def check(ok, reason):
    if not ok:
        sys.exit(reason)

os.umask(0o077)
check(not base.is_symlink() and not config.is_symlink(), 'Refusing SSH symlink')
if not base.exists() and mode=='check':
    print('OK would create', len(names), 'shortcuts')
    sys.exit(0)
base.mkdir(mode=0o700,exist_ok=True)
check(base.stat().st_uid==os.getuid() and not base.stat().st_mode & 0o022, 'Unsafe .ssh ownership or mode')
lock=os.open(base, os.O_RDONLY)
fcntl.flock(lock,fcntl.LOCK_EX)
if config.exists():
    info=config.stat()
    check(stat.S_ISREG(info.st_mode) and info.st_uid==os.getuid(), 'Expected user-owned SSH config')
old=config.read_bytes() if config.exists() else b''
text=old.decode()
check(text.count(start)==text.count(end) and text.count(start)<=1,'Ambiguous managed section')
if start in text:
    left, section=text.split(start)
    check(end in section and section.startswith('\n') and (not left or left.endswith('\n')), 'Malformed section')
    _,right=section.split(end)
    check(not right or right.startswith('\n'),'Malformed end marker')
else:
    left=text+('\n' if text and not text.endswith('\n') else '')
    right='\n'
for line in (left+right).splitlines():
    words=line.split('#',1)[0].replace('=', ' ').replace('"','').lower().split()
    if words and words[0]=='host':
        check(not set(words[1:]).intersection(names), 'An unmanaged Host entry conflicts with the inventory')
new=(left+start+'\n'+block+end+right).encode()
def verify(path):
    for entry in block.strip().split('Host ')[1:]:
        name,*settings=entry.strip().splitlines()
        expected=dict(s.strip().lower().split(None,1) for s in settings)
        result=subprocess.run(['ssh','-G','-F',str(path),name],capture_output=True,text=True,timeout=8)
        check(result.returncode==0, 'Invalid SSH configuration for '+name)
        actual=dict(s.split(None,1) for s in result.stdout.lower().splitlines() if len(s.split(None,1))==2)
        for k in expected:
            check(actual.get(k)==expected[k], 'SSH option conflict for '+name+' '+k)
if old==new:
    verify(config)
    print('OK unchanged',len(names),'shortcuts')
elif mode=='check':
    print('OK would update',len(names),'shortcuts')
else:
    check(mode=='apply','Invalid mode')
    with tempfile.TemporaryDirectory(dir=base) as tmp:
        staged=Path(tmp)/'config'
        staged.write_bytes(new)
        verify(staged)
        check((config.read_bytes() if config.exists() else b'')==old,'SSH config changed during sync')
        if old:
            with tempfile.NamedTemporaryFile(dir=base,prefix='.labencio-backup-',delete=False) as backup:
                backup.write(old)
        os.replace(staged,config)
    print('OK updated',len(names),'shortcuts')
