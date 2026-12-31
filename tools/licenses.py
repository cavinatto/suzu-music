import os,glob,re,hashlib,subprocess,tomllib
# Makes THIRD-PARTY.txt again. Run it in the project folder: python tools/licenses.py x86_64-pc-windows-msvc
import sys
tree=subprocess.run(['cargo','tree','--target',sys.argv[1] if len(sys.argv)>1 else 'x86_64-pc-windows-msvc','-e','normal','--prefix','none','-f','{p}|{l}'],capture_output=True,text=True,encoding='utf-8',check=True).stdout
crates=sorted({l.replace(' (*)','') for l in tree.splitlines()})
reg=glob.glob(os.path.join(os.environ.get('CARGO_HOME') or os.path.expanduser('~/.cargo'),'registry','src','*'))
texts={};order=[];miss=[]
rows=[]
for l in crates:
    l=l.strip()
    if '|' not in l: continue
    p,lic=l.split('|',1); m=re.match(r'(\S+) v(\S+)',p)
    if not m or m[1]=='suzu-music': continue
    n,v=m[1],m[2]
    d=[x for r in reg for x in glob.glob(f'{r}/{n}-{v}')]
    fs=[]
    if d: fs=sorted(f for f in glob.glob(d[0]+'/*')+glob.glob(d[0]+'/LICENSES/*') if os.path.isfile(f) and re.search(r'licen|copying|notice|copyright|unlicense',os.path.basename(f),re.I) and not f.endswith('.rs'))
    if n.startswith(('slint','i-slint','const-field')) and fs and any('Slint' in f for f in fs): fs=[f for f in fs if 'GPL-3.0' in f]
    if not fs: miss.append((n,v,lic))
    rows.append((n,v,lic))
    for f in fs:
        t=open(f,encoding='utf-8',errors='replace').read().strip().replace('\r\n','\n'); h=hashlib.sha1(re.sub(r'\s+',' ',t).encode()).hexdigest()
        if h not in texts: texts[h]=[t,[]]; order.append(h)
        if f'{n} {v}' not in texts[h][1]: texts[h][1].append(f'{n} {v}')
o=["Suzu Music uses the libraries below. Each one belongs to its authors and comes under its own license.",""]
o+=[f"{n} {v}: {l or 'see the license text'}" for n,v,l in rows]
for h in order:
    t,u=texts[h]; o+=["","="*80,"Used by: "+", ".join(u),"="*80,"",t]
open('THIRD-PARTY.txt','w',encoding='utf-8').write("\n".join(o)+"\n")
print(len(rows),len(order),os.path.getsize('THIRD-PARTY.txt')); print(miss)
def meta(n,v):
    for r in reg:
        p=f'{r}/{n}-{v}/Cargo.toml'
        if os.path.exists(p):
            k=tomllib.load(open(p,'rb'))['package']; return ", ".join(k.get('authors',[])) or 'its contributors', k.get('repository','')
pick=lambda start:next(texts[h][0] for h in order if start in texts[h][0][:300])
mit='Permission is hereby granted'
m=next(texts[h][0] for h in order if mit in texts[h][0]); m=m[m.index(mit):]
o+=["","="*80,"These packages bring no license text of their own. The texts are after the list.","="*80,""]
for n,v,l in miss:
    a,r=meta(n,v); o.append(f"{n} {v} ({l}), copyright {a}. {r}")
o+=["","MIT License","",m]
b=[h for h in order if 'Boost Software License' in texts[h][0][:200]]; print('bsl',len(b), 'apache', any('Apache License' in texts[h][0][:300] for h in order))
o+=["","="*80,"The app's letters are the Figtree font.","="*80,"",open('assets/Figtree-OFL.txt',encoding='utf-8').read().strip()]
o+=["","The Apache License 2.0 and the Boost Software License 1.0 are printed above, with the other packages that use them."]
open('THIRD-PARTY.txt','w',encoding='utf-8').write("\n".join(o)+"\n")
