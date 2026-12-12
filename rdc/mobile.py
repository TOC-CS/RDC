"""Owner-configured native Appium sessions, separate from browser automation.

Only fixed protocol operations cross the driver boundary. Driver URLs,
capabilities, native XML, element IDs, and exception payloads stay private.
"""
from __future__ import annotations

from contextlib import contextmanager

import base64
import copy
import hashlib
import http.client
import io
import ipaddress
import json
import math
import re
import struct
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid
import xml.etree.ElementTree as ET

from jsonschema import Draft202012Validator

from .errors import RDCError


MAX_SESSIONS = 8
MAX_RESPONSE_BYTES = 12 * 1024 * 1024
MAX_XML_BYTES = 1024 * 1024
MAX_IMAGE_BYTES = 8 * 1024 * 1024
ELEMENT_KEY = 'element-6066-11e4-a52e-4f735466cecf'
INPUT_NOTICE = ('Native actions use the selected device screen and may interrupt its user. '
                'Use a separate simulator, emulator, or dedicated device for independent work.')
MESSAGES = {
    'invalid_config': 'Invalid mobile profile. Use an owner-defined native Android/UiAutomator2 or iOS/XCUITest profile with a safe endpoint and flat capabilities.',
    'invalid_arguments': 'Invalid mobile arguments. Use the advertised tool schema and current observation.',
    'unknown_tool': 'Unknown mobile tool.',
    'direct_terminal_disabled': 'Owner opt-in is required for the direct iOS sandbox terminal.',
    'direct_terminal_unavailable': 'Exact trusted developer connection or compatible companion build is unavailable.',
    'direct_terminal_conflict': 'Request identity conflicts with the original configured device or command.',
    'direct_terminal_unknown': 'An earlier command on this device has an unknown outcome. Recover the exact receipt without replay.',
    'direct_terminal_journal_full': 'Direct terminal journal capacity reached. Owner review is required.',
    'direct_terminal_recovery_required': 'Direct terminal journal could not be verified. Owner inspection is required.',
    'direct_terminal_not_found': 'This request was not admitted by this worker.',
    'ios_app_launch_disabled': 'The owner must explicitly enable direct CoreDevice iOS app launch.',
    'ios_app_outcome_unknown': 'The app launch may have occurred. Inspect the device; do not replay it.',
    'ios_app_launch_unavailable': 'The exact app launch could not proceed. Prepare the owner-configured application again after inspecting the device.',
    'mirror_disabled': 'Owner opt-in and a desktop grant are required for Apple iPhone Mirroring.',
    'mirror_unavailable': 'The exact Apple iPhone Mirroring window or menu is unavailable. No other window was selected.',
    'mirror_outcome_unknown': 'Mirroring menu dispatch could not be confirmed. Inspect the phone; do not replay the action.',
    'developer_preflight_conflict': 'Close native mobile sessions before running developer-service diagnostics.',
    'mirror_conflict': 'Close native mobile sessions before using the separate owner-mediated mirroring route.',
    'closed': 'Mobile adapters are closed.',
    'profile_not_found': 'The owner has not configured that mobile profile.',
    'session_limit': 'At most eight mobile sessions may run. Close an existing session first.',
    'profile_in_use': 'This profile or its configured native device already has a session. Inspect or close that session before starting another.',
    'session_not_found': 'The mobile session does not exist in this worker.',
    'mobile_driver_error': 'The native driver rejected the request. No driver payload was returned. Inspect the device before repeating an input.',
    'mobile_unavailable': 'The native driver is unavailable or timed out. The action may have occurred; inspect the device before repeating it.',
    'mobile_protocol_error': 'The native driver returned an unsupported or malformed response.',
    'mobile_session_gone': 'The native driver reports that this session no longer exists. Close its RDC session record before starting the profile again.',
    'mobile_cleanup_required': 'Mobile setup or cleanup could not be confirmed. List mobile sessions and close the retained session before using that profile again.',
    'mobile_creation_unknown': 'Session creation could not be confirmed and no driver ID was received. The owner must inspect the configured Appium server and resolve any session before restarting RDC. This profile will not be started again automatically.',
    'mobile_app_outcome_unknown': 'Application lifecycle outcome could not be verified. Inspect the exact configured app state; do not replay the action.',
    'mobile_app_scope_required': 'Choose an authorized app profile and verify its foreground state before native input.',
    'mobile_native_required': 'This profile must remain in the native NATIVE_APP context. Webviews belong in a separately configured browser workflow.',
    'output_limit': 'The native driver response exceeds the permitted output size.',
    'observation_failed': 'Native observation failed. No hierarchy or control content was returned.',
    'stale_observation': 'The native observation is stale. Observe the current screen before acting.',
    'secure_input_required': 'This is a native secure field. The owner must enter the value on the device; native credential-provider filling is not available.',
    'screenshot_redaction_required': 'This native session contains or previously exposed a secure field. Safe image masking is unavailable, so no screenshot was returned. Do not bypass this refusal with another capture route.',
    'screenshot_failed': 'Native screenshot privacy or capture could not be verified. No image was returned.',
    'mobile_app_discovery_disabled': 'Installed application discovery requires an owner-enabled iOS device profile.',
    'timed_contacts_unqualified': 'Experimental timed contact input requires an explicitly enabled original iOS qualification profile. The current native driver has not passed physical contact accuracy qualification.',
    'local_dispatch_deadline': 'The owner-local control budget expired before native input was submitted. No input was sent.',
    'visual_frame_required': 'Visual input requires a fresh privacy-verified frame of one unambiguous full-screen iOS window. Inspect a new frame; never replay uncertain input.',
    'compact_preview_unavailable': 'Compact mobile previews require the optional Pillow mobile extra. No image was returned.',
}


def fail(code):
    raise RDCError(code, MESSAGES[code]) from None


def validate_mobile_profiles(profiles):
    """Validate owner configuration without returning private field values."""
    try:
        if not isinstance(profiles, dict) or len(profiles) > 32:
            fail('invalid_config')
        for alias, profile in profiles.items():
            if (not isinstance(alias, str) or not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_-]{0,63}', alias)
                    or not isinstance(profile, dict)
                    or set(profile) != {'platformName', 'automationName', 'endpoint', 'capabilities'}):
                fail('invalid_config')
            if (profile['platformName'], profile['automationName']) not in (
                    ('Android', 'UiAutomator2'), ('iOS', 'XCUITest')):
                fail('invalid_config')
            endpoint = profile['endpoint']
            if not isinstance(endpoint, str) or not 1 <= len(endpoint) <= 4096 or any(c.isspace() or ord(c) < 32 for c in endpoint):
                fail('invalid_config')
            parsed = urllib.parse.urlsplit(endpoint)
            hostname = parsed.hostname
            if (not hostname or parsed.username is not None or parsed.password is not None
                    or parsed.query or parsed.fragment or parsed.port == 0):
                fail('invalid_config')
            try:
                loopback = ipaddress.ip_address(hostname).is_loopback
            except ValueError:
                loopback = hostname.lower() == 'localhost'
            if parsed.scheme != 'https' and not (parsed.scheme == 'http' and loopback):
                fail('invalid_config')
            caps = profile['capabilities']
            if (not isinstance(caps, dict) or len(caps) > 64
                    or any(not isinstance(k, str) or not 1 <= len(k) <= 128 for k in caps)
                    or len(json.dumps(caps, allow_nan=False).encode()) > 32768):
                fail('invalid_config')
            if set(caps) & {'platformName', 'appium:platformName', 'automationName', 'appium:automationName', 'appium:options', 'browserName'}:
                fail('invalid_config')
            if any(':' not in key and key not in ('acceptInsecureCerts','timeouts','unhandledPromptBehavior','strictFileInteractability','proxy','pageLoadStrategy','setWindowRect') for key in caps):
                fail('invalid_config')
            for key in ('autoAcceptAlerts', 'autoDismissAlerts', 'autoGrantPermissions', 'autoWebview', 'fullReset'):
                if caps.get('appium:' + key, False) is not False:
                    fail('invalid_config')
            if caps.get('appium:noReset', True) is not True:
                fail('invalid_config')
            for key in (COMPLETE_SOURCE_OPT_IN,INSTALLED_APP_OPT_IN,EXPERIMENTAL_TIMED_CONTACTS_OPT_IN,NATIVE_JPEG_OPT_IN):
                if key in caps:
                    if type(caps[key]) is not bool:
                        fail('invalid_config')
                    if caps[key] and (profile['platformName']!='iOS'
                            or not isinstance(caps.get('appium:bundleId'),str)
                            or not re.fullmatch(APP_BUNDLE_PATTERN,caps['appium:bundleId'])
                            or len(caps['appium:bundleId'])>255):
                        fail('invalid_config')
            if caps.get(NATIVE_JPEG_OPT_IN, False) and (
                    parsed.scheme!='http' or hostname not in ('127.0.0.1','::1')):
                fail('invalid_config')
            udid = caps.get('appium:udid')
            if not isinstance(udid, str) or not re.fullmatch(r'[A-Za-z0-9_.:-]{1,256}', udid):
                fail('invalid_config')
            if caps.get('unhandledPromptBehavior', 'ignore') != 'ignore':
                fail('invalid_config')
            timeout = caps.get('appium:newCommandTimeout', 120)
            if type(timeout) is not int or not 30 <= timeout <= 600:
                fail('invalid_config')
    except RDCError:
        raise
    except (TypeError, ValueError, OverflowError, RecursionError):
        fail('invalid_config')


