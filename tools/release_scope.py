"""Keep source readiness independent of desktop binary distribution."""
from pathlib import Path
import hashlib
import io
import zipfile
import json

TARGETS = ('macos-arm', 'macos-intel', 'linux', 'windows')
BINARY = {'sdk', 'runtime', 'notices', 'artifact'}


TME = ('kw', 'kg', 'tx')
TME_POLICY = 'docs/source-policy.md#tme'


def known_risks(records):
    return [key for key in TME if records.get(key, {}).get('status') == 'known-risk']


NOTICE_ONLY = {'upstream', 'mg', 'bili', 'wy'}


PACKAGE_POLICY = 'docs/source-policy.md#packages'


def disclosed(key, entry):
    return (entry.get("package_risk") == PACKAGE_POLICY and
            ((key in NOTICE_ONLY and entry["status"] == "notice") or
             (key in TME and entry["status"] == "known-risk" and entry.get("notice") == TME_POLICY)))


def verify_payload(path, target, current=False):
    """Check both the user-facing disclosure and the copies inside the notice bundle."""
    mac = target.startswith("macos")
    root = "RLxMusic Community.app/Contents/Resources/" if mac else "RLxMusic/"
    with zipfile.ZipFile(path) as package:
        text = package.read(root + ("Usage.txt" if mac else "README.txt"))
        data = package.read(root + "ThirdPartyNotices.zip")
    required = ("非商业", "未提供歌曲", "未导入脚本", "B 站", "KW、KG、TX", "未确认取得专项授权",
                "不授予媒体或接口使用权", "24 小时", "https://www.tencentmusic.com/zh-cn/protocol.html")
    if current:
        required += ("免责声明与已知风险", "WY、MG")
    if not all(term in text.decode("utf-8") for term in required):
        raise ValueError("Incomplete package disclosure")
    with zipfile.ZipFile(io.BytesIO(data)) as notices:
        if notices.read("使用说明.txt") != text:
            raise ValueError("Inconsistent package disclosure")
        for item in ("LICENSE", "NOTICE", "licenses/Binaryify-MIT.txt",
                     "licenses/LX-AM-NOTICE.txt", "licenses/LX-Desktop-supplement.txt"):
            if notices.read(item).replace(b"\r\n", b"\n") != Path(item).read_bytes().replace(b"\r\n", b"\n"):
                raise ValueError("Missing or changed license: " + item)


def verify_notices(records, paths):
    import tomllib
    policy = 'docs/source-policy.md'
    for key, item in records.items():
        if 'package_risk' in item:
            if (not disclosed(key, item) or policy not in paths or 'README.md' not in paths
                    or PACKAGE_POLICY not in Path('README.md').read_text(encoding='utf-8')):
                raise ValueError('Invalid package risk record: ' + key)
            sections = Path(policy).read_text(encoding='utf-8').split('\n## packages\n')
            if len(sections) != 2 or '安装包免责声明与已知风险' not in sections[1].split('\n## ')[0]:
                raise ValueError('Missing package disclosure')
        if item.get('status') == 'known-risk':
            if (key not in TME or item.get('notice') != TME_POLICY
                    or policy not in paths or 'README.md' not in paths):
                raise ValueError('Invalid source risk: ' + key)
            readme = Path('README.md').read_text(encoding='utf-8')
            sections = Path(policy).read_text(encoding='utf-8').split('\n## tme\n')
            if (TME_POLICY not in readme or 'TME' not in readme
                    or len(sections) != 2):
                raise ValueError('Missing TME disclosure')
            section = sections[1].split('\n## ')[0]
            if not all(term in section for term in
                       (key.upper(), '已知风险', 'https://www.tencentmusic.com/zh-cn/protocol.html')):
                raise ValueError('Incomplete TME disclosure: ' + key)
            continue
        if item.get('status') != 'notice':
            continue
        if (key not in NOTICE_ONLY or policy not in paths
                or item.get('notice') != policy + '#' + key
                or policy not in Path('README.md').read_text(encoding='utf-8')):
            raise ValueError('Missing or unsupported source notice: ' + key)
        body = Path(policy).read_text(encoding='utf-8')
        sections = body.split('\n## ' + key + '\n')
        if len(sections) != 2 or not sections[1].split('\n## ')[0].strip():
            raise ValueError('Missing source notice text: ' + key)
        if key == 'wy':
            license_path = 'licenses/Binaryify-MIT.txt'
            if (license_path not in paths or 'NOTICE' not in paths
                    or license_path not in Path('NOTICE').read_text(encoding='utf-8')):
                raise ValueError('Missing WY MIT attribution')
        if key == 'bili':
            service = tomllib.loads(Path('crates/lx-service/Cargo.toml').read_text(encoding='utf-8'))
            if service['features']['default'] or not service['dependencies']['bili-dl']['optional']:
                raise ValueError('Review changed optional service defaults')


