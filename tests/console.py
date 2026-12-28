from management import Mock, HTTPServer, threading, seen, encrypted
"""Run via private xvfb-run. Requires pexpect, Pillow and xdotool."""
import hashlib, os, socket, struct, subprocess, tempfile, time
from pathlib import Path
import pexpect
from PIL import ImageGrab
assert os.environ.get('LABENCIO_TEST_DISPLAY')==os.environ['DISPLAY']
assert os.environ['DISPLAY'] not in (':0',':1')
def auth(kind,status,data):
    return struct.pack('<BB2xBI',20,status,kind,len(data))+data
def packet(c,method):
    h=c.read(9)
    assert h[:5]==bytes([19,0,0,0,method]),h
    return c.read(int.from_bytes(h[5:],'little'))
def test(config,op):
    env=dict(os.environ,LABENCIO_CONFIG=str(config))
    proc=pexpect.spawn('./target/release/labencio',[op,'fake'],env=env,encoding='utf8',timeout=6)
    try:
        if op=='bios':
            proc.expect('to confirm: ')
            proc.sendline('bios fake')
        proc.expect('AMT password for admin: ')
        proc.sendline('fake-test-password')
        for attempt in range(2 if op=='bios' else 1):
            conn,_=srv.accept()
            with conn:
                conn.settimeout(8)
                c=conn.makefile('rwb',buffering=0)
                assert c.read(8)==b'\x10\x01\0\0KVMR'
                c.write(bytes([17])+bytes(12))
                assert packet(c,0)==b''
                c.write(auth(0,0,b'\x04'))
                packet(c,4)
                c.write(auth(4,1,b'\x03lab\x05token\x04auth'))
                data=packet(c,4)
                fields=[]
                while data:
                    fields.append(data[1:1+data[0]])
                    data=data[1+data[0]:]
                user,realm,nonce,uri,cnonce,nc,answer,qop=fields
                def H(*args):return hashlib.md5(b':'.join(args)).hexdigest().encode()
                assert answer==H(H(user,realm,b'fake-test-password'),nonce,nc,cnonce,qop,H(b'POST',uri))
                c.write(auth(4,0,b''))
                assert c.read(8)==b'@'+bytes(7)
                c.write(b'A'+bytes(7)+b'RFB 004.000\n')
                assert c.read(12)==b'RFB 003.008\n'
                c.write(b'\x01\x01')
                assert c.read(1)==b'\1'
                c.write(bytes(4))
                assert c.read(1)==b'\1'
                w,h=640,480
                c.write(struct.pack('>HH16xI',w,h,0))
                assert c.read(20)[4]==16
                assert c.read(12)[0]==2
                assert c.read(10)[0]==3
                conn.sendall(bytes(4))
                assert c.read(10)[:2]==bytes([3,0])
                time.sleep(.15)
                assert bool(seen)==bool(attempt)
                conn.sendall(struct.pack('>BxHHHHHi',0,1,0,0,w,h,0)+(b'\0\xf8'*500+b'\xe0\x07'*(w-500))*h)
                if op=='bios' and not attempt:
                    proc.expect('Reset accepted')
                    c.close()
                    continue
                proc.expect('KVM video restored' if attempt else 'Close the window')
                def x(*a):
                    return subprocess.check_output(['xdotool',*a],text=True,timeout=4).strip()
                window=x('search','--sync','--name','Labencio').splitlines()[0]
                x('windowfocus',window)
                # Exercise 1.5x scaling.
                x('windowsize',window,'960','720')
                time.sleep(.5)
                frame=ImageGrab.grab(xdisplay=os.environ['DISPLAY'])
                assert frame.getpixel((900,680))[:3]==(0,255,0),frame.getpixel((900,680))
                x('mousemove','--window',window,'185','150')
                x('click','1')
                x('key','ctrl+shift+s')
                time.sleep(.4)
                import io
                from PIL import Image
                copied=Image.open(io.BytesIO(subprocess.check_output(['xclip','-selection','clipboard','-o','-t','image/png'],timeout=3)))
                assert copied.size==(640,480) and copied.getpixel((600,200))==(0,255,0)
                if op=='kvm':
                    from PIL import ImageDraw,ImageFont
                    img=Image.new('L',(w,h))
                    ImageDraw.Draw(img).text((12,40),'Kernel error 1234',font=ImageFont.truetype('DejaVuSansMono.ttf',32),fill=255)
                    conn.sendall(struct.pack('>BxHHHHHi',0,1,0,0,w,h,0)+b''.join(bytes([255 if v>127 else 0])*2 for v in img.tobytes()))
                    time.sleep(.25)
                    x('key','ctrl+shift+c')
                    proc.expect('Copied recognized text')
                    assert b'Kernel error 1234' in subprocess.check_output(['xclip','-selection','clipboard','-o','-t','UTF8_STRING'],timeout=3)
                x('key','ctrl+c','a','F12','Down','Return')
                conn.settimeout(.6)
                events=[]
                try:
                    while True:
                        k=c.read(1)[0]
                        events.append(bytes([k])+c.read({3:9,4:7,5:5}[k]))
                except TimeoutError:pass
                assert all(e[0]!=4 or int.from_bytes(e[4:],"big") not in set(b"sSC") for e in events)
                assert all(e[0]!=5 or not e[1]&24 for e in events)
                assert events.count(struct.pack(">BB2xI",4,1,99))==1,events
                assert any(e[0]==3 for e in events)
                assert b'\4\1\0\0\0\0\0a' in events,events
                assert b'\5\1\0{\0d' in events,events
                for key in (0xffc9,0xff54,0xff0d):
                    assert struct.pack('>BB2xI',4,1,key) in events
                assert [v for _,v in seen]==(['Enumerate','Pull','Enumerate','Pull','Put','SetBootConfigRole','10'] if op=='bios' else []),seen
                print(op,'passed',flush=True)
                c.close()
    except Exception:
        print(proc.before,proc.after)
        proc.expect([pexpect.EOF,pexpect.TIMEOUT],timeout=.2);print(proc.before)
        raise
    finally:
        proc.close(force=True)

