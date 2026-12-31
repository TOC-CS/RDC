"""Owner-authorized, exact-URL attachment to an existing normal macOS Chrome tab.

Never copy a browser profile. Never enable automation. No agent-provided script,
credential input, global keyboard event, tab navigation or tab close.
"""
import json
from pathlib import Path
import re
import subprocess
import uuid

from .errors import RDCError

MATCHER = Path(__file__).with_name('native') / 'rdc-tabmatch'
OWNER = 'Use Browser access in RDC and authenticate locally. No Chrome action was sent.'


def _authorize(b, epoch=None):
    active = b.owner_epoch()
    if active is None or (epoch is not None and active != epoch):
        raise RDCError('owner_authorization_required', OWNER)
    return active


def _literal(data):
    # AppleScript has only double-quoted strings. Keep all input out of argv.
    return '"' + data.replace('\\', '\\\\').replace('"', '\\"') + '"'


def _run(source):
    try:
        result = subprocess.run(['/usr/bin/osascript', '-'], input=source, text=True,
                                capture_output=True, timeout=12, check=False)
    except (OSError, subprocess.SubprocessError):
        raise RDCError('chrome_outcome_unknown', 'Inspect Chrome before continuing. Never replay input.') from None
    if result.returncode:
        if any(code in result.stderr for code in ('-1743', '-1744')):
            raise RDCError('chrome_permission_required', 'Check macOS Automation permission for Google Chrome.')
        raise RDCError('chrome_unavailable', 'Check Chrome, its Automation permissions and scripting availability. Do not repeat input.')
    if len(result.stdout) > 1048576:
        raise RDCError('output_limit', 'Chrome response exceeded the local limit.')
    return result.stdout.rstrip('\r\n')


def _select(url, rows=''):
    if not isinstance(url, str) or re.search(r'[\x00-\x20\x7f]', url):
        raise RDCError('invalid_arguments', 'Supply the exact HTTPS address.')
    try:
        result = subprocess.run([str(MATCHER)], input=url + '\n' + rows, capture_output=True,
                                text=True, check=True, timeout=3).stdout.strip()
    except (OSError, subprocess.SubprocessError):
        raise RDCError('matcher_unavailable', 'This worker has no verified Chrome tab selector.') from None
    if result == 'MISSING':
        return None
    if result == 'AMBIGUOUS':
        raise RDCError('ambiguous_tab', 'Multiple regular tabs have that address. No tab selected.')
    if not re.fullmatch(r'[1-9][0-9]{0,9}\t[1-9][0-9]{0,9}', result):
        raise RDCError('invalid_arguments', 'Tab selection requires a valid exact HTTPS address.')
    return tuple(result.split('\t'))


def inventory(url):
    # Only matching candidates leave Chrome. No private windows, titles or cookies.
    return f'''if application id "com.google.Chrome" is not running then return ""
tell application id "com.google.Chrome"
    set rows to ""
    repeat with w in windows
        if mode of w is "normal" then
            repeat with t in tabs of w
                set u to URL of t
                considering case
                    if u is {_literal(url)} then set rows to rows & (id of w as text) & "\t" & (id of t as text) & "\t" & u & linefeed
                end considering
            end repeat
        end if
    end repeat
    return rows
end tell'''


def _script(s, js):
    win, tab = s['binding']
    return f'''if application id "com.google.Chrome" is not running then return ""
tell application id "com.google.Chrome"
    set w to a reference to window id {win}
    if mode of w is not "normal" then return ""
    set t to a reference to tab id {tab} of w
    considering case
        if URL of t is not {_literal(s['url'])} then return ""
    end considering
    return execute t javascript {_literal(js)}
end tell'''


def _evaluate(b, s, js):
    _authorize(b, s['epoch'])
    raw = _run(_script(s, js))
    _authorize(b, s['epoch'])
    try:
        value = json.loads(raw)
    except (ValueError, RecursionError):
        value = None
    if not isinstance(value, dict):
        raise RDCError('chrome_readback_failed', 'Check the original tab and Chrome scripting permission. Do not replay.')
    if value.get('stale'):
        raise RDCError('stale_observation', 'The tab or control changed. Inspect it again.')
    return value