def blockers(records, packages, target=None):
    pending = []
    shared = []
    for name, entry in records.items():
        status = entry['status']
        if status == 'approved' or (target is not None and disclosed(name, entry)):
            continue
        if status == 'notice' and name in NOTICE_ONLY:
            if target is not None:
                # Default archives with verified exclusions do not ship this service.
                if name == 'bili' and all(
                    packages.get(t, {}).get('artifact', {}).get('mode') == 'default'
                    and packages[t].get('notices', {}).get('status') == 'approved'
                    and packages[t]['notices'].get('bili_included') is False
                    for t in (TARGETS if target == 'all' else (target,))
                ):
                    continue
                pending.append('usage/' + name)
        elif name in TME:
            if (target is None and status == 'known-risk'
                    and entry.get('notice') == TME_POLICY):
                continue
            shared.append(name)
        else:
            pending.append(name)
    if shared:
        pending.append('tme-distribution(' + '/'.join(shared) + ')')
    if target is None:
        return pending
    if target not in (*TARGETS, 'all') or set(packages) != set(TARGETS):
        raise ValueError('Unexpected target or incomplete package register')
    for name in TARGETS if target == 'all' else (target,):
        entry = packages[name]
        if set(entry) != BINARY:
            raise ValueError('Incomplete package checks for ' + name)
        for check, item in entry.items():
            if item.get('status') not in ('approved', 'blocked') or not item.get('evidence','').strip():
                raise ValueError('Missing package evidence for ' + name)
            if item['status'] != 'approved':
                pending.append(name + '/' + check)
    return pending


def artifact_checks(packages, target, directory):
    """Never transfer approvals to a different archive or a missing build."""
    problems = []
    for name in TARGETS if target == "all" else (target,):
        checks = packages[name]
        if not any(item["status"] == "approved" for item in checks.values()):
            continue
        record = checks["artifact"]
        filename = record.get("file", "")
        if not filename or Path(filename).name != filename or "/" in filename or "\\" in filename:
            problems.append(name + "/archive-name")
            continue
        if directory is None or not (directory / filename).is_file():
            problems.append(name + "/archive-required")
            continue
        with (directory / filename).open("rb") as stream:
            sha = hashlib.file_digest(stream, "sha256").hexdigest()
        if sha != record.get("sha256"):
            problems.append(name + "/archive-mismatch")
    return problems


def verify_vendor(paths):
    pins = json.loads(Path('docs/bundled-files.json').read_text(encoding='utf-8'))
    covered = {p for p in paths if p.startswith(('vendor/', 'licenses/')) or p in
               ('NOTICE','LICENSE','app/src/widgets/slider.rs','crates/lx-userapi/src/js/buffer.js')}
    if covered != set(pins):
        raise ValueError('Bundled code or notice inventory changed')
    for name, sha in pins.items():
        data = Path(name).read_bytes()
        if hashlib.sha256(data.replace(b'\r\n',b'\n')).hexdigest() != sha:
            raise ValueError('Bundled file needs review: ' + name)
