"""Generate a local-only license inventory from Cargo metadata. Python 3.11+."""
import argparse, hashlib, json, subprocess, tomllib
from pathlib import Path
import attributions

args=argparse.ArgumentParser()
args.add_argument('--all-targets',action='store_true',help='Requires cargo fetch --locked before offline metadata')
args.add_argument('--output',type=Path,default=Path('docs/dependencies.tsv'))
args.add_argument('--strict',action='store_true')
args.add_argument('--write-notices',action='store_true')
args.add_argument('targets',nargs='*')
options=args.parse_args()
lock=tomllib.loads(Path('Cargo.lock').read_text())['package']
upstream=json.loads(Path('docs/upstream-licenses.json').read_text())
references=json.loads(Path('docs/license-references.json').read_text())
packages={}
for target in ([None] if options.all_targets else options.targets or ['x86_64-apple-darwin']):
    cmd=['cargo','metadata','--locked','--offline','--all-features','--format-version','1']
    if target:
        cmd.extend(['--filter-platform',target])
    for item in json.loads(subprocess.check_output(cmd))['packages']:
        packages[item['name'],item['version'],item.get('source')]=item
rows=['package\tversion\tdeclared_license\tlicense_text_evidence']
sections={}
unknown=missing=0
for item in lock:
    key=item['name'],item['version'],item.get('source')
    pkg=packages.get(key,{})
    declared=pkg.get('license') or 'REVIEW'
    evidence=[]
    if pkg:
        folder=Path(pkg['manifest_path']).parent
        files={p for p in folder.iterdir() if p.name.upper().startswith(('LICENSE','COPYING','LICENCE','NOTICE'))}
        if pkg.get('license_file'):
            files.add(Path(pkg['license_file']))
        if not item.get('source') and not files:
            files.add(Path('LICENSE'))
        evidence=sorted(set(hashlib.sha256(f.read_bytes()).hexdigest() for f in files if f.is_file()))
    label=' '.join(key[:2])
    if pkg and not evidence and label in upstream:
        record=upstream[label]
        repo=(pkg['repository'] or '').rstrip('/').removesuffix('.git')
        vcs=folder/'.cargo_vcs_info.json'
        rev=json.loads(vcs.read_text())['git']['sha1'] if vcs.exists() else (key[2] or '').split('#')[-1]
        if repo!='https://github.com/'+record['repo'] or rev!=record['revision']:
            raise SystemExit('Upstream revision mismatch: '+label)
        for oid,digest in record['files'].values():
            data=Path('licenses/upstream',oid+'.txt').read_bytes()
            if hashlib.sha256(data).hexdigest()!=digest:
                raise SystemExit('Upstream license changed: '+label)
            evidence.append('upstream:'+digest)
    if pkg and not evidence and label in references:
        choice,filename,digest=references[label]
        if choice not in declared.replace('/', ' ').split() or hashlib.sha256(Path(filename).read_bytes()).hexdigest()!=digest:
            raise SystemExit('License reference mismatch: '+label)
        sections[label]=attributions.credit(pkg,item,choice,filename)
        evidence=['attributed:'+choice+':'+digest+':'+attributions.fingerprint(sections[label])]
    if declared=='REVIEW': unknown+=1
    elif not evidence: missing+=1
    rows.append('\t'.join([*key[:2],declared,','.join(evidence) or 'REVIEW']))
if options.write_notices and not options.all_targets:
    raise SystemExit('Regenerate notices using --all-targets')
if options.all_targets:
    if set(sections)!=set(references):
        raise SystemExit('Attribution set changed. Review license-references.json')
    notices=Path('licenses/ATTRIBUTIONS.txt')
    expected=attributions.document(sections)
    if options.write_notices:
        notices.write_bytes(expected)
    elif notices.read_bytes()!=expected:
        raise SystemExit('Stale supplemental notices')
options.output.write_bytes(('\n'.join(rows)+'\n').encode())
print(len(lock),'packages,',unknown,'unverified declarations,',missing,'packages lacking any license evidence')
print(len(sections),'supplemental attributions verified')
if options.strict and (unknown or missing):
    raise SystemExit('License clearance incomplete')
