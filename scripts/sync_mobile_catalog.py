"""Update only native mobile descriptors in a candidate gateway asset file."""
import argparse
import json
from pathlib import Path
from rdc.mobile import _catalog


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('assets', type=Path)
    path = parser.parse_args().assets
    data = json.loads(path.read_text())
    new = {t['name']: t for t in _catalog()}
    updated = []
    seen = set()
    for tool in data['catalog']:
        name = tool['name']
        if name.startswith('rdc_mobile_'):
            if name in seen or name not in new or set(tool) - set(new[name]):
                raise ValueError('Review duplicate, extra or customized mobile descriptors first')
            seen.add(name)
            tool = new[name]
        updated.append(tool)
    updated.extend(tool for name, tool in new.items() if name not in seen)
    data['catalog'] = updated
    path.write_text(json.dumps(data, ensure_ascii=False, separators=(',', ':')) + '\n')


if __name__ == '__main__':
    main()