def new_tab_script(url):
    return f'''if application id "com.google.Chrome" is not running then return "NO_WINDOW"
tell application id "com.google.Chrome"
    set regular to every window whose mode is "normal"
    if (count of regular) is not 1 then return "NO_WINDOW"
    set w to item 1 of regular
    set t to make new tab at end of tabs of w with properties {{URL:{_literal(url)}}}
    set ids to (id of w as text) & "\t" & (id of t as text)
    repeat 40 times
        if not (loading of t) then exit repeat
        delay 0.1
    end repeat
    return ids
end tell'''


def attach(b, url, limit, *, create=False):
    from .adapters import OBSERVE_BODY
    epoch = _authorize(b)
    if len(b.sessions) >= limit:
        raise RDCError('session_limit', 'Close a browser session first.')
    _select(url)
    _authorize(b, epoch)
    binding = _select(url, _run(inventory(url)))
    if create:
        if binding:
            raise RDCError('tab_already_open', 'The target is already open. Use chrome-existing.')
        _authorize(b, epoch)
        pair = _run(new_tab_script(url))
        if pair == 'NO_WINDOW':
            raise RDCError('ambiguous_window','Exactly one regular Chrome window is required.')
        if not re.fullmatch(r'[1-9][0-9]{0,9}\t[1-9][0-9]{0,9}',pair):
            raise RDCError('chrome_outcome_unknown','Inspect Chrome. Never repeat a tab creation automatically.')
        binding = tuple(pair.split('\t'))
    if not binding:
        raise RDCError('tab_not_found', 'No regular Chrome tab has that exact URL.')
    if any(x.get('binding') == binding and x.get('epoch') == epoch for x in b.sessions.values()):
        raise RDCError('tab_already_bound', 'Use the existing session for that tab.')
    sid = str(uuid.uuid4())
    s = dict(session_id=sid, epoch=epoch, binding=binding, url=url, browser='chrome',
             backend='chrome-existing', cursor=dict(visible=False,x=0,y=0), handles={},
             observation_id=None)
    try:
        result = observe(b, s, OBSERVE_BODY)
    except Exception:
        if not create:
            raise
        result = dict(ok=False, session_id=sid, action_dispatched=True, retry_safe=False,
                      failure_stage='observation',recover_with='rdc_browser_observe')
        s.update(width=0,height=0)
    b.sessions[sid] = s
    return result


def observation_script(s, token, body):
    return '''(()=>{if(location.href!==%s)return '{"stale":true}';
    %s
    const token=%s;
    const records=nodes.map(e=>({e,owner:e.closest('article,[role="article"]'),
        name:e.getAttribute('aria-label'),text:e.innerText,href:e.href,
        context:e.closest('article,[role="article"]')?.getAttribute('aria-label'),
        thread:e.closest('article,[role="article"]')?.id}));
    window.__rdcTabObservation={token,records};
    return JSON.stringify({...data,title:document.title.slice(0,500)});
    })()''' % (json.dumps(s['url']), body, json.dumps(token))


def observe(b, s, body):
    b.invalidate(s)
    token = str(uuid.uuid4())
    data = _evaluate(b, s, observation_script(s, token, body))
    if not isinstance(data.get('controls'), list) or not isinstance(data.get('text'), str):
        raise RDCError('observation_failed', 'No valid Chrome observation.')
    controls = []
    for idx, item in enumerate(data['controls'][:150]):
        if not isinstance(item, dict):
            raise RDCError('observation_failed', 'Invalid Chrome control.')
        controls.append({**item, 'handle':str(idx+1)})
    s.update(width=data['width'], height=data['height'], title=str(data.get('title',''))[:500],
             observation_id=token, handles={x['handle']:x for x in controls})
    return {**b.info(s), 'controls':controls, 'text':data['text'][:24000],
            'controls_truncated':bool(data['controls_truncated']),
            'text_truncated':bool(data['text_truncated']),
            'control_scan_truncated':bool(data['control_scan_truncated'])}