def _catalog():
    from .mobile_command_engine import descriptors
    string = {'type': 'string', 'minLength': 1, 'maxLength': 128}
    session = {'session_id': string}
    observed = session | {'observation_id': string}
    control = observed | {'handle': {'type':'string', 'pattern':r'^c[0-9]{1,3}$'}}
    post_observation = {'post_observation':{'type':'boolean'}}
    coordinates = {key:{'type':'integer', 'minimum':0, 'maximum':16384}
                   for key in ('start_x','start_y','end_x','end_y')}
    hold = {'type':'integer','minimum':0,'maximum':2000}
    point = {'type':'object','properties':{'x':coordinates['start_x'],'y':coordinates['start_y']},
             'required':['x','y'],'additionalProperties':False}
    via = {'type':'array','maxItems':7,'items':point}
    contact = {'type':'object','properties':coordinates | {'hold_ms':hold,'via':via},
               'required':list(coordinates),'additionalProperties':False}
    rows = [
        ('list', 'List owner-configured native mobile profiles and active sessions. Private connection details are omitted.', False, {}, ()),
        ('android_usb_status', 'Read only the exact owner-configured Android USB transport and existing debugging authorization. Never automatically pairs, connects over Wi-Fi, exposes device identifiers or launches apps.', False,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'}}, ('profile',)),
        ('ios_status', 'Read battery, storage, Developer Mode and trusted USB connectivity for an owner-configured iOS profile on this Mac. Auto prefers PyMobileDevice3, with libimobiledevice fallback. Go-iOS verifies identity only. Does not start automation or expose identifiers.', False,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'},'backend':{'type':'string','enum':['auto','pymobiledevice3','libimobiledevice','go-ios']}}, ('profile',)),
        ('ios_developer_preflight', 'Verify the owner-configured iOS USB Developer Mode, personalized developer image and a temporary no-root RemoteXPC tunnel. Does not mount images, install apps, pair devices, start UI automation, or expose service addresses.', False,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'}}, ('profile',)),
        ('ios_interaction_preflight', 'Inspect the exact iOS USB profile for native display, touch, hardware-button and accessibility service readiness. Does not capture screens, send input, read app content or grant input authority. Unknown lock or privacy state remains blocked.', False,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'}}, ('profile',)),
        ('ios_app_prepare', 'Verify the exact installed app and direct CoreDevice launch support for an opted-in owner-defined iOS profile. Returns a short-lived launch observation, never private app data or identifiers.', False,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'}}, ('profile',)),
        ('ios_app_launch', 'Request one owner-reviewed launch of the prepared iOS profile app without Xcode or Appium. No termination, installation, launch arguments, screen capture, or retry. Process readback does not imply foreground or native UI control.', True,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'},'observation_id':string}, ('profile','observation_id')),
        ('ios_direct_terminal_execute', 'Request one owner-reviewed direct command inside the exact configured iOS RDC development companion. Requires opt-in and trusted developer transport. Supply a unique canonical request UUID. Reusing an admitted ID only reads its receipt; no automatic replay. This is a bounded app sandbox, not an OS shell.', True,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'},
          'request_id':{'type':'string','pattern':r'^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'},
          'command':{'type':'string','minLength':1,'maxLength':4000}}, ('profile','request_id','command')),
        ('ios_direct_terminal_recover', 'Read the exact previously admitted direct terminal result. No input, launch or copy-to-device replay. Requires the original configured companion profile and request UUID.', False,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'},
          'request_id':{'type':'string','pattern':r'^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'}}, ('profile','request_id')),
        ('mirror_observe', 'Read only the exact Apple iPhone Mirroring window and available fixed navigation commands. Requires owner opt-in. No phone contents or device identity are returned.', False, {}, ()),
        ('mirror_navigate', 'Request one owner-reviewed Apple iPhone Mirroring menu action with a fresh observation. The owner must verify the Apple-selected phone. No arbitrary input, capture or retry.', True,
         {'observation_id':string,'action':{'type':'string','enum':['home','app_switcher','spotlight']}}, ('observation_id','action')),
        ('start', 'Start one native Appium session using an owner-configured profile. This may launch the configured app. Optional include_observation returns fresh controls and launch-to-ready timing in the same response.', True,
         {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'},'include_observation':{'type':'boolean'}}, ('profile',)),
        ('app_discover', 'List user-installed applications on this exact owner-enabled iOS session. Returns bounded names and opaque session-scoped app selectors, never bundle IDs or arbitrary execution authority.', False, session, ('session_id',)),
        ('app_state', 'Read the exact configured or discovered iOS app state and issue a fresh single-use lifecycle observation. Same device and driver endpoint only; no private bundle or process identifiers.', False, session | {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'}}, ('session_id','profile')),
        ('app_open', 'Open or switch to one authorized iOS app on this native session. Verify foreground and invalidate old controls. Optional include_observation returns fresh controls immediately. Never retry uncertain input.', True, session | {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'},'app_observation_id':string,'include_observation':{'type':'boolean'}}, ('session_id','profile','app_observation_id')),
        ('app_terminate', 'Close one exact owner-configured iOS app and verify it stopped. Keeps the native driver session; no automatic replay.', True, session | {'profile':{'type':'string','pattern':r'^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$'},'app_observation_id':string}, ('session_id','profile','app_observation_id')),
        ('observe', 'Read bounded native labels and fresh control handles. Editable values and secure field labels are redacted.', False, session, ('session_id',)),
        ('tap', 'Tap a current observed native control once. Optional post_observation returns fresh controls after the acknowledged input. No automatic retry follows an uncertain outcome.', True, control | post_observation, ('session_id','observation_id','handle')),
        ('fill', 'Replace text in a current nonsecure editable native control. Secure fields require owner input on the device.', True,
         control | post_observation | {'text':{'type':'string','maxLength':4000}}, ('session_id','observation_id','handle','text')),
        ('swipe', 'Swipe in native logical coordinates from a current observation. On iOS, optionally use a freshly observed noneditable control as an explicit coordinate anchor. Refresh after input; never retry an uncertain gesture.', True,
         observed | coordinates | post_observation | {'duration_ms':{'type':'integer','minimum':50,'maximum':10000}, 'anchor_handle':control['handle']},
         ('session_id','observation_id','start_x','start_y','end_x','end_y')),
        ('gesture', 'Perform one bounded simultaneous one- or two-finger iOS gesture in a freshly observed noneditable anchor. Supply up to seven via points per contact with equal leg counts and at most 2000 ms total movement. Each contact can override the common hold_ms. Optional post_frame_max_edge (320–1600) returns one verified compact frame with fresh redacted controls after the acknowledged gesture. Frame refusal preserves the input acknowledgement; never replay input. Uses logical screen coordinates.', True,
         observed | post_observation | {'anchor_handle':control['handle'], 'touches':{'type':'array','minItems':1,'maxItems':2,
                      'items':contact},
                     'move_ms':{'type':'integer','minimum':50,'maximum':2000},'hold_ms':{'type':'integer','minimum':0,'maximum':2000},
                     'post_frame_max_edge':{'type':'integer','minimum':320,'maximum':1600}},
         ('session_id','observation_id','anchor_handle','touches')),
        ('visual_gesture', 'Use logical screen coordinates from a fresh privacy-verified iOS frame with one unambiguous full-screen window. Tap, scroll, swipe, drag, or perform two simultaneous contacts with independent bounded holds. Inspect each frame before acting; never replay uncertain input.', True,
         observed | post_observation | {'touches':{'type':'array','minItems':1,'maxItems':2,
                      'items':{'type':'object','properties':coordinates | {'hold_ms':{'type':'integer','minimum':0,'maximum':2000}},'required':list(coordinates),'additionalProperties':False}},
                     'move_ms':{'type':'integer','minimum':50,'maximum':2000},'hold_ms':{'type':'integer','minimum':0,'maximum':2000},
                     'post_frame_max_edge':{'type':'integer','minimum':320,'maximum':1600}},
         ('session_id','observation_id','touches')),
        ('visual_timeline', 'Perform one continuous, bounded iOS touch timeline from a fresh verified visual frame. Up to three independently timed contacts, each with up to eight logical-coordinate waypoints and an explicit release time. A single native dispatch; never replay uncertain input. Requires an explicitly enabled original qualification profile; experimental until physically qualified.', True,
         observed | post_observation | {'contacts':{'type':'array','minItems':1,'maxItems':3,
                     'items':{'type':'object','properties':{'points':{'type':'array','minItems':1,'maxItems':8,
                         'items':{'type':'object','properties':{'at_ms':{'type':'integer','minimum':0,'maximum':3000},
                                     'x':{'type':'integer','minimum':0,'maximum':16384},
                                     'y':{'type':'integer','minimum':0,'maximum':16384}},
                                  'required':['at_ms','x','y'],'additionalProperties':False}},
                         'release_ms':{'type':'integer','minimum':50,'maximum':3000}},
                         'required':['points','release_ms'],'additionalProperties':False}},
                     'post_frame_max_edge':{'type':'integer','minimum':320,'maximum':1600}},
         ('session_id','observation_id','contacts')),
        ('screenshot', 'Capture the native screen only after privacy checks. Optional max_edge (320–1600) returns a compact JPEG without changing logical touch coordinates. include_observation returns fresh redacted controls from the same verified capture. Secure or unverifiable screens fail closed.', False, session | {'max_edge':{'type':'integer','minimum':320,'maximum':1600},'include_observation':{'type':'boolean'}}, ('session_id',)),
        ('close', 'Close the exact native driver session. A failed cleanup remains listed for explicit recovery.', True, session, ('session_id',)),
    ]
    return [{'name':'rdc_mobile_' + name, 'description':description,
        'inputSchema':{'type':'object','properties':properties,'required':list(required),'additionalProperties':False},
        'x-rdc-mutating':mutating,
        'annotations':{'readOnlyHint':not mutating,'destructiveHint':mutating,'idempotentHint':not mutating,'openWorldHint':True}}
        for name,description,mutating,properties,required in rows] + descriptors()


def _flag(attributes, key, default=False):
    raw = attributes.get(key)
    if raw is None: return default
    if raw not in ('true','false','1','0'): raise ValueError('Invalid native boolean')
    return raw in ('true','1')


def _bounds(attributes, platform):
    if platform == 'Android':
        match = re.fullmatch(r'\[(-?\d+),(-?\d+)\]\[(-?\d+),(-?\d+)\]', attributes.get('bounds',''))
        if not match: return None
        x,y,right,bottom = map(int, match.groups())
        values = (x,y,right-x,bottom-y)
    else:
        if any(k not in attributes for k in ('x','y','width','height')): return None
        values = tuple(float(attributes[k]) for k in ('x','y','width','height'))
    if any(not math.isfinite(v) or abs(v)>32768 for v in values) or values[2]<=0 or values[3]<=0:
        return None
    return dict(zip(('x','y','width','height'), values))


def _recover_keyboard_layout_visibility(rows):
    """Recover only explicit visible descendants of the keyboard-active form
    layout pattern. Never make a hidden window, interactive ancestor, keyboard
    subtree, or arbitrary invisible container transparent to input.
    """
    def window_of(row):
        while row is not None and row['kind'] != 'XCUIElementTypeWindow':
            row=row['parent']
        return row

    apps=[r for r in rows if r['kind']=='XCUIElementTypeApplication']
    keys=[r for r in rows if r['kind']=='XCUIElementTypeKeyboard'
          and r['visible'] and r['element'].get('visible')=='true']
    if len(apps)!=1 or len(keys)!=1: return
    app=apps[0]
    keyboard_window=window_of(keys[0])
    if (not app['visible'] or not app['enabled'] or not keyboard_window
            or not keyboard_window['visible'] or not keyboard_window['enabled']
            or keyboard_window['parent'] is not app): return

    def structural(row,kind,bounds):
        a=row['element'].attrib
        return (row['kind']==kind and not row['interactive']
                and not row['editable'] and not row['secure']
                and a.get('visible')=='false' and a.get('accessible')=='false'
                and a.get('enabled')=='true' and row['bounds']==bounds)

    candidates=[]
    for r in rows:
        if r['kind']!='XCUIElementTypeCollectionView' or not r['visibility_blocked']: continue
        window=window_of(r)
        if (window is None or window is keyboard_window or window['parent'] is not app
                or not window['visible'] or not window['enabled']
                or window['bounds'] is None or window['bounds']!=app['bounds']): continue
        if not structural(r,'XCUIElementTypeCollectionView',window['bounds']): continue
        parent=r['parent']; hidden_count=0
        while parent is not None and structural(parent,'XCUIElementTypeOther',window['bounds']):
            hidden_count+=1; parent=parent['parent']
        if not hidden_count or parent is None or not parent['visible'] or not parent['enabled']: continue
        if parent is not window and (parent['kind']!='XCUIElementTypeOther' or parent['interactive']
                or parent['bounds']!=window['bounds'] or parent['private_ancestor']): continue
        candidates.append(r)
    if len(candidates)!=1: return
    # Only recover the explicit descendants of this one collection. The
    # layout ancestors themselves remain hidden. Preserve all privacy scans.
    recovered={id(candidates[0])}
    for r in rows:
        parent=r['parent']
        if parent is None or id(parent) not in recovered: continue
        if (r['kind'] in ('XCUIElementTypeApplication','XCUIElementTypeWindow','XCUIElementTypeKeyboard')
                or r['element'].get('visible')!='true' or not parent['enabled']
                or r['private_ancestor']): continue
        r['visible']=True
        r['visibility_blocked']=False
        recovered.add(id(r))


def _native_tree(source, platform):
    """Parse a complete bounded native hierarchy. Never export XML or values."""
    if not isinstance(source, str) or not source or len(source)>MAX_XML_BYTES:
        raise ValueError('Invalid native source')
    encoded = source.encode('utf-8')
    if len(encoded)>MAX_XML_BYTES or '<!' in source:
        raise ValueError('Unsafe or oversized native source')
    rows = []
    stack = []
    for event, element in ET.iterparse(io.BytesIO(encoded), events=('start','end')):
        if event == 'end':
            stack.pop()
            continue
        if len(rows)>=5000 or len(stack)>=64: raise ValueError('Native source bound exceeded')
        parent = stack[-1] if stack else None
        if parent is None:
            # Appium adds this source-only wrapper; WDA XPath starts at the app.
            path = '' if platform == 'iOS' and element.tag == 'AppiumAUT' else '/*[1]'
        else:
            parent['children'] += 1
            path = parent['path'] + '/*[' + str(parent['children']) + ']'
        a = element.attrib
        wrapper = element.tag in ('hierarchy','AppiumAUT')
        kind = a.get('class', element.tag) if platform == 'Android' else a.get('type', element.tag)
        if not isinstance(kind, str) or len(kind)>160: raise ValueError('Invalid native type')
        if platform == 'Android':
            if not wrapper and not re.fullmatch(r'[A-Za-z_$][A-Za-z0-9_.$]+', kind):
                raise ValueError('Unknown Android node')
            editable = kind.endswith(('EditText','AutoCompleteTextView')) or _flag(a, 'editable')
            secure = _flag(a, 'password', default=editable)
            interactive = editable or secure or _flag(a,'clickable') or _flag(a,'long-clickable') or kind.endswith(
                ('Button','Switch','CheckBox','RadioButton','SeekBar','Spinner'))
            visible = _flag(a, 'displayed', _flag(a,'visible-to-user', True))
            label = a.get('text') or a.get('content-desc') or ''
        elif platform == 'iOS':
            if not wrapper and not re.fullmatch(r'XCUIElementType[A-Za-z]+', kind):
                raise ValueError('Unknown iOS node')
            editable = kind.endswith(('TextField','TextView'))
            secure = kind == 'XCUIElementTypeSecureTextField' or _flag(a, 'secure')
            interactive = editable or secure or kind.endswith(('Button','Switch','Cell','Link','Slider','Key','PickerWheel','SegmentedControl')) or _flag(a,'accessible')
            visible = _flag(a, 'visible', parent['visible'] if parent else True)
            label = a.get('label') or a.get('name') or ''
        else:
            raise ValueError('Unsupported native platform')
        # SwiftUI Form may report a nonaccessible collection container as
        # invisible while its on-screen children are explicitly visible.
        # Only that structural container is transparent to visibility;
        # hidden apps, windows, controls and unspecified children stay hidden.
        collection_container = (platform == 'iOS'
            and kind == 'XCUIElementTypeCollectionView' and not interactive)
        visibility_blocked = ((parent is not None and parent['visibility_blocked'])
            or (not visible and not collection_container))
        row = {'element':element,'path':path,'parent':parent,'children':0,'wrapper':wrapper,'kind':kind,
            'editable':editable or secure,'secure':secure,'interactive':interactive,
            'visible':visible and not visibility_blocked, 'visibility_blocked':visibility_blocked,
            'enabled':_flag(a,'enabled', True),
            'bounds':_bounds(a,platform), 'label':label, 'private_branch':editable or secure,
            'private_ancestor':parent is not None and (parent['editable'] or parent['private_ancestor'])}
        rows.append(row)
        stack.append(row)
    if (not rows or not any(not r['wrapper'] for r in rows)
            or (platform=='Android' and rows[0]['element'].tag != 'hierarchy')
            or (platform=='iOS' and rows[0]['element'].tag not in ('AppiumAUT','XCUIElementTypeApplication'))):
        raise ValueError('Unknown native hierarchy')
    if platform=='iOS': _recover_keyboard_layout_visibility(rows)
    # A container's accessible label can concatenate the values of its children.
    for row in reversed(rows):
        if row['parent'] is not None and row['private_branch']:
            row['parent']['private_branch'] = True
    controls, handles, text = [], {}, []
    text_length, controls_truncated, text_truncated = 0, False, False
    for row in rows:
        # Child accessibility nodes can expose a field's value in labels or
        # provide another editable handle inside a secure field. Only the
        # containing field is exported; all descendants are still scanned.
        if row['wrapper'] or not row['visible'] or row['private_ancestor']: continue
        label = '' if row['private_branch'] else row['label']
        if label and row['children'] == 0:
            available = max(0, 24000-text_length-(1 if text else 0))
            if len(label)>available: text_truncated = True
            if available:
                text.append(label[:available])
                text_length += min(len(label),available) + (1 if len(text)>1 else 0)
        if not row['interactive'] or row['bounds'] is None: continue
        if len(controls)>=150:
            controls_truncated = True
            continue
        handle = 'c' + str(len(controls)+1)
        role = 'textbox' if row['editable'] else 'button' if row['kind'].endswith('Button') else 'control'
        name = 'Secure field' if row['secure'] else 'Text field' if row['editable'] else label or 'Control'
        control = {'handle':handle,'name':name[:240],'name_truncated':len(name)>240,'tag':row['kind'],
            'type':'password' if row['secure'] else 'text' if row['editable'] else 'button' if role=='button' else 'control',
            'role':role, 'secure':row['secure'],'sensitive':row['secure'], 'editable':row['editable'],
            'can_fill':row['editable'] and not row['secure'] and row['enabled'],
            'can_tap':row['enabled'], 'disabled':not row['enabled'], 'bounds':row['bounds'],
            'value':'[redacted]' if row['editable'] else '', 'value_truncated':False}
        controls.append(control)
        handles[handle] = {'path':row['path'], 'control':control}
    # Window selectors remain internal. A visible overlay, ambiguous window,
    # or non-fullscreen window must not authorize visual coordinate input.
    windows = [{'path':r['path'],'bounds':r['bounds'],'enabled':r['enabled'],
                'direct_app_child':r['parent'] is not None and r['parent']['kind']=='XCUIElementTypeApplication'}
               for r in rows if platform=='iOS' and r['kind']=='XCUIElementTypeWindow' and r['visible']]
    return {'controls':controls,'handles':handles,'visual_windows':windows,'text':'\n'.join(text),'text_truncated':text_truncated,
        'controls_truncated':controls_truncated,'control_scan_truncated':False,
        'sensitive':any(r['secure'] for r in rows), 'digest':hashlib.sha256(encoded).digest()}


def _png_dimensions(raw):
    if (not isinstance(raw, bytes) or len(raw)<33 or len(raw)>MAX_IMAGE_BYTES
            or raw[:8] != b'\x89PNG\r\n\x1a\n' or raw[8:16] != b'\0\0\0\rIHDR'):
        raise ValueError('Invalid native image')
    width,height = struct.unpack('>II', raw[16:24])
    if not (1<=width<=16384 and 1<=height<=16384) or width*height>48_000_000:
        raise ValueError('Invalid native image size')
    return width,height


def compact_preview_available():
    try:
        from PIL import Image
        return Image is not None
    except ImportError:
        return False


def _jpeg_dimensions(raw):
    # The new route is opt-in, not a relaxation of stock PNG validation.
    if (not isinstance(raw, bytes) or not 4<=len(raw)<=MAX_IMAGE_BYTES
            or raw[:2]!=b'\xff\xd8' or raw[-2:]!=b'\xff\xd9'):
        raise ValueError('Invalid native JPEG')
    try:
        from PIL import Image
    except ImportError:
        fail('compact_preview_unavailable')
    with Image.open(io.BytesIO(raw), formats=['JPEG']) as im:
        width,height=im.size
        if (not 1<=width<=16384 or not 1<=height<=16384 or width*height>48_000_000
                or getattr(im,'n_frames',1)!=1 or im.getexif().get(274,1)!=1):
            raise ValueError('Invalid native JPEG geometry or orientation')
        return width,height


def _compact_preview(raw, max_edge, source_format='PNG'):
    # This function is only called after the full native privacy/capture checks.
    # Decode a bounded image, never write an intermediate image or retain metadata.
    try:
        from PIL import Image
    except ImportError:
        fail('compact_preview_unavailable')
    if source_format not in ('PNG','JPEG'):
        raise ValueError('Unsupported compact image source')
    expected = _png_dimensions(raw) if source_format=='PNG' else _jpeg_dimensions(raw)
    with Image.open(io.BytesIO(raw), formats=[source_format]) as im:
        if im.size != expected or getattr(im,'n_frames',1) != 1:
            raise ValueError('Invalid image geometry')
        im.load()
        im.thumbnail((max_edge,max_edge), Image.Resampling.BILINEAR, reducing_gap=2.0)
        rgb = im.convert('RGB')
        rgb.info.clear()
        data = io.BytesIO()
        rgb.save(data, format='JPEG', quality=70, optimize=False)
        encoded = data.getvalue()
        if len(encoded)>MAX_IMAGE_BYTES:
            fail('output_limit')
        return encoded,rgb.width,rgb.height


def _driver_failure(method,path,raw):
    try:
        payload=json.loads(raw)
        value=payload.get('value') if isinstance(payload,dict) else None
    except (ValueError,RecursionError):
        value=None
    if isinstance(value,dict):
        if value.get('error')=='invalid session id':
            fail('mobile_session_gone')
        message=value.get('message')
        if (method=='POST' and path=='/session' and isinstance(message,str)
                and 'unable to launch webdriveragent' in message.casefold()):
            raise RDCError('mobile_driver_error',MESSAGES['mobile_driver_error'],
                           {'startup_failure':'wda_launch_failed'}) from None
    fail('mobile_driver_error')


def _destinations(path):
    for point in path.get('via', ()):
        yield point['x'], point['y']
    yield path['end_x'], path['end_y']


def _inside_anchor(paths, rect, session):
    for axis, size in (('x','width'), ('y','height')):
        low, length = rect[axis], rect[size]
        if low < 0 or length <= 0 or low + length > session[size]:
            return False
        center = low + length/2
        for path in paths:
            start = path['start_' + axis]
            shift = center + round(start-center) - start
            points = [start, *(p[axis] for p in path.get('via', ())), path['end_' + axis]]
            for point in points:
                if not (low <= point < low + length and low <= point + shift < low + length):
                    return False
    return True


def touch_actions(paths, origin, center, move_ms, hold_ms=None):
    # One dispatch with aligned ticks; independently release contacts after
    # their requested holds, without forcing the shorter hold to wait.
    actions = []
    indexed_paths = list(enumerate(paths))
    if isinstance(origin,dict) and hold_ms is not None and len(paths)>1:
        # Keep native contact indices stable as shorter contacts release.
        # Stable ordering preserves equal holds and each original logical ID.
        indexed_paths.sort(key=lambda item:item[1].get('hold_ms',hold_ms),reverse=True)
    for i, path in indexed_paths:
        sx,sy,ex,ey = (path[k] for k in ('start_x','start_y','end_x','end_y'))
        cx,cy = center
        # Resolve the observed anchor once per contact. Subsequent moves
        # retain its coordinate space and preserve the requested displacement
        # without independently rounding both endpoints around the center.
        anchored = isinstance(origin,dict)
        settle = ({'type':'pointerMove','duration':50,'origin':'pointer','x':0,'y':0}
                  if anchored else {'type':'pause','duration':50})
        seq = [{'type':'pointerMove','duration':0,'origin':origin,'x':round(sx-cx),'y':round(sy-cy)},
               {'type':'pointerDown','button':0},settle]
        for x,y in _destinations(path):
            ox,oy = (sx,sy) if anchored else (cx,cy)
            seq.append({'type':'pointerMove','duration':move_ms,'origin':'pointer' if anchored else origin,
                        'x':round(x-ox),'y':round(y-oy)})
            sx,sy = x,y
        actions.append({'type':'pointer','id':'rdc-touch' if len(paths)==1 else 'rdc-touch-'+str(i+1),
                        'parameters':{'pointerType':'touch'},'actions':seq})
    if hold_ms is None:
        for source in actions:
            source['actions'].append({'type':'pointerUp','button':0})
        return actions
    holds = [path.get('hold_ms',hold_ms) for _,path in indexed_paths]
    previous = 0
    for boundary in sorted(set(holds)):
        active = [i for i, hold in enumerate(holds) if hold >= boundary]
        for i in active:
            actions[i]['actions'].append({'type':'pause','duration':boundary-previous})
        for i in active:
            if holds[i] == boundary:
                actions[i]['actions'].append({'type':'pointerUp','button':0})
            else:
                actions[i]['actions'].append({'type':'pause','duration':0})
        previous = boundary
    return actions


def validate_timed_contacts(contacts, width, height):
    if not 1<=len(contacts)<=3: fail('invalid_arguments')
    starts=[]; windows=[]
    for contact in contacts:
        points=contact['points']; end=contact['release_ms']
        if not 1<=len(points)<=8: fail('invalid_arguments')
        times=[p['at_ms'] for p in points]
        if (any(type(t) is not int or not 0<=t<=3000 for t in times)
                or any(b<=a for a,b in zip(times,times[1:]))
                or type(end) is not int or not times[-1]<=end<=3000 or end-times[0]<50):
            fail('invalid_arguments')
        for p in points:
            if any(type(p[k]) is not int or not 0<=p[k]<bound
                   for k,bound in (('x',width),('y',height))): fail('invalid_arguments')
        starts.append((points[0]['x'],points[0]['y']))
        windows.append((times[0],end))
    if len(set(starts))!=len(starts): fail('invalid_arguments')
    windows.sort()
    if windows[0][0]!=0: fail('invalid_arguments')
    # A timeline is one continuous gesture, never unrelated actions.
    covered=windows[0][1]
    for start,end in windows[1:]:
        if start>=covered: fail('invalid_arguments')
        covered=max(covered,end)
    return covered


def timed_touch_actions(contacts, origin, center):
    """Compile independent contacts into aligned W3C ticks.
    Positive durations align the shared and per-chain clocks.
    Each contact opens and releases once; interpolation preserves endpoints.
    """
    indexed=sorted(enumerate(contacts),key=lambda item:(-item[1]['release_ms'],item[0]))
    sources=[{'type':'pointer','id':'rdc-timed-'+str(i+1),
              'parameters':{'pointerType':'touch'},'actions':[]} for i,_ in indexed]
    starts=[c['points'][0]['at_ms'] for _,c in indexed]
    ends=[c['release_ms'] for _,c in indexed]
    boundaries=sorted({t for _,c in indexed for t in
                       [c['release_ms'],*(p['at_ms'] for p in c['points'])]})
    active=set(); last={}
    def point_at(c,t):
        points=c['points']
        for a,b in zip(points,points[1:]):
            if a['at_ms']<=t<=b['at_ms']:
                ratio=(t-a['at_ms'])/(b['at_ms']-a['at_ms'])
                return tuple(round(a[k]+(b[k]-a[k])*ratio) for k in ('x','y'))
        return points[-1]['x'],points[-1]['y']
    def tick(events,duration=0):
        for i,source in enumerate(sources):
            source['actions'].append(events.get(i,{'type':'pause','duration':duration}))
    previous=0
    for t in boundaries:
        delta=t-previous
        if delta:
            moves={}
            for i in active:
                # Once the final waypoint is delivered, native pause retains
                # the contact and its offset until release. Do not resolve a
                # stationary coordinate at other contacts' later boundaries.
                # Preserve zero-displacement moves before future waypoints:
                # those prevent interpolation across an intentional dwell.
                if previous>=indexed[i][1]['points'][-1]['at_ms']:
                    continue
                target=point_at(indexed[i][1],t); old=last[i]
                moves[i]={'type':'pointerMove','duration':delta,'origin':'pointer',
                          'x':target[0]-old[0],'y':target[1]-old[1]}
                last[i]=target
            tick(moves,delta)
        lifting={i for i in active if ends[i]==t}
        if lifting:
            tick({i:{'type':'pointerUp','button':0} for i in lifting})
            active.difference_update(lifting)
        joining=[i for i,start in enumerate(starts) if start==t]
        if joining:
            initial={}
            for i in joining:
                p=indexed[i][1]['points'][0]
                last[i]=(p['x'],p['y'])
                initial[i]={'type':'pointerMove','duration':0,'origin':origin,
                            'x':round(p['x']-center[0]),'y':round(p['y']-center[1])}
            tick(initial)
            tick({i:{'type':'pointerDown','button':0} for i in joining})
            active.update(joining)
        previous=t
    return sources


EXPERIMENTAL_TIMED_CONTACTS_OPT_IN = 'rdc:experimentalTimedContacts'
# Optional native driver extension. Never forwarded as an Appium capability.
NATIVE_JPEG_OPT_IN = 'rdc:nativeJPEGFeedback'
COMPLETE_SOURCE_OPT_IN = 'rdc:completeSource'
COMPLETE_SOURCE_MAX_SEQUENCE = 2147483647
COMPLETE_SOURCE_RESULT_KEYS = {
    'schema', 'request_id', 'sequence', 'outcome', 'refusal_code', 'recovery_required',
    'privacy_latched', 'xml', 'xml_sha256', 'parameters_sha256', 'metrics',
}
COMPLETE_SOURCE_COUNT_LIMITS = {
    'bulk_snapshot_calls': 1, 'source_single_calls': 10000, 'source_batch_calls': 10000,
    'source_batch_fallbacks': 10000, 'xml_bytes': MAX_XML_BYTES + 1, 'xml_nodes': 5000,
    'xml_max_depth': 64, 'tree_nodes': 4999, 'tree_max_depth': 63, 'snapshot_parameter_count': 256,
}
COMPLETE_SOURCE_DURATION_KEYS = {
    'total_ms', 'foreground_before_ms', 'wait_ms', 'snapshot_ms',
    'validate_ms', 'serialize_ms', 'foreground_after_ms',
}


def _complete_source_settings(settings):
    """Accept the actual native settings readback, without reducing source scope."""
    flags = ('includeHittableInPageSource', 'includeNativeFrameInPageSource',
             'includeNativeAccessibilityElementInPageSource', 'includeMinMaxValueInPageSource',
             'includeCustomActionsInPageSource', 'enforceCustomSnapshots', 'rdcBatchVisibilityAttributes')
    if (not isinstance(settings, dict) or settings.get('rdcCompleteSourceEnabled') is not True
            or settings.get('useJSONSource', False) is not False
            or settings.get('pageSourceExcludedAttributes', '') != ''
            or any(settings.get(key) is not False for key in flags)
            or type(settings.get('snapshotMaxDepth')) is not int
            or not 2 <= settings['snapshotMaxDepth'] <= 64
            or type(settings.get('snapshotMaxChildren')) is not int
            or settings['snapshotMaxChildren'] != 2147483647
            or settings.get('autoClickAlertSelector') not in (None, '')
            or settings.get('defaultAlertAction') != ''):
        fail('mobile_protocol_error')
    # currentDisplayId's getter reports the effective primary display even when
    # the internal explicit display selection is nil. The native route checks nil.
    return settings['snapshotMaxDepth']


def _complete_source_tree(result, spec, session):
    """Validate a private complete-source reply through the unchanged Core parser."""
    # Apply the conservative privacy signal before validating any other field.
    if isinstance(result, dict) and result.get('privacy_latched') is True:
        session['sensitive'] = True
    if (not isinstance(result, dict) or set(result) != COMPLETE_SOURCE_RESULT_KEYS
            or type(result.get('schema')) is not int or result['schema'] != 1
            or result.get('request_id') != spec['request_id']
            or type(result.get('sequence')) is not int or result['sequence'] != spec['sequence']
            or result.get('outcome') not in ('complete', 'refused')
            or type(result.get('recovery_required')) is not bool
            or type(result.get('privacy_latched')) is not bool):
        fail('observation_failed')
    for key in ('xml_sha256', 'parameters_sha256'):
        value = result[key]
        if value is not None and (not isinstance(value, str) or not re.fullmatch(r'[0-9a-f]{64}', value)):
            fail('observation_failed')
    refusal = result['refusal_code']
    if refusal is not None and (not isinstance(refusal, str) or not re.fullmatch(r'[a-z_]{1,64}', refusal)):
        fail('observation_failed')
    metrics = result['metrics']
    if not isinstance(metrics, dict) or set(metrics) != set(COMPLETE_SOURCE_COUNT_LIMITS) | COMPLETE_SOURCE_DURATION_KEYS:
        fail('observation_failed')
    for key, maximum in COMPLETE_SOURCE_COUNT_LIMITS.items():
        if type(metrics[key]) is not int or not 0 <= metrics[key] <= maximum:
            fail('observation_failed')
    for key in COMPLETE_SOURCE_DURATION_KEYS:
        value = metrics[key]
        if type(value) not in (float, int) or not math.isfinite(value) or not 0 <= value <= 120000:
            fail('observation_failed')
    if result['outcome'] == 'refused':
        if refusal is None or result['xml'] is not None or result['xml_sha256'] is not None:
            fail('observation_failed')
        fail('screenshot_redaction_required' if session['sensitive'] else 'observation_failed')
    if (refusal is not None or result['recovery_required'] or result['privacy_latched']
            or result['xml_sha256'] is None or result['parameters_sha256'] is None):
        fail('observation_failed')
    # The complete-source mode never substitutes its own redaction/parser rules.
    source = result['xml']
    tree = _native_tree(source, 'iOS')
    if tree['sensitive']:
        session['sensitive'] = True
        fail('screenshot_redaction_required')
    if tree['control_scan_truncated']:
        fail('observation_failed')
    raw = source.encode('utf-8')
    if tree['digest'].hex() != result['xml_sha256'] or len(raw) != metrics['xml_bytes']:
        fail('observation_failed')
    # Read only the identity and shape of the same already bounded XML. No new
    # driver source request occurs, and no XML is saved or returned to tool users.
    root = ET.fromstring(raw)
    if root.tag != 'AppiumAUT' or len(root) != 1:
        fail('observation_failed')
    app = root[0]
    if (app.tag != 'XCUIElementTypeApplication' or app.get('type') != app.tag
            or app.get('bundleId') != spec['expected_bundle_id']
            or app.get('processId') != str(spec['expected_pid'])):
        fail('observation_failed')
    nodes, depth = 0, 0
    pending = [(root, 1)]
    while pending:
        node, level = pending.pop()
        nodes += 1
        depth = max(depth, level)
        if nodes > 5000 or level > 64 or (node is not app and node.tag == 'XCUIElementTypeApplication'):
            fail('observation_failed')
        pending.extend((child, level + 1) for child in node)
    if (nodes != metrics['xml_nodes'] or depth != metrics['xml_max_depth']
            or metrics['tree_nodes'] + 1 != nodes or metrics['tree_max_depth'] + 1 != depth
            or not metrics['tree_max_depth'] < spec['snapshot_max_depth']
            or metrics['bulk_snapshot_calls'] != 1 or metrics['source_single_calls'] != 0
            or metrics['source_batch_calls'] != 0 or metrics['source_batch_fallbacks'] != 0
            or not 2 <= metrics['snapshot_parameter_count'] <= 256
            or metrics['total_ms'] >= 5000
            or any(metrics[key] > metrics['total_ms'] for key in COMPLETE_SOURCE_DURATION_KEYS)):
        fail('observation_failed')
    previous_parameters = session.get('complete_source_parameters')
    if previous_parameters is not None and previous_parameters != result['parameters_sha256']:
        fail('observation_failed')
    session['complete_source_parameters'] = result['parameters_sha256']
    return tree


INSTALLED_APP_OPT_IN = 'rdc:installedAppDiscovery'
APP_BUNDLE_PATTERN = r'[A-Za-z][A-Za-z0-9-]*(?:\.[A-Za-z0-9-]+)+'
MAX_DISCOVERED_APPS = 256


class Mobile:
    def __init__(self, settings):
        profiles = getattr(settings, 'mobile_profiles', {})
        validate_mobile_profiles(profiles)
        self._profiles = copy.deepcopy(profiles)
        self._sessions = {}
        self._native_http_connections = {}
        self._native_http_lock = threading.RLock()
        self._native_dispatch_context = threading.local()
        from .ios_mirroring import Mirroring
        self._mirroring = Mirroring(settings)
        from .ios_app import IOSAppLaunch
        self._ios_app = IOSAppLaunch(settings,self._profiles)
        from .ios_direct_terminal import DirectTerminal
        self._direct_terminal = DirectTerminal(settings,self._profiles)
        self._lock = threading.RLock()
        self._status_lock = threading.Lock()
        from .mobile_preview_feed import LocalPreviewFeed
        self._local_preview_feed = LocalPreviewFeed()
        # A failed local revoke must not expose uncertain retained pixels.
        # This worker-lifetime fence cannot be reset by an input caller.
        self._preview_revoke_fault = threading.Event()
        # Independent worker-lifetime fence: uncertain owned command
        # authority must remain unusable even if session metadata fails.
        self._local_authority_fault = threading.Event()
        # Independent plain-state containment survives interrupted Event.set.
        # Pending cleanup also fences lock-free preview readers.
        self._local_cleanup_fault = False
        self._local_cleanup_pending = False
        self._preview_revoke_pending = False
        self._closed = False
        self._catalog = {row['name']:row for row in _catalog()}
        self._validators = {name:Draft202012Validator(row['inputSchema']) for name,row in self._catalog.items()}
        self._publish_status()

    def catalog(self):
        return copy.deepcopy(list(self._catalog.values()))

    def status(self):
        # Reads never acquire the execution lock or wait for native driver I/O.
        with self._status_lock:
            snapshot = copy.deepcopy(self._status_snapshot)
        if self._local_authority_fault.is_set() or self._local_cleanup_fault:
            snapshot['local_authority_quarantined'] = True
        # Attach evidence only to the current read. A retained UI session
        # proves neither USB reachability nor native application availability.
        if snapshot['closed']:
            override = 'closed'
        elif snapshot.get('local_authority_quarantined'):
            override = 'quarantined'
        elif snapshot['status_stale']:
            override = 'stale'
        else:
            override = None
        snapshot['readiness'] = {
            name: self._readiness(override or state)
            for name, state in snapshot.pop('_ui_sessions').items()
        }
        return snapshot

    @staticmethod
    def _readiness(ui_session, *, usb=None, app=None):
        """Describe this observation only. Never cache a successful probe."""
        connected = (usb is not None and usb.get('usb_connected') is True
                     and usb.get('trust_accepted') is True)
        installed = (app is not None and app.get('status') == 'ready'
                     and app.get('app_installed') is True)
        return {'connectivity': 'usb_verified' if connected else 'unverified',
                'native_app': 'installed' if installed else 'unverified',
                'ui_session': ui_session}

    def _ui_sessions(self):
        # Compute aliases while holding the execution lock. Never put hardware
        # identifiers into public snapshots or lend an alias another session.
        states = {s['profile']: s.get('setup_status') or 'retained'
                  for s in self._sessions.values()}
        occupied = {self._physical_device(self._profiles[name]) for name in states}
        return {name: states.get(name, 'reserved' if self._physical_device(profile) in occupied else 'none')
                for name, profile in self._profiles.items()}

    def _publish_status(self, busy=False):
        # Called at initialization or while the execution lock is held. Never
        # retain private driver IDs, endpoints, capabilities, or native handles.
        snapshot = {'available':bool(self._profiles), '_ui_sessions':self._ui_sessions(),
            'profiles':[{'profile':name,'platform':p['platformName'],'automation':p['automationName']}
                        for name,p in self._profiles.items()],
            'sessions':[self._info(s) for s in self._sessions.values()],
            'workspaces': {
                'mobile_sandbox': {'storage':'companion_private',
                                   'availability':'requires_device_check',
                                   'command_route':'local_command',
                                   'input_surface':'companion_screen'},
                'structured_ui': {'independent_input':False, 'input_surface':'selected_device'},
                'worker_host': {'input_surface':'worker_terminal', 'executes_on_phone':False},
            },
            'independent_input':False, 'isolation_notice':INPUT_NOTICE,
            'busy':busy, 'status_stale':busy, 'updated_at':time.time(), 'closed':self._closed}
        with self._status_lock:
            self._status_snapshot = snapshot

    @staticmethod
    def _info(session):
        keys = ('session_id','backend','kind','profile','platform','automation','title','width','height','observation_id','cursor')
        info = {key:copy.deepcopy(session[key]) for key in keys}
        info['input_notice'] = INPUT_NOTICE
        info['privacy_sensitive'] = session['sensitive']
        if 'active_profile' in session:
            info['active_profile'] = session['active_profile']
        if session.get('setup_status'):
            info['setup_status'] = session['setup_status']
            if session.get('setup_failure')=='wda_launch_failed':
                info['setup_failure']='wda_launch_failed'
        return info

    def call(self, name, args):
        try:
            return self._call(name, args)
        except RDCError as exc:
            fail(exc.code if exc.code in MESSAGES else 'mobile_driver_error')
        except Exception:
            fail('mobile_driver_error')

    def _call(self, name, args):
        if name == 'rdc_mobile_list':
            status = self.status()
            if status['closed']: fail('closed')
            if next(self._validators[name].iter_errors(args), None) is not None: fail('invalid_arguments')
            return status
        with self._lock:
            if self._closed: fail('closed')
            if name not in self._catalog: fail('unknown_tool')
            if next(self._validators[name].iter_errors(args), None) is not None: fail('invalid_arguments')
            if (self._local_authority_fault.is_set() or self._local_cleanup_fault
                    or self._local_cleanup_pending or self._preview_revoke_pending) and name != 'rdc_mobile_close':
                fail('mobile_cleanup_required')
            if name in ('rdc_mobile_command_read','rdc_mobile_command_execute'):
                from .mobile_command_engine import dispatch
                return dispatch(self,name,args)
            action = name.removeprefix('rdc_mobile_')
            if action == 'screenshot': return self.snapshot(args['session_id'],max_edge=args.get('max_edge'),
                include_observation=args.get('include_observation',False))
            def dispatch_action():
                if action in ('ios_direct_terminal_execute','ios_direct_terminal_recover'):
                    if self._sessions: fail('developer_preflight_conflict')
                    self._ios_app.invalidate()
                    self._mirroring.observation = None
                    operation = self._direct_terminal.execute if action.endswith('_execute') else self._direct_terminal.recover
                    return operation(**args)
                if action in ('ios_app_prepare','ios_app_launch'):
                    if self._sessions: fail('developer_preflight_conflict')
                    self._mirroring.observation = None
                    if action == 'ios_app_prepare':
                        prepared = self._ios_app.prepare(args['profile'])
                        return prepared | {'readiness': self._readiness('none', app=prepared)}
                    return self._ios_app.launch(args['profile'],args['observation_id'])
                if action in ('mirror_observe','mirror_navigate'):
                    if self._sessions: fail('mirror_conflict')
                    self._ios_app.invalidate()
                    if action == 'mirror_observe': return self._mirroring.observe()
                    return self._mirroring.navigate(args['observation_id'],args['action'])
                if action == 'start':
                    self._ios_app.invalidate()
                    self._mirroring.observation = None
                    return self._start(args['profile'],args.get('include_observation',False))
                if action in ('ios_developer_preflight','ios_interaction_preflight'):
                    if self._sessions: fail('developer_preflight_conflict')
                    profile = self._profiles.get(args['profile'])
                    if profile is None or profile['platformName'] != 'iOS':
                        fail('profile_not_found')
                    from .ios_usb import developer_preflight, interaction_preflight
                    operation = interaction_preflight if action == 'ios_interaction_preflight' else developer_preflight
                    return operation(profile['capabilities']['appium:udid'])
                if action == 'android_usb_status':
                    profile = self._profiles.get(args['profile'])
                    if profile is None or profile['platformName'] != 'Android':
                        fail('profile_not_found')
                    from .android_usb import usb_check
                    evidence = usb_check(profile['capabilities']['appium:udid'])
                    return evidence | {'readiness': self._readiness(
                        self._ui_sessions()[args['profile']], usb=evidence)}
                if action == 'ios_status':
                    profile = self._profiles.get(args['profile'])
                    if profile is None or profile['platformName'] != 'iOS':
                        fail('profile_not_found')
                    from .ios_usb import preferred_device_metrics
                    evidence = preferred_device_metrics(profile['capabilities']['appium:udid'], args.get('backend','auto'))
                    return evidence | {'readiness': self._readiness(
                        self._ui_sessions()[args['profile']], usb=evidence)}

                session = self._sessions.get(args['session_id'])
                if session is None: fail('session_not_found')
                if action == 'close':
                    self._destroy(session)
                    del self._sessions[session['session_id']]
                    return {'session_id':session['session_id'],'closed':True}
                if session.get('setup_status'): fail('mobile_cleanup_required')
                if action == 'app_discover': return self._app_discover(session)
                if action == 'app_state': return self._app_state(session, args['profile'])
                if action in ('app_open','app_terminate'): return self._app_lifecycle(session, action, args)
                if action == 'observe': return self._observe(session)
                if args.get('post_observation') and 'post_frame_max_edge' in args:
                    fail('invalid_arguments')
                started=time.perf_counter() if args.get('post_observation') or 'post_frame_max_edge' in args else None
                result = self._act(session, action, args)
                ack_ms=round((time.perf_counter()-started)*1000,3) if started is not None else None
                if args.get('post_observation'):
                    # One acknowledged mutation followed by a fresh redacted
                    # read. No stale controls, frame claims or automatic replay.
                    try:
                        observation=self._observe(session)
                    except Exception as exc:
                        self._invalidate_after_failure(session)
                        code=exc.code if isinstance(exc,RDCError) and exc.code in MESSAGES else 'observation_failed'
                        return result | self._info(session) | {'observation_status':'unavailable',
                            'observation_error':code,'timings_ms':{'input_acknowledgement':ack_ms,
                                'action_to_observation':round((time.perf_counter()-started)*1000,3)}}
                    return result | observation | {'observation_status':'observed',
                        'timings_ms':{'input_acknowledgement':ack_ms,
                            'action_to_observation':round((time.perf_counter()-started)*1000,3)}}
                if 'post_frame_max_edge' not in args:
                    return result
                # Dispatch exactly once. A subsequent frame is a separate
                # read outcome, not evidence that input failed or can be replayed.
                try:
                    frame = self._snapshot(session['session_id'],
                        max_edge=args['post_frame_max_edge'],include_observation=True)
                except RDCError as exc:
                    self._invalidate_after_failure(session)
                    code = exc.code if exc.code in MESSAGES else 'screenshot_failed'
                    return result | self._info(session) | {'frame_status':'unavailable','frame_error':code,'timings_ms':{'input_acknowledgement':ack_ms,'action_to_frame':round((time.perf_counter()-started)*1000,3)}}
                except Exception:
                    self._invalidate_after_failure(session)
                    return result | self._info(session) | {'frame_status':'unavailable','frame_error':'screenshot_failed','timings_ms':{'input_acknowledgement':ack_ms,'action_to_frame':round((time.perf_counter()-started)*1000,3)}}
                return result | frame | {'frame_status':'captured','timings_ms':{'input_acknowledgement':ack_ms,'action_to_frame':round((time.perf_counter()-started)*1000,3)}}
            self._publish_status(busy=True)
            try:
                result = dispatch_action()
            except BaseException:
                # A status-publication fault is not the original failure.
                # The already published busy/stale snapshot remains conservative.
                try:
                    self._publish_status()
                except Exception:
                    pass
                raise
            try:
                self._publish_status()
            except Exception:
                # Do not turn an acknowledged operation into an apparent failure.
                return result | {'status_publication':'unavailable'}
            return result

    def _start(self, profile_name, include_observation=False):
        started=time.perf_counter()
        profile = self._profiles.get(profile_name)
        if profile is None: fail('profile_not_found')
        if any(s['profile'] == profile_name or self._physical_device(self._profiles[s['profile']]) == self._physical_device(profile)
               for s in self._sessions.values()): fail('profile_in_use')
        if len(self._sessions) >= MAX_SESSIONS: fail('session_limit')
        session = {'session_id':'mobile-' + str(uuid.uuid4()), 'backend':'appium', 'kind':'mobile',
            'profile':profile_name, 'platform':profile['platformName'], 'automation':profile['automationName'],
            'title':profile_name, 'width':0, 'height':0, 'observation_id':None, 'cursor':{'x':0,'y':0},
            'handles':{}, 'sensitive':False}
        caps = copy.deepcopy(profile['capabilities'])
        session['experimental_timed_contacts']=caps.pop(EXPERIMENTAL_TIMED_CONTACTS_OPT_IN,False)
        complete_source=caps.pop(COMPLETE_SOURCE_OPT_IN,False)
        session['native_jpeg_feedback']=caps.pop(NATIVE_JPEG_OPT_IN,False)
        session['installed_app_discovery']=caps.pop(INSTALLED_APP_OPT_IN,False)
        if complete_source:
            session.update(complete_source_enabled=True,complete_source_sequence=1,
                           complete_source_nonce=str(uuid.uuid4()),complete_source_blocked=False)
        caps.update(platformName=profile['platformName'])
        caps['appium:automationName'] = profile['automationName']
        caps.setdefault('appium:newCommandTimeout', 120)
        caps.setdefault('appium:noReset', True)
        try:
            created = self._http(profile, 'POST', '/session', {'capabilities':{'alwaysMatch':caps}}, timeout=90)
            if (not isinstance(created, dict) or not isinstance(created.get('sessionId'), str)
                    or not 1 <= len(created['sessionId']) <= 256):
                fail('mobile_protocol_error')
            session['driver_id'] = created['sessionId']
        except RDCError as exc:
            if isinstance(exc.details,dict) and exc.details.get('startup_failure')=='wda_launch_failed':
                session['setup_failure']='wda_launch_failed'
            session['setup_status'] = 'creation_unknown'
            self._sessions[session['session_id']] = session
            fail('mobile_creation_unknown')
        try:
            if not isinstance(created.get('capabilities'), dict): fail('mobile_protocol_error')
            returned_platform = created['capabilities'].get('platformName', profile['platformName'])
            if not isinstance(returned_platform, str) or returned_platform.casefold() != profile['platformName'].casefold():
                fail('mobile_protocol_error')
            self._wd(session, 'POST', '/timeouts', {'implicit':0})
            identity=self._native(session)
            self._dimensions(session)
            if complete_source:
                if identity is None: fail('mobile_native_required')
                self._wd(session,'POST','/appium/settings',{'settings':{'rdcCompleteSourceEnabled':True}})
                session['complete_source_depth']=_complete_source_settings(self._wd(session,'GET','/appium/settings'))
        except Exception:
            try: self._destroy(session)
            except RDCError:
                session['setup_status'] = 'cleanup_required'
                self._sessions[session['session_id']] = session
                fail('mobile_cleanup_required')
            raise
        self._sessions[session['session_id']] = session
        result=self._info(session)
        return self._ready(session,identity,result,started) if include_observation else result

    @staticmethod
    def _physical_device(profile):
        # Endpoint aliases cannot reserve another session on the same hardware.
        # App scope checks still require the exact driver endpoint below.
        return profile['platformName'], profile['capabilities']['appium:udid'].casefold()

    @staticmethod
    def _device_key(profile):
        endpoint = urllib.parse.urlsplit(profile['endpoint'])
        return (endpoint.scheme, endpoint.hostname.lower(), endpoint.port or (443 if endpoint.scheme=='https' else 80),
                endpoint.path.rstrip('/'), profile['platformName'], profile['capabilities']['appium:udid'].casefold())

    def _native(self, session):
        try:
            if self._wd(session, 'GET', '/context') != 'NATIVE_APP':
                fail('mobile_native_required')
            active_profile = session.get('active_profile', session['profile'])
            if active_profile is None: fail('mobile_app_scope_required')
            capabilities = self._profiles[session['profile']]['capabilities']
            # Explicitly configured iOS applications are the observation and
            # input boundary. A context name alone cannot establish foreground
            # application identity. Only this fixed read-only driver operation
            # is permitted; callers cannot supply a driver script.
            if session['platform'] == 'iOS' and 'appium:bundleId' in capabilities:
                expected = self._app_target(session,active_profile)
                if not isinstance(expected, str) or not expected.strip():
                    fail('mobile_native_required')
                actual = self._wd(session, 'POST', '/execute/sync',
                    {'script':'mobile: activeAppInfo','args':[]})
                if not isinstance(actual, dict) or actual.get('bundleId') != expected:
                    fail('mobile_native_required')
                identity = session.get('active_identity')
                if identity is not None and (actual.get('bundleId'), actual.get('pid')) != identity:
                    fail('mobile_app_scope_required')
                if type(actual.get('pid')) is int and actual['pid'] > 0:
                    return (expected,actual['pid'])
        except Exception:
            self._invalidate_after_failure(session)
            raise

    def _app_target(self, session, alias):
        profile = self._profiles.get(alias)
        original = self._profiles[session['profile']]
        if session['platform']!='iOS': fail('profile_not_found')
        if profile is None:
            bundle=session.get('discovered_apps',{}).get(alias) if session.get('installed_app_discovery') else None
            if bundle is None: fail('profile_not_found')
        else:
            if profile['platformName']!='iOS' or self._device_key(profile)!=self._device_key(original):
                fail('profile_not_found')
            bundle=profile['capabilities'].get('appium:bundleId')
        base = original['capabilities'].get('appium:bundleId')
        if (not isinstance(bundle,str) or len(bundle)>256
                or not re.fullmatch(r'[A-Za-z][A-Za-z0-9_-]*(?:\.[A-Za-z0-9_-]+)+',bundle)
                or not isinstance(base,str) or not base):
            fail('mobile_app_scope_required')
        return bundle

    def _app_discover(self,session):
        if session['platform']!='iOS' or not session.get('installed_app_discovery'):
            fail('mobile_app_discovery_disabled')
        session.pop('app_ticket',None)
        started=time.perf_counter()
        # The driver endpoint and physical identity are bound by the existing
        # owner-defined session. Do not request any app data or raw identifiers.
        value=self._wd(session,'POST','/execute/sync',{'script':'mobile: listApps','args':[{
            'applicationType':'User','returnAttributes':['CFBundleIdentifier','CFBundleDisplayName','CFBundleName','ApplicationType']}]})
        if not isinstance(value,dict) or len(value)>2048: fail('mobile_protocol_error')
        old=session.get('discovered_apps',{})
        prior={bundle:alias for alias,bundle in old.items()}
        original=self._profiles[session['profile']]
        configured={}
        for alias,profile in self._profiles.items():
            if self._device_key(profile)==self._device_key(original):
                bundle=profile['capabilities'].get('appium:bundleId')
                if isinstance(bundle,str): configured.setdefault(bundle,alias)
        selected={}; public=[]
        for bundle,entry in value.items():
            if (not isinstance(bundle,str) or len(bundle)>255 or not re.fullmatch(APP_BUNDLE_PATTERN,bundle)
                    or bundle.casefold().endswith('.xctrunner') or bundle=='com.apple.springboard'
                    or not isinstance(entry,dict) or entry.get('ApplicationType')!='User'
                    or entry.get('CFBundleIdentifier',bundle)!=bundle): continue
            name=entry.get('CFBundleDisplayName') or entry.get('CFBundleName')
            if not isinstance(name,str) or not name.strip(): continue
            name=''.join(ch for ch in name if ch.isprintable()).strip()[:120]
            if not name: continue
            alias=configured.get(bundle)
            if alias is None:
                alias=prior.get(bundle)
                if alias is None:
                    alias='app-'+uuid.uuid4().hex
                    while alias in self._profiles or alias in selected: alias='app-'+uuid.uuid4().hex
                selected[alias]=bundle
            public.append({'profile':alias,'name':name})
        if len(public)>MAX_DISCOVERED_APPS: fail('output_limit')
        session['discovered_apps']=selected
        active=session.get('active_profile',session['profile'])
        if active in old and active not in selected:
            session.update(active_profile=None,active_identity=None)
            self._invalidate(session)
        return {'session_id':session['session_id'],'apps':sorted(public,key=lambda row:(row['name'].casefold(),row['profile'])),
                'scope':'installed_user_apps','discovery_ms':round((time.perf_counter()-started)*1000,3)}

    def _app_context(self, session):
        if self._wd(session,'GET','/context') != 'NATIVE_APP': fail('mobile_native_required')
        actual = self._wd(session,'POST','/execute/sync',{'script':'mobile: activeAppInfo','args':[]})
        if (not isinstance(actual,dict) or not isinstance(actual.get('bundleId'),str)
                or not 1 <= len(actual['bundleId']) <= 256
                or type(actual.get('pid')) is not int or actual['pid'] <= 0):
            fail('mobile_protocol_error')
        return (actual['bundleId'],actual['pid'])

    def _app_read_state(self, session, bundle):
        state = self._wd(session,'POST','/execute/sync',{'script':'mobile: queryAppState','args':[{'bundleId':bundle}]})
        if type(state) is not int or state not in (1,2,3,4): fail('mobile_protocol_error')
        return state

    @staticmethod
    def _app_public_state(state):
        return {1:'not_running',2:'background_suspended',3:'background',4:'foreground'}[state]

    def _app_state(self, session, alias):
        session.pop('app_ticket',None)
        bundle = self._app_target(session,alias)
        try:
            identity = self._app_context(session)
            state = self._app_read_state(session,bundle)
            if (state == 4) != (identity[0] == bundle): fail('mobile_app_scope_required')
            current = session.get('active_profile',session['profile'])
            if current is not None:
                current_bundle = self._app_target(session,current)
                if current_bundle != identity[0] or (session.get('active_identity') is not None and session['active_identity'] != identity):
                    session.update(active_profile=None,active_identity=None)
                    self._invalidate(session)
            if state == 4 and (session.get('active_profile',session['profile']) != alias or session.get('active_identity') != identity):
                self._invalidate(session)
                session.update(active_profile=alias,active_identity=identity)
        except Exception:
            session.update(active_profile=None,active_identity=None)
            self._invalidate_after_failure(session)
            raise
        token = str(uuid.uuid4())
        session['app_ticket'] = (token,alias,bundle,state,identity,time.monotonic()+30)
        return {'session_id':session['session_id'],'profile':alias,'app_observation_id':token,
                'app_state':self._app_public_state(state),'foreground_verified':state==4,
                'active_profile':session.get('active_profile',session['profile'])}

    def _app_lifecycle(self, session, action, args):
        started=time.perf_counter()
        alias = args['profile']
        bundle = self._app_target(session,alias)
        ticket = session.pop('app_ticket',None)
        if (not ticket or ticket[:3] != (args['app_observation_id'],alias,bundle)
                or ticket[5] < time.monotonic()): fail('stale_observation')
        try:
            identity = self._app_context(session)
            state = self._app_read_state(session,bundle)
            if identity != ticket[4] or state != ticket[3] or (state==4)!=(identity[0]==bundle):
                fail('stale_observation')
        except Exception:
            session.update(active_profile=None,active_identity=None)
            self._invalidate_after_failure(session)
            raise
        session.update(active_profile=None,active_identity=None)
        self._invalidate(session)
        try:
            if action == 'app_open':
                if state != 4:
                    self._wd(session,'POST','/execute/sync',{'script':'mobile: launchApp','args':[{'bundleId':bundle}]})
                current = self._app_context(session)
                if current[0] != bundle or self._app_read_state(session,bundle) != 4:
                    fail('mobile_app_outcome_unknown')
                self._dimensions(session)
                session.update(active_profile=alias,active_identity=current)
                result=self._info(session) | {'performed':action,'foreground_verified':True,'app_state':'foreground'}
                return self._ready(session,current,result,started) if args.get('include_observation',False) else result
            if state != 1:
                acknowledged = self._wd(session,'POST','/execute/sync',{'script':'mobile: terminateApp','args':[{'bundleId':bundle}]})
                if acknowledged is not True: fail('mobile_app_outcome_unknown')
            if self._app_read_state(session,bundle) != 1: fail('mobile_app_outcome_unknown')
            return self._info(session) | {'performed':action,'terminated_verified':True,'app_state':'not_running'}
        except Exception:
            # A dispatched app operation may have succeeded even on a lost response.
            # Only a new exact state observation can recover UI scope; never replay.
            fail('mobile_app_outcome_unknown')

    def _dimensions(self, session):
        rect = self._wd(session, 'GET', '/window/rect')
        if not isinstance(rect, dict): fail('mobile_protocol_error')
        for key in ('width','height'):
            value = rect.get(key)
            if type(value) not in (float,int) or not math.isfinite(value) or not 1 <= value <= 16384:
                fail('mobile_protocol_error')
        session.update(width=rect['width'], height=rect['height'])

    def _complete_source(self, session, identity):
        """One exact fixed read; any failure permanently requires session cleanup."""
        if session.get('complete_source_blocked') or session.get('setup_status'):
            self._invalidate(session)
            fail('mobile_cleanup_required')
        session['complete_source_blocked'] = True  # Close before metadata or dispatch.
        try:
            sequence = session.get('complete_source_sequence')
            expected_pid = identity[1] if identity is not None else None
            nonce = session.get('complete_source_nonce')
            depth = session.get('complete_source_depth')
            if (type(sequence) is not int or not 1 <= sequence <= COMPLETE_SOURCE_MAX_SEQUENCE
                    or type(expected_pid) is not int or not 1 <= expected_pid <= 2147483647
                    or not isinstance(nonce, str)
                    or not re.fullmatch(r'[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}', nonce)
                    or type(depth) is not int or not 2 <= depth <= 64):
                fail('mobile_protocol_error')
            profile = self._profiles[session['profile']]
            if identity is None or identity[0]!=self._app_target(session,session.get('active_profile',session['profile'])):
                fail('mobile_native_required')
            spec = {'schema': 1, 'request_id': nonce + ':' + str(sequence),
                    'sequence': sequence, 'expected_bundle_id': identity[0],
                    'expected_pid': expected_pid, 'snapshot_max_depth': depth}
            session['complete_source_sequence'] += 1  # Consume before the one dispatch.
            path = '/session/' + urllib.parse.quote(session['driver_id'], safe='') + '/execute/sync'
            result = self._http(profile, 'POST', path,
                {'script': 'mobile: rdcCompleteSource', 'args': [{'spec': spec}]}, timeout=10)
            tree = _complete_source_tree(result, spec, session)
        except BaseException as exc:
            session['setup_status'] = 'cleanup_required'
            self._invalidate_after_failure(session)
            if not isinstance(exc, Exception):
                raise
            if isinstance(exc, RDCError) and exc.code in ('screenshot_redaction_required', 'mobile_session_gone'):
                raise
            fail('observation_failed')
        session['complete_source_blocked'] = False
        return tree

    def _source(self, session, identity=None):
        if session.get('complete_source_enabled'):
            return self._complete_source(session,identity)
        try:
            tree = _native_tree(self._wd(session, 'GET', '/source'), session['platform'])
        except RDCError:
            raise
        except Exception:
            fail('observation_failed')
        if tree['sensitive']: session['sensitive'] = True
        return tree

    def _ready(self,session,identity,result,started):
        # The app has already passed foreground and geometry checks. Reuse them,
        # but only the guarded native route can certify both ends of source read.
        launch_ms=round((time.perf_counter()-started)*1000,3)
        source_started=time.perf_counter()
        try:
            tree=self._source(session,identity)
            if identity is not None and not session.get('complete_source_enabled'):
                if self._native(session)!=identity: fail('observation_failed')
            observed=self._commit_observation(session,tree)
            return result | observed | {'ready':True,'timings_ms':{
                'launch_verified':launch_ms,'control_discovery':round((time.perf_counter()-source_started)*1000,3),
                'launch_to_ready':round((time.perf_counter()-started)*1000,3)}}
        except Exception as exc:
            self._invalidate_after_failure(session)
            code=exc.code if isinstance(exc,RDCError) and exc.code in MESSAGES else 'observation_failed'
            # Launch may have succeeded. Keep its acknowledgement and session,
            # even when the read fails; never cause a second launch.
            return result | self._info(session) | {'ready':False,'ready_error':code,'timings_ms':{
                'launch_verified':launch_ms,'control_discovery':round((time.perf_counter()-source_started)*1000,3),
                'launch_to_ready':round((time.perf_counter()-started)*1000,3)}}

    def _observe(self, session):
        self._invalidate(session)
        try:
            identity=self._native(session)
            self._dimensions(session)
            tree = self._source(session,identity)
            return self._commit_observation(session,tree)
        except RDCError as exc:
            self._invalidate_after_failure(session)
            fail('mobile_session_gone' if exc.code=='mobile_session_gone' else 'observation_failed')
        except Exception:
            self._invalidate_after_failure(session)
            fail('observation_failed')

    def _commit_observation(self, session, tree):
        session.update(observation_id=str(uuid.uuid4()), handles=tree['handles'],
            source_digest=tree['digest'], observation_size=(session['width'],session['height']))
        result=self._info(session) | {key:tree[key] for key in (
            'controls','text','text_truncated','controls_truncated','control_scan_truncated')}
        from .mobile_command_engine import record_terminal_observation
        record_terminal_observation(session,result)
        return result

    @staticmethod
    def _visual_window(tree, size):
        windows = tree.get('visual_windows',[])
        if len(windows)!=1 or tree['sensitive']: return None
        window=windows[0]
        if (not window['enabled'] or not window['direct_app_child'] or window['bounds'] is None): return None
        b=window['bounds']
        if any(abs(b[k]-v)>0.5 for k,v in zip(('x','y','width','height'),(0,0,*size))): return None
        return {'path':window['path'],'control':{'bounds':b}}

    def _current(self, session, observation_id):
        if not observation_id or session['observation_id'] != observation_id: fail('stale_observation')
        try:
            identity=self._native(session)
            self._dimensions(session)
            tree = self._source(session,identity)
        except Exception:
            self._invalidate(session)
            raise
        if (tree['digest'] != session.get('source_digest')
                or (session['width'],session['height']) != session.get('observation_size')):
            self._invalidate(session)
            fail('stale_observation')
        return identity,tree

    def _local_action_invocation(self, session, action, args):
        from .mobile_local_loop import _local_invocation, _DispatchAdmission
        invocation = _local_invocation.get()
        admission = session.get('_local_dispatch_admission')
        binding = session.get('_local_dispatch_binding')
        if invocation is None:
            if admission is not None or binding is not None:
                fail('mobile_cleanup_required')
            return None
        if (type(invocation) is not tuple or len(invocation) != 3
                or invocation[0] is not self or action != 'visual_gesture'
                or type(admission) is not _DispatchAdmission
                or type(binding) is not tuple or len(binding) != 4
                or invocation[1] is not admission or invocation[2] is not binding
                or binding[1] is not session or binding[3] != args['observation_id']):
            fail('mobile_cleanup_required')
        return invocation

    def _act(self, session, action, args):
        # Capture independent invocation authority before any native preflight.
        invocation = self._local_action_invocation(session, action, args)
        visual = None
        timeline = action=='visual_timeline'
        timeline_duration = None
        if timeline:
            if (not session.get('experimental_timed_contacts')
                    or session.get('active_profile',session['profile'])!=session['profile']):
                fail('timed_contacts_unqualified')
            if session['platform']!='iOS': fail('invalid_arguments')
            timeline_duration=validate_timed_contacts(args['contacts'],session['width'],session['height'])
        if action in ('visual_gesture','visual_timeline'):
            visual=session.pop('visual_frame',None)
            if (visual is None or visual['observation_id']!=args['observation_id']
                    or visual['deadline']<time.monotonic() or session['sensitive']):
                fail('visual_frame_required')
        identity,tree=self._current(session, args['observation_id'])
        handle = None
        anchor = None
        if action in ('tap','fill'):
            handle = session['handles'].get(args['handle'])
            if handle is None: fail('stale_observation')
            control = handle['control']
            if action=='fill' and control['secure']: fail('secure_input_required')
            if not control['can_tap'] or (action=='fill' and (not control['can_fill'] or '\0' in args['text'])):
                fail('invalid_arguments')
        elif action in ('swipe','gesture','visual_gesture','visual_timeline'):
            if timeline:
                paths=[{'start_x':c['points'][0]['x'],'start_y':c['points'][0]['y'],
                        'end_x':c['points'][-1]['x'],'end_y':c['points'][-1]['y']} for c in args['contacts']]
            else:
                paths = [args] if action=='swipe' else args['touches']
            if any(path[key]>=session['width' if key.endswith('_x') else 'height']
                   for path in paths for key in ('start_x','start_y','end_x','end_y')):
                fail('invalid_arguments')
            if visual is not None:
                if session['sensitive'] or identity!=visual['identity']:
                    self._invalidate(session)
                    fail('visual_frame_required')
                anchor=self._visual_window(tree,(session['width'],session['height']))
                if anchor is None or anchor!=visual['anchor'] or len({(p['start_x'],p['start_y']) for p in paths})!=len(paths):
                    self._invalidate(session)
                    fail('visual_frame_required')
            if 'anchor_handle' in args:
                if session['platform'] != 'iOS': fail('invalid_arguments')
                if session['sensitive']: fail('secure_input_required')
                if len({(p['start_x'],p['start_y']) for p in paths})!=len(paths): fail('invalid_arguments')
                anchor = session['handles'].get(args['anchor_handle'])
                if anchor is None: fail('stale_observation')
                control = anchor['control']
                if control['editable'] or control['secure'] or not control['can_tap']:
                    fail('invalid_arguments')
                b = control['bounds']
                if action=='gesture':
                    legs = 1 + len(paths[0].get('via', ()))
                    if (legs * args.get('move_ms',200) > 2000
                            or any(len(p.get('via', ())) != legs-1 for p in paths)
                            or not _inside_anchor(paths,b,session)):
                        fail('invalid_arguments')
                if (b['x'] < 0 or b['y'] < 0 or b['x']+b['width'] > session['width']
                        or b['y']+b['height'] > session['height']):
                    fail('invalid_arguments')
                if any(not (b['x'] <= path[k+'_x'] < b['x']+b['width']
                            and b['y'] <= path[k+'_y'] < b['y']+b['height'])
                       for path in paths for k in ('start','end')):
                    fail('invalid_arguments')
        else:
            fail('unknown_tool')
        # The driver can complete an input even when its response is lost.
        self._invalidate(session)
        if action in ('swipe','gesture','visual_gesture','visual_timeline'):
            origin = 'viewport'
            center = (0,0)
            if anchor is not None:
                found = self._wd(session, 'POST', '/element', {'using':'xpath','value':anchor['path']})
                if not isinstance(found, dict) or not isinstance(found.get(ELEMENT_KEY), str) or not 1<=len(found[ELEMENT_KEY])<=256:
                    fail('mobile_protocol_error')
                element_id = found[ELEMENT_KEY]
                rect = self._wd(session, 'GET', '/element/' + urllib.parse.quote(element_id,safe='') + '/rect')
                b = anchor['control']['bounds']
                if not isinstance(rect,dict) or any(type(rect.get(k)) not in (float,int) or not math.isfinite(rect[k])
                        or abs(rect[k]-b[k])>0.5 for k in ('x','y','width','height')):
                    fail('stale_observation')
                if action=='gesture' and not _inside_anchor(paths,rect,session):
                    fail('stale_observation')
                center = (rect['x']+rect['width']/2,rect['y']+rect['height']/2)
                origin = {ELEMENT_KEY:element_id}
            if visual is not None and (self._native(session)!=visual['identity'] or time.monotonic()>visual['deadline']):
                fail('visual_frame_required')
            move_ms = args.get('duration_ms',400) if action=='swipe' else args.get('move_ms',200)
            hold_ms = None if action=='swipe' else args.get('hold_ms',0)
            actions = timed_touch_actions(args['contacts'],origin,center) if timeline else touch_actions(paths,origin,center,move_ms,hold_ms)
            if action=='gesture':
                starts = [(a['actions'][0]['x'],a['actions'][0]['y']) for a in actions]
                if len(set(starts)) != len(starts): fail('invalid_arguments')
            # Recheck the local budget after all native admission and action
            # construction, immediately before the irreversible input request.
            # Keep it outside the native exception/cleanup path: no action or
            # release request is needed when submission has not begun.
            current_invocation = self._local_action_invocation(session, action, args)
            if current_invocation is not invocation:
                fail('mobile_cleanup_required')
            latch = None
            if invocation is not None:
                _, admission, binding = invocation
                admission.enter(*binding)
                latch = admission
            # Only timeline responses consume this timer. A local permit
            # must not encounter an unused, fallible clock read after entry.
            native_started=time.perf_counter() if timeline else None
            try:
                self._wd(session, 'POST', '/actions', {'actions':actions}, local_admission=latch)
                if latch is not None:
                    # A valid protocol response may carry a null value.
                    # Latch before result assembly or visual feedback.
                    latch.acknowledge()
            except RDCError:
                # A matching request gate can prove that transport invocation
                # never began. Do not send a release for that expired action.
                if latch is not None and latch.expired_before_dispatch:
                    raise
                try: self._wd(session, 'DELETE', '/actions')
                except RDCError:
                    session['setup_status'] = 'cleanup_required'
                    fail('mobile_cleanup_required')
                raise
            session['cursor'] = {'x':paths[0]['end_x'],'y':paths[0]['end_y']}
        else:
            found = self._wd(session, 'POST', '/element', {'using':'xpath','value':handle['path']})
            if not isinstance(found, dict) or not isinstance(found.get(ELEMENT_KEY), str) or not 1<=len(found[ELEMENT_KEY])<=256:
                fail('mobile_protocol_error')
            path = '/element/' + urllib.parse.quote(found[ELEMENT_KEY], safe='')
            if action == 'tap':
                self._wd(session, 'POST', path + '/click', {})
            else:
                self._wd(session, 'POST', path + '/clear', {})
                self._wd(session, 'POST', path + '/value', {'text':args['text']})
            bounds = handle['control']['bounds']
            session['cursor'] = {'x':max(0,min(session['width']-1,bounds['x']+bounds['width']/2)),
                                 'y':max(0,min(session['height']-1,bounds['y']+bounds['height']/2))}
        result=self._info(session) | {'performed':action}
        if timeline:
            result.update(contact_count=len(args['contacts']),requested_duration_ms=timeline_duration,
                          native_dispatch_ms=round((time.perf_counter()-native_started)*1000,3))
        return result

    def run_local_control(self, session_id, decide, *, max_actions=1, max_edge=640, report_slot=None):
        """Trusted owner-local controller interface; deliberately absent from MCP."""
        from .mobile_local_loop import run_local_control
        return run_local_control(self, session_id, decide,
                                 max_actions=max_actions, max_edge=max_edge, report_slot=report_slot)

    def _check_local_preview_available(self):
        if self._closed: fail('closed')
        if (getattr(self, '_local_cleanup_fault', False)
                or getattr(self, '_local_cleanup_pending', False)
                or getattr(self, '_preview_revoke_pending', False)
                or self._preview_revoke_fault.is_set() or self._local_authority_fault.is_set()):
            fail('mobile_cleanup_required')

    def _local_preview_generation(self):
        return self._local_preview_feed.generation()

    def _validate_local_preview_delivery(self, session_id, generation, present):
        Mobile._check_local_preview_available(self)
        self._local_preview_feed.validate_delivery(session_id, generation, present)
        Mobile._check_local_preview_available(self)

    def local_preview_snapshot(self, session_id):
        # Share only an already verified owner-local frame. Never acquire
        # the execution lock or initiate capture on a rejected copy.
        Mobile._check_local_preview_available(self)
        generation = self._local_preview_feed.generation()
        result = self._local_preview_feed.read(session_id)
        Mobile._validate_local_preview_delivery(self, session_id, generation, result is not None)
        return result

    def preview_snapshot(self, session_id, max_edge=None, *, _delivery=None):
        from .mobile_preview_feed import waiting
        local = self.local_preview_snapshot(session_id)
        if local is not None:
            return local
        if not self._lock.acquire(blocking=False):
            local = self.local_preview_snapshot(session_id)
            if local is not None:
                return local
            raise waiting()
        try:
            # An idle viewer retains the full existing guarded screenshot path,
            # but ownership/containment changes before delivery refuse the copy.
            delivery = (_delivery if _delivery is not None
                        else self._local_preview_feed.idle_delivery(session_id))
            self._local_preview_feed.claim_idle_delivery(session_id, delivery)
            result = self.snapshot(session_id,max_edge=max_edge,_delivery=delivery)
            Mobile._validate_local_preview_delivery(self, session_id, delivery, False)
            # Idle images are guarded for display, not action-correlated
            # feedback. Never treat their delivery time as a fresh capture.
            return result | {'preview_frame_source':'idle_display_only',
                             'action_correlated_feedback':False}
        finally:
            self._lock.release()

    def snapshot(self, session_id, max_edge=None, include_observation=False, *, _delivery=None):
        if type(include_observation) is not bool: fail('invalid_arguments')
        if max_edge is not None and (type(max_edge) is not int or not 320<=max_edge<=1600):
            fail('invalid_arguments')
        with self._lock:
            if self._closed: fail('closed')
            if (self._local_authority_fault.is_set() or self._local_cleanup_fault
                    or self._local_cleanup_pending or self._preview_revoke_pending):
                fail('mobile_cleanup_required')
            self._publish_status(busy=True)
            try:
                if _delivery is None:
                    result = self._snapshot(session_id,max_edge=max_edge,include_observation=include_observation)
                else:
                    result = self._snapshot(session_id,max_edge=max_edge,include_observation=include_observation,
                                            _delivery=_delivery)
            except BaseException:
                # Publication is read-only and must not obscure the original
                # privacy/capture failure. The busy snapshot remains stale.
                try:
                    self._publish_status()
                except Exception:
                    pass
                raise
            try:
                self._publish_status()
            except Exception:
                # The guarded capture already succeeded under the execution
                # lock. Preserve it without reacquiring or replaying capture.
                return result | {'status_publication':'unavailable'}
            return result

    def _native_jpeg_feedback(self, session, identity):
        # One fixed read from a separately qualified owner-local native driver.
        # No caller scripts, alternate endpoints, retry or fallback after refusal.
        if (session['platform']!='iOS' or identity is None
                or identity[0]!=self._app_target(session,session.get('active_profile',session['profile']))
                or type(identity[1]) is not int or not 1<=identity[1]<=2147483647):
            fail('mobile_native_required')
        request_id=str(uuid.uuid4())
        reply=self._wd(session,'POST','/execute/sync',{
            'script':'mobile: rdcNativeJPEGFeedback',
            'args':[{'spec':{'schema':1,'request_id':request_id,
                             'expected_bundle_id':identity[0],'expected_pid':identity[1]}}]})
        if (not isinstance(reply,dict)
                or set(reply)!={'schema','request_id','encoding','data','sha256'}
                or type(reply['schema']) is not int or reply['schema']!=1
                or reply['request_id']!=request_id or reply['encoding']!='jpeg'
                or not isinstance(reply['sha256'],str)
                or not re.fullmatch(r'[0-9a-f]{64}',reply['sha256'])):
            fail('screenshot_failed')
        encoded=reply['data']
        if not isinstance(encoded,str) or len(encoded)>4*((MAX_IMAGE_BYTES+2)//3):
            fail('output_limit')
        raw=base64.b64decode(encoded,validate=True)
        if len(raw)>MAX_IMAGE_BYTES:
            fail('output_limit')
        if hashlib.sha256(raw).hexdigest()!=reply['sha256']:
            fail('screenshot_failed')
        return raw

    def _snapshot(self, session_id, max_edge=None, include_observation=False, *, _delivery=None):
        session = self._sessions.get(session_id)
        if session is None: fail('session_not_found')
        if session.get('setup_status'): fail('mobile_cleanup_required')
        session.pop('visual_frame',None)
        if include_observation:
            self._invalidate(session)
        if session['sensitive']:
            self._invalidate(session)
            fail('screenshot_redaction_required')
        try:
            before_identity=self._native(session)
            self._dimensions(session)
            capture_size = (session['width'],session['height'])
            before = self._source(session,before_identity)
            if session['sensitive']: fail('screenshot_redaction_required')
            native_jpeg=bool(max_edge is not None and session.get('native_jpeg_feedback')
                             and session.get('active_profile',session['profile'])==session['profile'])
            if native_jpeg:
                raw=self._native_jpeg_feedback(session,before_identity)
            else:
                encoded=self._wd(session,'GET','/screenshot')
            captured_at_ms = int(time.time()*1000)
            captured_monotonic = time.monotonic()
            if native_jpeg:
                pixel_width,pixel_height=_jpeg_dimensions(raw)
            else:
                if not isinstance(encoded,str) or len(encoded)>4*((MAX_IMAGE_BYTES+2)//3):
                    fail('output_limit')
                raw=base64.b64decode(encoded,validate=True)
                pixel_width,pixel_height=_png_dimensions(raw)
            after_identity=self._native(session)
            self._dimensions(session)
            after = self._source(session,after_identity)
            if session['sensitive']: fail('screenshot_redaction_required')
            if (before_identity != after_identity or capture_size != (session['width'],session['height']) or before['digest'] != after['digest']
                    or (pixel_width > pixel_height) != (capture_size[0] > capture_size[1])
                    or abs((pixel_width/pixel_height)/(capture_size[0]/capture_size[1])-1) > .03):
                self._invalidate(session)
                fail('screenshot_failed')
        except RDCError as exc:
            self._invalidate_after_failure(session)
            if exc.code in ('screenshot_redaction_required','output_limit','mobile_session_gone'): raise
            fail('screenshot_failed')
        except Exception:
            self._invalidate_after_failure(session)
            fail('screenshot_failed')
        # A plain preview never rotates a valid observation ID. However, if
        # the verified frame belongs to a changed hierarchy or geometry,
        # the previously issued control handles must no longer be usable.
        if (session.get('observation_id') and (after['digest'] != session.get('source_digest')
                or capture_size != session.get('observation_size'))):
            # This exact verified idle capture can retire its obsolete
            # observation without invalidating its own delivery receipt.
            # Failures and all other invalidations still fence every copy.
            if _delivery is None:
                self._invalidate(session)
            else:
                self._invalidate(session, _delivery=_delivery)
        mime_type = 'image/png'
        extra = {}
        if max_edge is not None:
            extra = {'capture_width':pixel_width,'capture_height':pixel_height}
            try:
                if native_jpeg:
                    raw,pixel_width,pixel_height=_compact_preview(raw,max_edge,'JPEG')
                else:
                    raw,pixel_width,pixel_height=_compact_preview(raw,max_edge)
            except RDCError:
                self._invalidate_after_failure(session)
                raise
            except Exception:
                self._invalidate_after_failure(session)
                fail('screenshot_failed')
            mime_type = 'image/jpeg'
        data = base64.b64encode(raw).decode('ascii')
        # Publish handles only after both privacy probes and image conversion
        # succeed. Reuse the already verified hierarchy, avoiding an extra
        # native observation roundtrip. This does not certify dynamic pixels.
        observation = self._commit_observation(session,after) if include_observation else self._info(session)
        if include_observation:
            anchor=self._visual_window(after,capture_size) if before_identity is not None else None
            if anchor is not None and captured_monotonic+30>=time.monotonic():
                session['visual_frame']={'observation_id':observation['observation_id'],
                    'identity':after_identity,'anchor':anchor,'deadline':captured_monotonic+30,
                    'captured_monotonic':captured_monotonic}
            extra.update(observation_source='verified_frame',
                         visual_gesture_available='visual_frame' in session)
        # Wall-clock host receipt is provenance, not device exposure time.
        extra.update(captured_at_ms=captured_at_ms,capture_time_source='host_receive')
        return observation | extra | {'mime_type':mime_type,'data':data,
            'source_width':pixel_width,'source_height':pixel_height,
            'input_width':session['width'],'input_height':session['height'],
            'input_scale_x':session['width']/pixel_width,'input_scale_y':session['height']/pixel_height,
            'coordinate_system':'native logical pixels'}

    def _invalidate(self, session, *, _delivery=None):
        # Partial driver-creation cleanup records may not yet have an RDC
        # session ID. Only revoke an actual matching local preview binding.
        session_id=session.get('session_id')
        # Remove input eligibility before fallible preview cleanup. A revoke
        # failure must never leave a previously issued observation usable.
        session['observation_id'] = None
        session['handles'] = {}
        session.pop('app_ticket',None)
        session.pop('visual_frame',None)
        session.pop('terminal_observation',None)
        if isinstance(session_id,str):
            self._preview_revoke_pending = True
            try:
                if _delivery is None:
                    self._local_preview_feed.revoke(session_id)
                else:
                    self._local_preview_feed.revoke(session_id, delivery=_delivery)
            except BaseException:
                # Never expose retained pixels or replace the original
                # interruption if either secondary fence publication fails.
                self._local_cleanup_fault = True
                try:
                    self._preview_revoke_fault.set()
                except BaseException:
                    pass
                try:
                    session.update(setup_status='cleanup_required',active_profile=None,active_identity=None)
                except BaseException:
                    pass
                raise
            else:
                self._preview_revoke_pending = False

    def _invalidate_after_failure(self, session):
        # In an existing failure path, retain the original error/result.
        # _invalidate has already removed authority and fenced preview on fault.
        try:
            self._invalidate(session)
        except Exception:
            pass

    def _discard_native_http(self, endpoint):
        connection = self._native_http_connections.pop(endpoint, None)
        if connection is not None:
            connection.close()

    @contextmanager
    def _native_request_lock(self, endpoint, method, path, body, dispatch_context):
        lock = self._native_http_lock
        remaining = self._check_native_request_deadline(
            endpoint, method, path, body, dispatch_context, enter=False)
        if remaining is None:
            # Ordinary driver operations keep their existing serialization.
            with lock:
                yield
            return
        # Timed acquisition is not a hard scheduler deadline. Recheck the
        # exact permit after acquisition, before touching the shared cache.
        # Equality retains the existing immediate-dispatch boundary.
        acquired = (lock.acquire(blocking=False) if remaining == 0 else
                    lock.acquire(timeout=remaining / 1_000_000_000))
        if not acquired:
            self._check_native_request_deadline(
                endpoint, method, path, body, dispatch_context, enter=False)
            fail('mobile_cleanup_required')
        try:
            self._check_native_request_deadline(
                endpoint, method, path, body, dispatch_context, enter=False)
            yield
        finally:
            lock.release()

    def _loopback_http_response(self, endpoint, method, path, body, timeout, dispatch_context=None):
        """Reuse a configured local driver socket, never retry a request.

        http.client does not follow redirects or replay requests. External
        HTTPS connections remain on the existing certificate-verified path.
        Hold the transport lock across the complete request and response.
        """
        parsed = urllib.parse.urlsplit(endpoint)
        target = parsed.path.rstrip('/') + path
        if not target.startswith('/') or target.startswith('//'):
            fail('mobile_protocol_error')
        encoded = json.dumps(body, allow_nan=False).encode() if body is not None else None
        with self._native_request_lock(endpoint, method, path, body, dispatch_context):
            connection = self._native_http_connections.get(endpoint)
            if connection is None:
                connection = http.client.HTTPConnection(parsed.hostname, parsed.port or 80, timeout=timeout)
                self._native_http_connections[endpoint] = connection
            try:
                connection.timeout = timeout
                if connection.sock is not None:
                    connection.sock.settimeout(timeout)
                self._check_native_request_deadline(endpoint, method, path, body, dispatch_context)
                connection.request(method, target, body=encoded,
                                   headers={'Content-Type':'application/json'})
                with connection.getresponse() as response:
                    status = response.status
                    # Refuse malformed/oversized framing before buffering.
                    lengths = response.headers.get_all('Content-Length', [])
                    transfer = response.headers.get_all('Transfer-Encoding', [])
                    if (len(lengths)>1 or len(transfer)>1
                            or (lengths and transfer)
                            or (transfer and transfer[0].strip().lower()!='chunked')
                            or (lengths and (not lengths[0].isascii()
                                or not lengths[0].isdigit() or len(lengths[0])>18))):
                        fail('mobile_protocol_error')
                    limit = MAX_RESPONSE_BYTES if 200<=status<300 else 4096
                    if 200<=status<300 and lengths and int(lengths[0])>limit:
                        fail('output_limit')
                    raw = response.read(limit+1)
                    if len(raw)>limit:
                        fail('output_limit' if 200<=status<300 else 'mobile_driver_error')
                    if lengths and len(raw)!=int(lengths[0]):
                        fail('mobile_unavailable')
                    if response.will_close or not 200<=status<300:
                        self._discard_native_http(endpoint)
                if not 200<=status<300:
                    _driver_failure(method,path,raw)
                try: payload=json.loads(raw)
                except Exception: fail('mobile_protocol_error')
                if not isinstance(payload,dict) or 'value' not in payload:
                    fail('mobile_protocol_error')
                value=payload['value']
                if isinstance(value,dict) and value.get('error'):
                    fail('mobile_session_gone' if value['error']=='invalid session id' else 'mobile_driver_error')
                return value
            except RDCError:
                self._discard_native_http(endpoint)
                raise
            except (OSError, TimeoutError, http.client.RemoteDisconnected, http.client.IncompleteRead):
                self._discard_native_http(endpoint)
                fail('mobile_unavailable')
            except http.client.HTTPException:
                self._discard_native_http(endpoint)
                fail('mobile_protocol_error')
            except Exception:
                self._discard_native_http(endpoint)
                fail('mobile_driver_error')

    def _http(self, profile, method, path, body=None, timeout=35, *, dispatch_context=None):
        endpoint=profile['endpoint']
        parsed=urllib.parse.urlsplit(endpoint)
        # Only the validated owner-configured local HTTP endpoints take the
        # persistent path. No credential, TLS or proxy policy is changed.
        if parsed.scheme=='http':
            try:
                loopback=ipaddress.ip_address(parsed.hostname).is_loopback
            except ValueError:
                loopback=parsed.hostname.lower()=='localhost'
            if loopback:
                return self._loopback_http_response(endpoint, method, path, body, timeout, dispatch_context)
        class NoRedirect(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *args, **kwargs): return None
        try:
            request = urllib.request.Request(profile['endpoint'].rstrip('/') + path,
                data=json.dumps(body, allow_nan=False).encode() if body is not None else None,
                method=method, headers={'Content-Type':'application/json'})
            opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
            self._check_native_request_deadline(endpoint, method, path, body, dispatch_context)
            with opener.open(request, timeout=timeout) as response:
                raw = response.read(MAX_RESPONSE_BYTES + 1)
                if len(raw) > MAX_RESPONSE_BYTES: fail('output_limit')
        except urllib.error.HTTPError as exc:
            try:
                with exc: raw = exc.read(4096)
            except Exception:
                fail('mobile_driver_error')
            _driver_failure(method,path,raw)
        except (urllib.error.URLError, OSError, TimeoutError):
            fail('mobile_unavailable')
        except RDCError:
            raise
        except Exception:
            fail('mobile_driver_error')
        try: payload = json.loads(raw)
        except Exception: fail('mobile_protocol_error')
        if not isinstance(payload, dict) or 'value' not in payload: fail('mobile_protocol_error')
        value = payload['value']
        if isinstance(value, dict) and value.get('error'):
            fail('mobile_session_gone' if value['error']=='invalid session id' else 'mobile_driver_error')
        return value

    def _check_native_request_deadline(self, endpoint, method, path, body, dispatch_context=None, *, enter=True):
        # A local request carries its explicit identity through preparation.
        # Missing or replaced ambient context must never downgrade it to an
        # ordinary request, or acknowledge a request that skipped the gate.
        current = getattr(self._native_dispatch_context, 'request', None)
        if dispatch_context is not current:
            fail('mobile_cleanup_required')
        if dispatch_context is None:
            return
        if type(dispatch_context) is not tuple or len(dispatch_context) != 6:
            fail('mobile_cleanup_required')
        session, admission, binding, expected_endpoint, expected_path, expected_body = dispatch_context
        from .mobile_local_loop import _local_invocation
        invocation = _local_invocation.get()
        if (type(invocation) is not tuple or len(invocation) != 3
                or invocation[0] is not self or invocation[1] is not admission
                or invocation[2] is not binding
                or method != 'POST' or endpoint != expected_endpoint or path != expected_path
                or body is not expected_body
                or session.get('_local_dispatch_admission') is not admission
                or session.get('_local_dispatch_binding') is not binding):
            fail('mobile_cleanup_required')
        if enter:
            admission.enter_transport(*binding)
            return None
        return admission.remaining_transport_ns(*binding)

    def _wd(self, session, method, path, body=None, *, local_admission=None):
        profile = self._profiles[session['profile']]
        target = '/session/' + urllib.parse.quote(session['driver_id'], safe='') + path
        if method != 'POST' or path != '/actions':
            return self._http(profile, method, target, body)
        from .mobile_local_loop import _local_invocation
        invocation = _local_invocation.get()
        admission = session.get('_local_dispatch_admission')
        binding = session.get('_local_dispatch_binding')
        if invocation is None and admission is None and binding is None and local_admission is None:
            return self._http(profile, method, target, body)
        if (type(invocation) is not tuple or len(invocation) != 3
                or invocation[0] is not self or invocation[1] is not admission
                or invocation[2] is not binding):
            fail('mobile_cleanup_required')
        from .mobile_local_loop import _DispatchAdmission
        if (admission is not local_admission
                or type(admission) is not _DispatchAdmission or type(binding) is not tuple
                or len(binding) != 4 or binding[1] is not session
                or getattr(self._native_dispatch_context, 'request', None) is not None):
            fail('mobile_cleanup_required')
        context = (session, admission, binding, profile['endpoint'], target, body)
        self._native_dispatch_context.request = context
        try:
            return self._http(profile, method, target, body, dispatch_context=context)
        finally:
            self._native_dispatch_context.request = None

    def _destroy(self, session):
        self._invalidate(session)
        if 'driver_id' not in session: fail('mobile_creation_unknown')
        try: self._wd(session, 'DELETE', '')
        except RDCError as exc:
            if exc.code == 'mobile_session_gone': return
            session['setup_status'] = 'cleanup_required'
            fail('mobile_cleanup_required')
        finally:
            # Explicit session teardown is a transport lifecycle boundary.
            # A replacement service may bind the same endpoint. Never carry
            # its predecessor's socket into a later session creation.
            with self._native_http_lock:
                self._discard_native_http(self._profiles[session['profile']]['endpoint'])

    def close(self):
        with self._lock:
            if self._closed: return
            self._publish_status(busy=True)
            try:
                for session in list(self._sessions.values()):
                    try: self._destroy(session)
                    except RDCError: pass
            finally:
                self._closed = True
                self._sessions.clear()
                with self._native_http_lock:
                    for endpoint in list(self._native_http_connections):
                        self._discard_native_http(endpoint)
                self._ios_app.invalidate()
                self._publish_status()
