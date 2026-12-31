"""Check staged files and reachable Git history without printing matched data."""
import hashlib, json, os, re, subprocess, sys, unicodedata
from pathlib import Path
import argparse
from release_scope import TARGETS, artifact_checks, blockers, disclosed, verify_payload, known_risks, verify_vendor, verify_notices

parser = argparse.ArgumentParser()
group = parser.add_mutually_exclusive_group()
group.add_argument('--source', action='store_true')
group.add_argument('--package', choices=TARGETS)
group.add_argument('--release', action='store_true', help='Check source and all desktop packages')
parser.add_argument('--artifact-dir', type=Path, help='Directory containing reviewed desktop archives')
args = parser.parse_args()

def git(*args):
    return subprocess.check_output(['git', *args])

def norm(s):
    return unicodedata.normalize('NFKC',s).casefold().replace('\u200b','')

deny = [norm(x) for x in os.getenv('PRIVATE_TERMS','').splitlines() if x.strip()]
brands = '酷我|酷狗|网易|腾讯|咪咕|波点|qq音乐'
rules = {
    'private path': r'(?i)(?:/(?:Users|home)/|[a-z]:[\\/]Users[\\/])(?!me[/\\])[^/\\\s]+',
    'email': r'(?i)[\w.+-]+@(?!users\.noreply\.github\.com\b|example\.invalid\b)[\w.-]+\.[a-z]{2,}',
    'credential': r'gh[pousr]_[a-zA-Z0-9]{30,}|github_pat_\w{30,}|AKIA[A-Z0-9]{16}|-----BEGIN [A-Z ]*PRIVATE KEY-----|sk-[A-Za-z0-9_-]{32,}',
    'URL login': r'https?://[^/\s:@]+:[^/\s@]+@',
}
# Preserve only these verbatim public copyright notices. All other checks still apply.
notice_digests={
    "licenses/upstream/2021b79f0b52e9b67ee3f38c0421350d08ab3955.txt": "33ee463a651c2dd0417e68e97d97c811c7bb19280c2116bff9906fe8d2718551",
    "licenses/upstream/5b0302859e3c0fb9f4ab6d36f821dfc2d4572d70.txt": "0884e92e74c08412d08bb7cbd121e3c09cbf2ae357972440b06f81b3305b0176"
}
issues=set()
def scan(name,data):
    # Reject bundled native runtimes, SDK libraries and renamed binaries.
    if data.startswith((b'MZ', b'\x7fELF', b'!<arch>\n', b'PK\x03\x04', b'\x00asm',
                        b'\xca\xfe\xba\xbe', b'\xca\xfe\xba\xbf',
                        b'\xfe\xed\xfa\xce', b'\xfe\xed\xfa\xcf',
                        b'\xce\xfa\xed\xfe', b'\xcf\xfa\xed\xfe')):
        issues.add(('binary or archive', name))
    s=norm(name+'\n'+data.decode('utf8','ignore'))
    if any(x in s for x in deny):
        issues.add(('private term',name))
    if name!='tools/review.py' and re.search(brands,s.replace('腾讯音乐人原创榜','')):
        issues.add(('brand',name))
    s=s.replace('/api/ucenter/users/pub/', '/api/public/').replace('@2x.png','-2x.png')
    if name=='crates/lx-kg/src/songlist.rs':
        # The chart web route is not a home directory.
        s=s.replace('/rank/'+'home/{page}-{id}.html','/rank/').replace('/rank/'+'home/{}-{id}.html','/rank/')
    for label,pattern in rules.items():
        if label=='email' and name in notice_digests and hashlib.sha256(data).hexdigest()==notice_digests[name]:
            continue
        if re.search(pattern,s,re.I):
            issues.add((label,name))

objects={}
def add(oid,path):
    name=path.decode('utf8')
    p=Path(name)
    js_inputs={'vendor/js/'+x+'.cjs' for x in ('buffer','base64-js','ieee754')}
    if (p.suffix.lower() in '.mp3 .flac .aac .wav .opus .ogg .m4a .aiff .aif .mp4 .webm .lrc .krc .qrc .pem .p12 .key .log .db .har .sqlite .zip .bundle .mjs .cjs .ts .cso .dylib .dll .exe .lib .so .a .rlib .metallib .pdb .msi .dmg .pkg .deb .rpm .appimage .wasm .sys .o .obj .tgz .tar .gz .7z'.split() and name not in js_inputs
        or p.name.startswith('.env') or set(p.parts)&{'.pi','userapi','store','cache','.codex'}
        or (p.suffix.lower()=='.js' and name not in {'crates/lx-userapi/src/js/'+f for f in ('buffer.js','prelude.js')})):
        issues.add(('forbidden file',name))
    objects.setdefault(oid,set()).add(name)
