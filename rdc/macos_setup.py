"""Capability-scoped macOS setup through ordinary OS permission prompts."""
from pathlib import Path
import sys
import shlex

from .errors import RDCError
from .windows import MacWindowBackend, permission_recovery


def setup_status(state_dir, request=None, capability='all'):
    if sys.platform != 'darwin':
        raise RDCError('platform_unavailable', 'Native window permission setup requires macOS 14 or later. Headless browsers do not need these permissions.')
    if request not in (None, 'accessibility', 'screen-recording'):
        raise ValueError('Unknown macOS permission')
    if capability not in ('all', 'capture', 'resize'):
        raise ValueError('Unknown native-window capability')
    backend = MacWindowBackend(state_dir)
    status = backend('permissions')
    dispatched = False
    if request and status.get(request.replace('-', '_')) is not True:
        backend('request_permission', permission=request)
        dispatched = True
        # A displayed prompt is never evidence of a grant.
        status = backend('permissions')
    capture = status.get('screen_recording') is True
    accessibility = status.get('accessibility') is True
    resize = capture and accessibility
    ready = capture if capability == 'capture' else resize
    missing = []
    if not capture:
        missing.append(permission_recovery(state_dir, 'screen-recording', capability))
    if capability != 'capture' and not accessibility:
        missing.append(permission_recovery(state_dir, 'accessibility', capability))
    return {'platform':'macOS', 'screen_recording':capture, 'accessibility':accessibility,
            'ready':ready, 'capability':capability, 'capabilities':{'capture':capture, 'resize':resize},
            'request':request, 'request_dispatched':dispatched,
            'helper_path':str(Path(state_dir)/'native-window-helper'/'RDC Window Preview.app'),
            'owner_action_required':not ready, 'next_steps':missing,
            'note':'These permissions apply only to RDC Window Preview. Terminal work and independent browser work do not require Screen Recording. Native desktop input has separate authorization.'}


def print_walkthrough(report):
    print('RDC native-window setup')
    print(f"Screen Recording (capture): {'allowed' if report['screen_recording'] else 'needs your permission'}")
    print(f"Accessibility (resize): {'allowed' if report['accessibility'] else 'needs your permission'}")
    print(f"Helper: {report['helper_path']}")
    if not report['ready']:
        for recovery in report['next_steps']:
            print('Request permission: ' + shlex.join(recovery['request_argv']))
            print('Verify permission: ' + shlex.join(recovery['verify_argv']))
            for step in recovery['steps']:
                print(step)
        print('After granting access, run the supplied verification command. Keep the same preview binding; inspect its current state before retrying a resize.')
    else:
        print(f"Requested capability ({report['capability']}) is ready.")
    print(report['note'])
    print('Only requested setup displays permission prompts. A prompt alone does not confirm access; recheck after a helper update.')
