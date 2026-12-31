"""Local owner CLI. Authentication tokens never leave the owner process."""
from pathlib import Path
import json
import sys

from .cli import read_secret


def owner_command(state, port, group, action, minutes=480, request_id=None):
    if not 1 <= port <= 65535:
        raise ValueError('port must be between 1 and 65535')
    if action in ('authorize', 'authorize-chrome', 'approve') and not sys.stdin.isatty():
        raise ValueError('Start this explicit owner action in your local interactive terminal.')
    import httpx
    token = read_secret(Path(state) / 'owner-token')
    with httpx.Client(base_url=f'http://127.0.0.1:{port}',
                      headers={'Authorization': 'Bearer ' + token},
                      trust_env=False, follow_redirects=False,
                      timeout=httpx.Timeout(230.0, connect=5.0)) as client:
        def call(method, path, value=None):
            kwargs = {} if value is None else {'json': value}
            response = client.request(method, path, **kwargs)
            try:
                result = response.json()
            except ValueError:
                raise ValueError('The selected local worker did not return an owner response.') from None
            if response.status_code != 200 or result.get('ok') is False:
                error = result.get('error', {})
                message = error.get('message') if isinstance(error, dict) else error
                raise ValueError(message or 'Local owner action failed.')
            return result

        if group == 'native-control':
            if action == 'status':
                result = call('GET', '/api/native-control')
            elif action == 'authorize-chrome':
                print('Authenticate locally to allow signed-in Chrome tab control only.', flush=True)
                result = call('POST', '/api/native-control/authorize-chrome', {'duration_minutes': minutes})
            elif action == 'revoke-chrome':
                result = call('POST', '/api/native-control/revoke-chrome', {})
            elif action == 'authorize':
                if type(minutes) is not int or not 15 <= minutes <= 480:
                    raise ValueError('Choose 15 to 480 minutes.')
                print('macOS may request local authentication for native mouse and keyboard control.',
                      flush=True)
                result = call('POST', '/api/native-control/authorize',
                              {'duration_minutes': minutes})
            else:
                result = call('POST', '/api/native-control/revoke', {})
        elif action in ('pause', 'resume'):
            result = call('POST', '/api/pause', {'paused': action == 'pause'})
        else:
            from uuid import UUID
            status = call('GET', '/api/status')
            requests = [row for row in status.get('approvals', [])
                        if row.get('status') == 'pending']
            if action == 'list':
                result = {'ok': True, 'requests': [
                    {'id': row['id'], 'name': row['name'], 'status': row['status']}
                    for row in requests]}
            else:
                if not request_id or str(UUID(request_id)) != request_id:
                    raise ValueError('Supply the exact pending request UUID.')
                request = next((row for row in requests if row['id'] == request_id), None)
                if request is None:
                    raise ValueError('The specified request is no longer pending.')
                if action == 'approve':
                    print(json.dumps({'id': request['id'], 'name': request['name'],
                                      'arguments': request['arguments']}, indent=2))
                    if input('Type APPROVE followed by the exact request UUID: ').strip() != 'APPROVE ' + request_id:
                        raise ValueError('No approval was sent.')
                result = call('POST', '/api/decision',
                              {'request_id': request_id, 'approve': action == 'approve'})
        print(json.dumps(result, indent=2))
    return 0