for row in git('ls-files','-s','-z').split(b'\0'):
    if row:
        info,path=row.split(b'\t',1)
        if info.split()[0] not in [b'100644',b'100755']:
            sys.exit('Unexpected file mode')
        add(info.split()[1],path)
# The release unit is HEAD and its parents, not unrelated remote branches.
if git('rev-parse','--is-shallow-repository').strip() == b'true':
    sys.exit('Full candidate history required')
for row in git('rev-list','--objects','HEAD').splitlines():
    oid,sep,path=row.partition(b' ')
    if sep and path:
        add(oid,path)
scan('history',git('log','HEAD','--format=%an %ae %cn %ce %B'))
proc=subprocess.Popen(['git','cat-file','--batch'],stdin=subprocess.PIPE,stdout=subprocess.PIPE)
for oid,names in objects.items():
    proc.stdin.write(oid+b'\n')
    proc.stdin.flush()
    _,kind,size=proc.stdout.readline().split()
    data=proc.stdout.read(int(size))
    if proc.stdout.read(1)!=b'\n':
        sys.exit('Invalid git stream')
    if kind==b'blob':
        for name in names:
            scan(name,data)
proc.stdin.close()
if proc.wait() or issues:
    for label,name in sorted(issues):
        print(label, 'in tracked object', sorted(objects.keys()).index(next(k for k,v in objects.items() if name in v)) if name!='history' else 'history')
    sys.exit(1)
print('Privacy checks passed. External terms:',len(deny))
required=set('privacy upstream assets js dependencies kw kg tx wy mg bili scripts ci'.split())
review=json.loads(Path('docs/review.json').read_text(encoding='utf-8'))
if set(review)!=required:
    sys.exit('Review register incomplete')
audit=Path("docs/audit.md").read_text(encoding="utf-8")
for key, item in review.items():
    heading = "kw / kg / tx / wy / mg" if key in {"kw","kg","tx","wy","mg"} else key
    anchor = heading.replace(" / ", "--")
    if (item.get("status") not in {"blocked", "approved", "notice", "known-risk"}
            or item.get("evidence") != "docs/audit.md#" + anchor
            or audit.splitlines().count("## " + heading) != 1
            or not item.get("scope", "").strip()):
        sys.exit("Invalid review record: " + key)
paths = git('ls-files','-z').decode().strip('\0').split('\0')
verify_vendor(paths)
verify_notices(review, paths)
if risks := known_risks(review):
    print('Known risk: TME distribution (' + '/'.join(risks)
          + '). See docs/source-policy.md#tme', flush=True)
if args.source or args.package or args.release:
    target = 'all' if args.release else args.package
    packages = json.loads(Path('docs/package-review.json').read_text(encoding='utf-8')) if target else {}
    pending = blockers(review, packages, target)
    if target:
        accepted = [k for k, entry in review.items() if disclosed(k, entry)]
        if accepted:
            print("Known package risks: " + ", ".join(accepted) + " (docs/source-policy.md#packages)", flush=True)
        problems = artifact_checks(packages, target, args.artifact_dir)
        pending.extend(problems)
        for name in TARGETS if target == 'all' else (target,):
            if (packages[name]["notices"]["status"] == "approved"
                    and not any(error.startswith(name + "/") for error in problems)):
                verify_payload(args.artifact_dir / packages[name]["artifact"]["file"], name)
    if not deny:
        pending.append('private-terms')
    if git('status','--porcelain'):
        pending.append('uncommitted-files')
    for script in (['bundle_js.py','--check'],['upstream.py'],['platforms.py'],['sources.py']):
        subprocess.run([sys.executable, 'tools/' + script[0], *script[1:]], check=True)
    if pending:
        sys.exit('Publication blocked. Pending: '+', '.join(pending))
    print('Review passed for', target or 'source', '(no publication performed)')