def action_script(s, action, args):
    # Only fixed operations. Recheck document, exact captured element and parent
    # in the same JS turn as the action. A draft must be empty before filling.
    params = dict(url=s['url'], token=s['observation_id'], action=action,
                  index=int(args.get('handle','1'))-1, text=args.get('text',''),
                  delta=args.get('delta_y',0), x=args.get('x',0), y=args.get('y',0))
    return r'''(()=>{const p=%s, state=window.__rdcTabObservation;
    const stale=()=>JSON.stringify({stale:true});
    if(location.href!==p.url||!state||state.token!==p.token)return stale();
    delete window.__rdcTabObservation;
    if(p.action==='pointer'){
        let el=document.elementFromPoint(p.x,p.y);
        while(el&&!(el.scrollHeight>el.clientHeight&&/auto|scroll/.test(getComputedStyle(el).overflowY)))el=el.parentElement;
        (el||window).scrollBy(0,p.delta);
        return '{"dispatched":true}';
    }
    const rec=state.records[p.index],e=rec?.e;
    const valid=()=>e&&e.isConnected&&e.href===rec.href&&
       rec.owner?.getAttribute('aria-label')===rec.context&&rec.owner?.id===rec.thread&&
       e.closest('article,[role="article"]')===rec.owner&&!e.closest('[data-rdc-private-field]');
    if(!valid()||!e.isConnected||e.ownerDocument!==document||!e.getClientRects().length||
       e.closest('article,[role="article"]')!==rec.owner||e.getAttribute('aria-label')!==rec.name||
       e.innerText!==rec.text||e.disabled||e.closest('[inert],[aria-disabled="true"],[aria-hidden="true"]')||
       e.matches('input[type=password],[data-rdc-private-field]'))return stale();
    if(p.action==='click'){
        if(e.matches('input[type=file]'))return stale();
        e.click();
    }else if(p.action==='fill'){
        if(!e.isContentEditable||e.textContent.trim()||!e.matches('[role=textbox],[contenteditable]'))return stale();
        e.focus();
        if(document.activeElement!==e||!valid()||e.textContent.trim())return stale();
        if(!document.execCommand('insertText',false,p.text))return '{"uncertain":true}';
    }else return stale();
    return '{"dispatched":true}';
    })()''' % json.dumps(params, ensure_ascii=True, allow_nan=False)


def dispatch(b, s, action, args, body):
    sid = s['session_id']
    if action == 'close':
        b.sessions.pop(sid)
        return dict(session_id=sid, closed=True, detached=True, tab_closed=False)
    _authorize(b, s['epoch'])
    if action == 'observe':
        return observe(b, s, body)
    op = action.removesuffix('_observe')
    if op == 'navigate':
        if args['url'] != s['url']:
            raise RDCError('target_changed','Reattach to the intended URL. Only same-page reload is supported.')
        b.invalidate(s)
        _evaluate(b,s,'(()=>{if(location.href!=='+json.dumps(s['url'])+
                  ')return \'{"stale":true}\';location.reload();return \'{"dispatched":true}\';})()')
        return {**b.info(s),'action_dispatched':True,'retry_safe':False,'recover_with':'rdc_browser_observe'}
    if op not in ('click','fill','pointer') or (op=='pointer' and args.get('action')!='wheel'):
        raise RDCError('unsupported_action', 'Existing Chrome supports observe, click, empty draft fill, wheel and detach.')
    if not s['observation_id'] or s['observation_id'] != args.get('observation_id'):
        raise RDCError('stale_observation','Observe this tab again.')
    if op != 'pointer' and args.get('handle') not in s['handles']:
        raise RDCError('stale_observation','Observe this control again.')
    if op=='pointer' and (args['x']>=s['width'] or args['y']>=s['height']):
        raise RDCError('invalid_arguments','Pointer outside viewport.')
    script = action_script(s, op, args)
    b.invalidate(s)
    result = _evaluate(b, s, script)
    if result.get('dispatched') is not True:
        raise RDCError('chrome_outcome_unknown','Inspect the tab. Do not replay the action.')
    if action.endswith('_observe'):
        try:
            return observe(b, s, body)
        except Exception:
            return dict(ok=False, failure_stage='observation', action_dispatched=True, retry_safe=False,
                        session_id=sid, recover_with='rdc_browser_observe')
    return {**b.info(s),'action_dispatched':True,'retry_safe':False}
