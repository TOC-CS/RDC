"""Check the exact RDC release archive and private visual review records. Never publish."""
import argparse
import hashlib
import json
from pathlib import Path
import zipfile

BRAND = 'TOC Ministries'
LOGO = 'c7913982b486196ed9f7e4f824f267ef69f1a1cd4e855da53d242874d0a03ac0'
SCREENS = ('publisher_identity', 'directory_card', 'detail_page', 'install_dialog',
           'installed_listing', 'composer', 'connection_settings', 'publication_media')
SLOTS = ('logo', 'logoDark', 'composerIcon', 'composerIconDark')


def digest(data):
    return hashlib.sha256(data).hexdigest()


def package_issues(files):
    errors = []
    for path in ('plugin.json', '.codex-plugin/plugin.json'):
        if path not in files:
            if path == 'plugin.json':
                errors.append('Missing root manifest')
            continue
        manifest = json.loads(files[path])
        ui = (manifest.get('interface', {}) if path.startswith('.') else
              manifest.get('extensions', {}).get('com.openai', {}).get('interface', {}))
        if manifest.get('author') != {'name': BRAND}:
            errors.append(path + ' must credit only TOC Ministries')
        for key, value in [('displayName', 'RDC'), ('developerName', BRAND),
                           ('shortDescription', 'Remote Desktop Commander')]:
            if ui.get(key) != value:
                errors.append(path + ' incorrect ' + key)
        for slot in SLOTS:
            name = str(ui.get(slot, '')).removeprefix('./')
            if digest(files.get(name, b'')) != LOGO:
                errors.append(path + ' missing or different artwork for ' + slot)
    return errors


def review_issues(record, archive_hash, folder):
    errors = []
    if record.get('archive_sha256') != archive_hash:
        errors.append('Visual review does not identify this exact release archive')
    if record.get('verified_publisher') != BRAND:
        errors.append('TOC Ministries publisher identity is unverified')
    if record.get('three_old_listings_removed') is not True:
        errors.append('Old listing removal remains unconfirmed')
    for screen in SCREENS:
        row = record.get('screens', {}).get(screen, {})
        evidence = row.get('evidence', [])
        if row.get('reviewed_and_correct') is not True or not evidence:
            errors.append('Missing visual approval for ' + screen)
            continue
        for item in evidence:
            p = (folder / item['file']).resolve()
            if (folder.resolve() not in p.parents or not p.is_file()
                    or digest(p.read_bytes()) != item.get('sha256')):
                errors.append('Missing or changed visual evidence for ' + screen)
    return errors


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('archive', type=Path)
    parser.add_argument('review', type=Path)
    args = parser.parse_args()
    with zipfile.ZipFile(args.archive) as z:
        if len(set(z.namelist())) != len(z.namelist()):
            raise SystemExit('HOLD: duplicate archive entries')
        files = {n:z.read(n) for n in z.namelist() if not n.endswith('/')}
    errors = package_issues(files)
    record = json.loads(args.review.read_text()) if args.review.is_file() else {}
    errors += review_issues(record, digest(args.archive.read_bytes()), args.review.parent)
    if errors:
        print('HOLD')
        print(*errors, sep='\n')
        raise SystemExit(1)
    print('Brand files and recorded visual reviews match this archive.')
    print('This check cannot inspect live screens, grant approval or publish.')


if __name__ == '__main__':
    main()