for tls in [False, True]:
  with tempfile.TemporaryDirectory() as d,socket.socket() as srv:
    seen.clear()
    srv.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1)
    srv.bind(('127.0.0.1',16994+tls))
    srv.listen()
    srv.settimeout(12)
    config=Path(d)/'test.toml'
    config.write_text('[hosts.fake]\nconsole="fake"\nboot="fake"\npower="fake"\n[providers.fake]\ntype="amt"\naddress="127.0.0.1"\nallow_plaintext=true\n')
    if tls:
        import ssl
        ctx,pin=encrypted(d)
        config.write_text(config.read_text().replace('allow_plaintext=true',f'tls_spki_sha256="{pin}"'))
        srv=ctx.wrap_socket(srv,server_side=True)
        bad=Path(d)/'bad.toml'
        bad.write_text(config.read_text().replace(pin,'A'*43+'='))
        cmd=subprocess.Popen(['target/release/labencio','kvm','--check','fake'],
            env=dict(os.environ,LABENCIO_CONFIG=str(bad)),stderr=subprocess.PIPE,text=True)
        try:
            srv.accept()
            raise AssertionError('Accepted untrusted TLS key')
        except ssl.SSLError:
            pass
        err=cmd.communicate(timeout=6)[1]
        assert cmd.returncode and 'does not match configured pin' in err,err
    with HTTPServer(('127.0.0.1',16992+tls),Mock) as http:
        if tls:
            http.socket=ctx.wrap_socket(http.socket,server_side=True)
        threading.Thread(target=http.serve_forever,daemon=True).start()
        test(config,'kvm')
        test(config,'bios')
        http.shutdown()
    srv.close()
