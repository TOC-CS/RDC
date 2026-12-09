"""Classify RDC updates in CI without publishing or handling credentials."""
import argparse
import json
from pathlib import Path
import subprocess
from urllib.parse import urlsplit

ROOT = Path(__file__).resolve().parents[1]


def classify(paths):
    kinds = set()
    for p in paths:
        if p in ('plugin.json','mcp.json','.mcp.json','.app.json') or p.startswith(
                ('skills/','assets/','rdc/assets/','.codex-plugin/')):
            kinds.add('package')
        elif p.startswith(('rdc/','deploy/','cloud-gateway/')) or p == 'pyproject.toml':
            kinds.add('runtime')
    return sorted(kinds)


def https(value):
    u = urlsplit(value or '')
    return u.scheme == 'https' and bool(u.hostname) and not u.username and not u.password


def blockers(ui, config):
    reasons = []
    for field in ('websiteURL','supportURL','privacyPolicyURL','termsOfServiceURL'):
        if not https(ui.get(field)):
            reasons.append('Missing public HTTPS listing field '+field)
    servers = config.get('mcpServers',{})
    if len(servers) != 1:
        reasons.append('Select one verified public RDC server')
    for server in servers.values():
        ext = server.get('extensions',{}).get('com.openai',{})
        if ext.get('tunnelId'):
            reasons.append('Exclude the private owner tunnel from public distribution')
        if server.get('type') != 'streamable-http' or not https(server.get('url')):
            reasons.append('Public web release needs an independently verified HTTPS connection')
        if ext.get('auth',{}).get('type') not in ('oauth','mixed'):
            reasons.append('Verify user authentication and device isolation for the hosted release')
    return reasons


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--base', help='Trusted Git commit used for the change comparison')
    parser.add_argument('--require-public-inputs',action='store_true')
    args = parser.parse_args()
    files = subprocess.check_output(['git','diff','--name-only',args.base,'--'] if args.base
                                    else ['git','ls-files'],cwd=ROOT,text=True).splitlines()
    kinds = classify(files)
    print('# RDC update review')
    if 'package' in kinds:
        print('* Package files changed or are in the initial inventory. Prepare a versioned ZIP for review.')
    if 'runtime' in kinds:
        print('* Runtime files changed or are in the initial inventory. Test and deploy separately. OpenAI checks eligible hosted tool changes after publication.')
    if not kinds:
        print('* No tracked package or runtime changes detected.')
    ui = json.loads((ROOT/'plugin.json').read_text())['extensions']['com.openai']['interface']
    reasons = blockers(ui,json.loads((ROOT/'mcp.json').read_text()))
    print('\n## Public web release checks\n')
    for reason in reasons:
        print('* '+reason)
    print('* Separately confirm old listing removal, verified TOC Ministries identity, visible artwork, per-user authorization, review evidence and approval.')
    print('\nThis check never submits or publishes a release.')
    if reasons and args.require_public_inputs:
        raise SystemExit(1)


if __name__ == '__main__':
    main()
