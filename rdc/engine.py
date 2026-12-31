from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import math
import os
import sys
import sqlite3
import threading
import time
import uuid

from jsonschema import Draft202012Validator

from . import __version__, target_jobs
from .activity import Activity
from .diagnostics import Diagnostics, safe_record
from .errors import RDCError
from .desktop_preview_platform import native_preview_supported
from .files import Files
from .jobs import Jobs
from .store import Store
from .update_admission import admission


def _ordered_reads(read, paths):
    if len(paths) == 1:
        return [read(paths[0])]
    with ThreadPoolExecutor(max_workers=min(4, len(paths))) as pool:
        return list(pool.map(read, paths))


def tool(name, description, properties=None, required=(), mutating=False, **flags):
    return {'name':name, 'description':description, 'inputSchema':{'type':'object',
            'properties':properties or {}, 'required':list(required), 'additionalProperties':False},
            'annotations':{'readOnlyHint':not mutating, 'destructiveHint':mutating,
                           'idempotentHint':not mutating, 'openWorldHint':flags.get('open_world',False)},
            'x-rdc-mutating':mutating}


STRING = {'type':'string','minLength':1,'maxLength':4096}
JOB_ID = {'type':'string','pattern':r'^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'}
PREVIEW_SESSION_ID = {'type':'string','pattern':r'^(?:(?:(?:mobile|window)-)?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|desktop|android-adb)$'}
SHA = {'type':'string','pattern':r'^[0-9a-f]{64}$'}
LIMIT = {'type':'integer','minimum':1,'maximum':262144}


class Engine:
    def __init__(self, settings):
        self.settings = settings
        self.store = Store(settings.state_dir)
        self.files = Files(settings)
        self.jobs = Jobs(settings,self.store,self.files)
        self._input_lock = threading.RLock()
        self._native_control_deadline = 0.0
        self._native_control_epoch = 0
        self._native_control_authorizing = False
        self._native_control_closed = False
        self._chrome_epoch = 0
        self._chrome_deadline = 0.0
        self.activity = Activity()
        self._desktop_preview = None
        try:
            from .adapters import Adapters
            self.adapters = Adapters(settings)
            self.adapters.owner_epoch = self._browser_owner_epoch
        except ModuleNotFoundError as exc:
            if exc.name != 'rdc.adapters':
                raise
            self.adapters = None
        from .credentials import CredentialBroker
        self.credentials = CredentialBroker(self)
        self._tools = {item['name']:item for item in self._catalog()}
        self._validators = {name:Draft202012Validator(item['inputSchema']) for name,item in self._tools.items()}
        try:
            self.diagnostics = Diagnostics(settings.state_dir)
        except Exception:
            self.diagnostics = None

    def _catalog(self):
        content = {'type':'string','maxLength':self.settings.max_read_bytes}
        items = [
            tool('rdc_system_status','Get worker identity, permissions, capability status and counts.',
                 {'include_connect_profile': {'type':'boolean',
                    'description':'Explicitly validate local desktop metadata using the native Connect package. No peer connection or device approval.'}}),
            tool('rdc_diagnostics_status','Read bounded private incident categories and observed recovery outcomes. '
                 'Does not repair code, replay actions, or change permissions.',
                 {'limit':{'type':'integer','minimum':1,'maximum':50}}),
            tool('rdc_preview_open','Show the live preview for the exact RDC session this task is using. Supply its session_id from an RDC browser/mobile action or rdc_window_open. A Chrome/ChatGPT browser tab is not automatically an RDC session. Never open an unbound preview or pick another task source. Closing the view leaves work running.',
                 {'session_id':PREVIEW_SESSION_ID,'job_id':JOB_ID}),
            tool('rdc_preview_desktop_open','Open the owner-enabled nonactivating RDC desktop viewer for one exact desktop workspace. Closing it leaves the task running. Closed bindings stay closed unless reopen is explicitly requested.',
                  {'session_id':PREVIEW_SESSION_ID,'job_id':JOB_ID,'open_id':JOB_ID,'reopen':{'type':'boolean'},
                   'idempotency_key':{'type':'string','minLength':1,'maxLength':200}},['session_id'],True),
            tool('rdc_preview_desktop_close','Close only an owned RDC desktop viewer; never closes the browser, cancels a job, or changes permissions.',
                  {'preview_id':JOB_ID,'open_id':JOB_ID},mutating=True),
            tool('rdc_preview_desktop_request_status','Recover one native viewer approval with its original request and pane identifiers.',
                  {'request_id':JOB_ID, 'open_id':JOB_ID},['request_id','open_id']),
            tool('rdc_preview_activity','Read actual current and recent worker operations, visual focus and bounded job state. '
                 'An explicitly selected job_id includes at most 8 KiB of its real retained output. Never executes or repeats work.',
                 {'job_id':JOB_ID}),
            tool('rdc_preview_frame','Read one live frame for the embedded RDC view. '
                 'Does not create, close, pause, or mutate a browser or mobile session.',
                 {'session_id':PREVIEW_SESSION_ID,'job_id':JOB_ID,'open_id':JOB_ID},['session_id']),
            tool('rdc_preview_resize','Resize only the exact native window explicitly bound with resize_to_view enabled. Never changes focus or source. Recover pending operations instead of repeating uncertain mutations.',
                 {'session_id':PREVIEW_SESSION_ID,'width':{'type':'integer','minimum':240,'maximum':2560},
                  'height':{'type':'integer','minimum':180,'maximum':1600},
                  '_rdc_request_id':{'type':'string','minLength':1,'maxLength':200}},['session_id','width','height'],True),
            tool('rdc_file_list','List a directory within the granted roots.', {'path':STRING,'limit':{'type':'integer','minimum':1,'maximum':1000}}),
            tool('rdc_file_read','Inspect a file. Auto-detects supported raster images and returns an actual bounded MCP image for visual analysis; otherwise reads UTF-8 text with byte offsets and SHA-256. For images omit offset and limit; mode=image explicitly requests image inspection. Multi-frame images show their first frame. Use mode=bytes for exact binary or split UTF-8 pages up to 256 KiB. On resume pass the original sha256 as expected_sha256 and use next_offset. Decode data_base64 and verify the assembled digest.',
                 {'file_path':STRING,'offset':{'type':'integer','minimum':0},'limit':LIMIT,
                  'mode':{'type':'string','enum':['auto','text','image','bytes']},
                  'expected_sha256':{'type':'string','pattern':'^[0-9a-f]{64}$'},
                  'max_edge':{'type':'integer','minimum':320,'maximum':1600}},['file_path']),
            tool('rdc_media_compare', 'Compare two to nine authorized stills in input order on a numbered sheet.',
                 {'file_paths':{'type':'array','items':STRING,'minItems':2,'maxItems':9},
                  'max_edge':{'type':'integer','minimum':320,'maximum':1600}},['file_paths']),
            tool('rdc_media_preview', 'Inspect an authorized image, video or audio file. Returns a visual preview, timed contact sheet, single frame, waveform or stream information. Crop is [left,top,width,height] in oriented image pixels. Times are requested seconds.',
                 {'file_path':STRING, 'view':{'enum':['auto','info','waveform']},
                  'max_edge':{'type':'integer','minimum':320,'maximum':1600},
                  'crop':{'type':'array','items':{'type':'integer','minimum':0},'minItems':4,'maxItems':4},
                  'background':{'enum':['white','black','checker']},
                  'times_seconds':{'type':'array','items':{'type':'number','minimum':0},'minItems':1,'maxItems':12},
                  'samples':{'type':'integer','minimum':1,'maximum':12},
                  'start_seconds':{'type':'number','minimum':0},
                  'duration_seconds':{'type':'number','exclusiveMinimum':0}},['file_path']),
            tool('rdc_file_read_many','Read up to 20 independent text files in one call. Per-file failures are retained. Inspect images individually with rdc_file_read.',
                 {'file_paths':{'type':'array','items':STRING,'minItems':1,'maxItems':20}},['file_paths']),
            tool('rdc_code_context','Read one project-scoped coding context: bounded directory listing, literal source search and up to 20 SHA-256 versioned files. Relative file_paths resolve inside selected path. Source mode skips generated/dependency directories by default; search_mode=all includes them. Per-file errors remain visible; this is not an atomic snapshot.',
                 {'path':STRING,
                  'query':{'type':'string','minLength':1,'maxLength':2000},
                  'file_paths':{'type':'array','items':STRING,'maxItems':20},
                  'list_limit':{'type':'integer','minimum':1,'maximum':200},
                  'search_limit':{'type':'integer','minimum':1,'maximum':100},
                  'max_files':{'type':'integer','minimum':1,'maximum':1000},
                  'search_mode':{'type':'string','enum':['source','all']},
                  'read_matches':{'type':'integer','minimum':0,'maximum':5}},['path']),
            tool('rdc_code_edit_many','Apply up to 10 independent SHA-256-guarded exact edits inside one selected project in one approved cloud operation. Results and partial failures are explicit. Never automatically retry an uncertain batch.',
                 {'path':STRING,
                  'edits':{'type':'array','minItems':1,'maxItems':10,'items':{
                      'type':'object','properties':{
                          'file_path':STRING,'old_text':{**content,'minLength':1},
                          'new_text':content,'expected_sha256':SHA,
                          'expected_count':{'type':'integer','minimum':1,'maximum':10000}},
                      'required':['file_path','old_text','new_text','expected_sha256'],
                      'additionalProperties':False}}},['path','edits'],True),
            tool('rdc_file_search','Bounded literal content search; reports skipped files and truncation.',
                 {'path':STRING,'query':{'type':'string','minLength':1,'maxLength':2000},
                  'limit':{'type':'integer','minimum':1,'maximum':1000},'max_files':{'type':'integer','minimum':1,'maximum':10000}},['path','query']),
            tool('rdc_file_write','Atomically create a UTF-8 file. To replace, supply its current expected_sha256.',
                 {'file_path':STRING,'content':content,'expected_sha256':SHA},['file_path','content'],True),
            tool('rdc_file_edit','Replace exact text after verifying SHA-256 and occurrence count. Uses file_path.',
                 {'file_path':STRING,'old_text':{**content,'minLength':1},'new_text':content,'expected_sha256':SHA,
                  'expected_count':{'type':'integer','minimum':1,'maximum':10000}},
                 ['file_path','old_text','new_text','expected_sha256'],True),
            tool('rdc_directory_create','Create one directory within granted roots. Its parent must exist.',
                 {'path':STRING},['path'],True),
            tool('rdc_job_start','Start an authorized command as a durable job. argv runs without shell expansion. '
                 'Supply a shell explicitly when needed. A background process can still control the desktop; '
                 'never use shell, AppleScript or native input to bypass background-only work. '
                 'Command permissions are those of the worker account.',
                 {'argv':{'type':'array','minItems':1,'maxItems':256,'items':{'type':'string','maxLength':262144}},
                  'cwd':STRING,'timeout':{'type':'number','exclusiveMinimum':0,'maximum':604800},
                  'idempotency_key':{'type':'string','minLength':1,'maxLength':200}},['argv','cwd'],True,open_world=True),
            tool('rdc_job_run','Run a short authorized terminal command with a bounded inline wait. '
                 'Returns bounded output and exact exit status in this call if finished; '
                 'otherwise returns the original durable job ID for later status/output, '
                 'stdin, cancellation and recovery. A background process does not guarantee desktop isolation; '
                 'use independent browser tools, never shared Chrome or OS input for background tasks. '
                 'Same approvals and permissions as job_start.',
                 {'argv':{'type':'array','minItems':1,'maxItems':256,'items':{'type':'string','maxLength':262144}},
                  'cwd':STRING,'timeout':{'type':'number','exclusiveMinimum':0,'maximum':604800},
                  'idempotency_key':{'type':'string','minLength':1,'maxLength':200},
                  'wait_ms':{'type':'integer','minimum':0,'maximum':3000},
                  'output_limit':LIMIT},['argv','cwd'],True,open_world=True),
            tool('rdc_job_status','Read persistent job state and exit status.', {'job_id':JOB_ID},['job_id']),
            tool('rdc_job_output','Read a retained stdout/stderr log. offset=0 always means the beginning; offsets are bytes.',
                 {'job_id':JOB_ID,'offset':{'type':'integer','minimum':0},'limit':LIMIT},['job_id']),
            tool('rdc_job_list','List recent jobs, including completed jobs.', {'limit':{'type':'integer','minimum':1,'maximum':500}}),
            tool('rdc_job_cancel','Request cancellation of an owned job and its process group.', {'job_id':JOB_ID},['job_id'],True),
            tool('rdc_job_input','Queue UTF-8 stdin for an interactive job. close=true closes its stdin after this input.',
                 {'job_id':JOB_ID,'text':content,'close':{'type':'boolean'}},['job_id'],True),
            tool('rdc_request_status','Read a persisted approval decision. Approval itself is owner-only.', {'request_id':JOB_ID},['request_id']),
            tool('rdc_credentials_list','List owner-configured opaque credential aliases and permitted website origins. Never returns passwords or provider locators.'),
            tool('rdc_credentials_request','Request a private saved-password fill into a freshly observed password input. '
                 'Owner Allow Once or a matching persistent grant is required even in trusted mode. Never submits the form.',
                 {'credential_id':JOB_ID,'session_id':JOB_ID,'observation_id':JOB_ID,
                  'password_handle':{'type':'string','minLength':1,'maxLength':64},
                  'idempotency_key':{'type':'string','minLength':1,'maxLength':200}},
                 ['credential_id','session_id','observation_id','password_handle','idempotency_key'],True,open_world=True),
            tool('rdc_credentials_status','Read a credential request state without disclosing a password. Owner decisions are outside the agent catalog.',
                 {'request_id':JOB_ID},['request_id']),
        ]
        items.extend(target_jobs.descriptors(items))
        if self.adapters:
            items.extend(self.adapters.catalog())
        from .preview import UI_URI
        for item in items:
            if item['name'] == 'rdc_preview_open':
                item['_meta'] = {'ui':{'resourceUri':UI_URI, 'visibility':['model','app']},
                                 'openai/outputTemplate':UI_URI,
                                 'openai/widgetAccessible':True,
                                 'openai/ui':{'entrypoints':[{'type':'thread'}]}}
            elif item['name'] == 'rdc_request_status':
                item['_meta'] = {'ui':{'visibility':['model']}}
            elif item['name'] in ('rdc_preview_frame','rdc_preview_activity','rdc_preview_resize',
                                  'rdc_preview_desktop_open','rdc_preview_desktop_close','rdc_preview_desktop_request_status'):
                if item['name'] == 'rdc_preview_desktop_close':
                    item['inputSchema']['oneOf'] = [{'required':['preview_id']},{'required':['open_id']}]
                # Visibility is a routing hint; owner policy still governs every call.
                item['_meta'] = {'ui':{'visibility':['app']}, 'openai/widgetAccessible':True}
        return items

    def catalog(self):
        return list(self._tools.values())

    def _validate(self,name,arguments):
        if name not in self._tools:
            raise RDCError('unknown_tool', f'Unknown RDC tool: {name}')
        errors = sorted(self._validators[name].iter_errors(arguments),key=lambda e:str(e.path))
        if errors:
            raise RDCError('invalid_arguments',errors[0].message)
        if self.settings.background_only and name in (
                'rdc_desktop_pointer', 'rdc_desktop_keys', 'rdc_desktop_type', 'rdc_preview_resize'):
            raise RDCError('background_required',
                'Background-only mode blocks shared desktop input and window resizing. '
                'Use the independent Playwright browser. Foreground work requires an explicit owner configuration change.')
        if (self.settings.background_only and name == 'rdc_window_open'
                and arguments.get('resize_to_view', False)):
            raise RDCError('background_required',
                'Background-only previews are observational. Open the window without resize-to-view; '
                'resizing requires an explicit owner configuration change.')
        if name in target_jobs.TOOLS:
            target_jobs.validate(arguments, self.store.device_id)
        if name in ('rdc_job_start', 'rdc_job_run', target_jobs.START):
            if arguments.get('idempotency_key', '').startswith(target_jobs.PREFIX):
                raise RDCError('invalid_arguments', 'Reserved desktop job key.')
            if not self.settings.allow_exec:
                raise RDCError('capability_disabled','Command execution is disabled in the owner configuration.')
            if not arguments['argv'][0] or any('\0' in part for part in arguments['argv']):
                raise RDCError('invalid_arguments','Command and arguments cannot contain NUL, and command must be nonempty.')
            self.files.resolve(arguments['cwd'],directory=True)
        if name == 'rdc_media_compare':
            for path in arguments['file_paths']:
                self.files.resolve(path)
        if (name.startswith('rdc_file_') or name == 'rdc_media_preview') and 'file_path' in arguments:
            self.files.resolve(arguments['file_path'])
        if name == 'rdc_code_context':
            if arguments.get('read_matches',0) and 'query' not in arguments:
                raise RDCError('invalid_arguments','read_matches requires a search query.')
            selected = self.files.resolve(arguments['path'],directory=True)
            for candidate in arguments.get('file_paths',[]):
                # Relative coding paths belong to this selected project, never
                # the worker-wide default root. Reject escapes before listing.
                scoped = candidate if os.path.isabs(candidate) else str(selected / candidate)
                resolved = self.files.resolve(scoped)
                if resolved != selected and selected not in resolved.parents:
                    raise RDCError('path_denied',
                        'A code-context request may read only files beneath its selected directory.')
        if name == 'rdc_code_edit_many':
            selected = self.files.resolve(arguments['path'],directory=True)
            seen = set()
            # Validate every target before touching any file. Even a granted
            # sibling directory remains outside this explicitly selected task.
            for entry in arguments['edits']:
                candidate = entry['file_path']
                scoped = candidate if os.path.isabs(candidate) else str(selected / candidate)
                resolved = self.files.resolve(scoped)
                if resolved == selected or selected not in resolved.parents:
                    raise RDCError('path_denied',
                        'A coding edit must stay beneath its selected project.')
                if resolved in seen:
                    raise RDCError('invalid_arguments',
                        'One batch may edit each canonical file only once.')
                seen.add(resolved)
        if name in ('rdc_directory_create','rdc_file_list','rdc_file_search'):
            self.files.resolve(arguments.get('path','.'))

    def _execute(self,name,arguments,owner=False):
        self._validate(name,arguments)
        mutating = self._tools[name].get('x-rdc-mutating',False)
        if mutating and sys.platform == "darwin":
            with admission(self.settings.state_dir):
                return self._admitted(name, arguments, owner, mutating)
        return self._admitted(name, arguments, owner, mutating)

    def _admitted(self, name, arguments, owner, mutating):
        stopping = name in ('rdc_job_cancel','rdc_browser_close','rdc_mobile_close','rdc_preview_desktop_close')
        with self._input_lock:
            if name == target_jobs.START and self.store.get('paused') != 'false':
                raise RDCError('paused', 'Desktop job execution is paused.')
            if not owner and mutating and not stopping:
                if self.store.get('paused') == 'true':
                    raise RDCError('paused','Agent actions are paused by the owner. Read-only observation remains available.')
                if name == 'rdc_preview_desktop_open':
                    if not self._desktop_preview_available(arguments['session_id']):
                        raise RDCError('capability_disabled', 'Native desktop preview requires an owner-enabled supported macOS 14 or later workspace. Use the exact-source embedded preview instead.')
                    if 'open_id' in arguments:
                        # Validate the actual source before spending pane capacity.
                        binding = {key:arguments[key] for key in ('session_id','job_id') if key in arguments}
                        self._invoke_inner('rdc_preview_open', binding)
                        self._get_desktop_preview().admit(arguments['open_id'], arguments['session_id'], arguments.get('job_id'))
                # A trusted configuration alone cannot authorize OS input.
                # A foreground macOS owner session requires actual local OS
                # authentication. Other platforms and review mode retain
                # the explicit per-action owner review path.
                # Mirroring navigation always needs an exact owner decision,
                # even when other configured tools use trusted mode.
                if name in ('rdc_mobile_mirror_navigate','rdc_mobile_ios_app_launch','rdc_mobile_ios_direct_terminal_execute'):
                    return self._queue(name,arguments)
                if name in ('rdc_desktop_pointer','rdc_desktop_keys','rdc_desktop_type') and self.settings.desktop_mode != 'disabled':
                    if self.settings.approval_mode == 'trusted' and sys.platform == 'darwin':
                        if not self.native_control_status()['active']:
                            raise RDCError('owner_authorization_required',
                                           'Native input needs local owner authorization. Run rdc native-control authorize on the worker. No input was executed or queued.')
                    else:
                        return self._queue(name,arguments)
                if self.settings.approval_mode == 'review' and name != 'rdc_credentials_request':
                    if name=='rdc_preview_resize' and self.adapters:
                        # window_open is itself owner-reviewed. Its explicit
                        # binding-scoped grant covers continuous pane resizing;
                        # request arguments cannot create or expand that grant.
                        self.adapters.windows.require_resize_authorization(arguments['session_id'])
                    else:
                        return self._queue(name,arguments)
        # The lock is an admission gate, not a global tool execution lock.
        # Slow reads and browser navigation must not block pause or job cancel.
        return {'ok':True,**self._invoke(name,arguments)}

    def _guarded(self,operation,tool_name=None):
        try:
            result = operation()
            if isinstance(result,dict) and result.get('ok') is False:
                safe_record(self.diagnostics,'worker','operation_failed',tool_name)
            return result
        except RDCError as exc:
            safe_record(self.diagnostics,'worker','operation_failed',tool_name)
            return exc.result()
        except FileNotFoundError:
            safe_record(self.diagnostics,'worker','operation_failed',tool_name)
            return RDCError('not_found','Requested file or program does not exist.').result()
        except PermissionError:
            safe_record(self.diagnostics,'worker','operation_failed',tool_name)
            return RDCError('permission_denied','The operating system denied access.').result()
        except (OSError,ValueError,sqlite3.Error) as exc:
            safe_record(self.diagnostics,'worker','operation_failed',tool_name)
            return RDCError('operation_failed',str(exc)).result()
        except Exception:
            safe_record(self.diagnostics,'worker','unexpected_error',tool_name)
            raise

    def call(self,name,arguments=None):
        return self._guarded(lambda:self._execute(name,arguments if arguments is not None else {}),name)

    def owner_call(self,name,arguments=None):
        return self._guarded(lambda:self._execute(name,arguments if arguments is not None else {},owner=True),name)

    def _invoke(self,name,args):
        # Only admitted invocations reach this point. Validation failures and
        # pending owner approval are never presented as work being executed.
        token = self.activity.begin(name,args)
        try:
            result = self._invoke_inner(name,args)
        except Exception:
            self.activity.finish(token,success=False)
            raise
        self.activity.finish(token,result,success=not isinstance(result,dict) or result.get('ok',True))
        return result

    def _preview_sessions(self):
        if self.adapters:
            snapshot = getattr(self.adapters,'activity_status',self.adapters.status)()
        else:
            snapshot = {}
        allowed = ('session_id','backend','browser','url','title','width','height','observation_id','cursor',
                   'profile','platform','automation','input_notice','privacy_sensitive','setup_status','resize_to_view','bundle_id')
        sessions = []
        for category in ('browser','mobile','window'):
            for session in snapshot.get(category,{}).get('sessions',[]):
                row = {key:session[key] for key in allowed if key in session}
                row.update(kind=category,viewport={'width':row.get('width'),'height':row.get('height')})
                sessions.append(row)
        # Listing configured native targets performs no capture or native I/O.
        # They are never selected automatically by the preview.
        if self.adapters and self.settings.desktop_mode != 'disabled':
            sessions.append({'session_id':'desktop','kind':'desktop','title':'Configured desktop',
                             'width':None,'height':None,'viewport':{'width':None,'height':None}})
        if self.adapters and self.settings.adb_serial:
            sessions.append({'session_id':'android-adb','kind':'adb','title':'Configured Android device',
                             'width':None,'height':None,'viewport':{'width':None,'height':None}})
        sources = [snapshot.get(category,{}) for category in ('browser','mobile')]
        timestamps = [source['updated_at'] for source in sources if isinstance(source.get('updated_at'),(int,float))]
        status = {'busy':any(source.get('busy',False) for source in sources),
                  'status_stale':any(source.get('status_stale',False) for source in sources),
                  'updated_at':min(timestamps) if timestamps else time.time()}
        return sessions,status

    def _preview_activity(self,job_id=None):
        sessions,status = self._preview_sessions()
        activity = self.activity.snapshot({row['session_id'] for row in sessions})
        if any(row['tool'].startswith(('rdc_desktop_','rdc_android_')) for row in activity['current_operations']):
            status.update(busy=True,status_stale=True)
        return {'device_id':self.store.device_id,'observed_at':time.time(),
                'paused':self.store.get('paused')=='true','sessions':sessions,'session_status':status,
                **activity,**self.jobs.preview(job_id),'pending_approvals':len(self.store.approvals())}

    def _preview_task(self, job_id):
        # Optional exact-job binding, never a worker-wide job feed. The owner
        # explicitly supplies a job that belongs to this paired worker.
        # 'interrupted' means the outcome is unknown; keep its view available.
        state = self.jobs.status(job_id)['job']['status']
        return {'job_id':job_id,'status':state,
                'complete':state in ('completed','failed','cancelled','timed_out')}

    def _desktop_preview_available(self, session_id):
        return (native_preview_supported() and self.settings.desktop_preview_enabled
                and bool(session_id) and session_id not in ('desktop', 'android-adb')
                and not session_id.startswith('mobile-'))

    def _get_desktop_preview(self):
        # Startup is lazy; ordinary status and embedded reads never open a window.
        with self._input_lock:
            if self._desktop_preview is None:
                from .desktop_preview import DesktopPreview
                def capture(session_id, job_id=None):
                    args = {'session_id':session_id}
                    if job_id:
                        args['job_id'] = job_id
                    return self._invoke_inner('rdc_preview_frame', args)
                def active_sources():
                    sessions, status = self._preview_sessions()
                    if status['busy'] or status['status_stale']:
                        return None
                    return {row['session_id'] for row in sessions if row['kind'] in ('browser','window')}
                self._desktop_preview = DesktopPreview(self.settings.state_dir, capture, task=self._preview_task,
                                                       active_sources=active_sources)
            return self._desktop_preview

    def _invoke_inner(self,name,args):
        handlers = {'rdc_file_list':self.files.list,'rdc_file_read':self.files.read,'rdc_file_search':self.files.search,
                    'rdc_file_write':self.files.write,'rdc_file_edit':self.files.edit,'rdc_job_start':self.jobs.start,
                    'rdc_job_run':self.jobs.run,
                    'rdc_job_status':self.jobs.status,'rdc_job_output':self.jobs.output,'rdc_job_list':self.jobs.list,
                    'rdc_job_cancel':self.jobs.cancel,'rdc_job_input':self.jobs.input}
        if name in target_jobs.TOOLS:
            return target_jobs.dispatch(self.jobs, name, args)
        if name == 'rdc_media_compare':
            from .media import compare
            return compare(self.files, **args)
        if name == 'rdc_media_preview':
            from .media import preview
            return preview(self.files, **args)
        if name in handlers:
            return handlers[name](**args)
        if name == 'rdc_system_status':
            summary = self.status(summary=True)
            if sys.platform == "darwin":
                summary["update_admission"] = 1
            if args.get('include_connect_profile', False):
                from .connect_host import local_profile
                summary['connect_profile'] = local_profile()
            return summary
        if name == 'rdc_desktop_status' and self.adapters:
            return self._desktop_control_status(self.adapters.call(name,args))
        if name == 'rdc_diagnostics_status':
            if self.diagnostics is not None:
                return self.diagnostics.snapshot(**args)
            report = Diagnostics.read_status(self.settings.state_dir,**args)
            report.update(available=False,incomplete=True,
                          capture_scope='retained_history_only_live_capture_unavailable')
            return report
        if name == 'rdc_credentials_list':
            return self.credentials.list()
        if name == 'rdc_credentials_request':
            return self.credentials.request(**args)
        if name == 'rdc_credentials_status':
            return self.credentials.status(**args)
        if name == 'rdc_preview_desktop_open':
            selected = args['session_id']
            if not self._desktop_preview_available(selected):
                raise RDCError('capability_disabled','Native desktop preview requires an owner-enabled supported macOS 14 or later workspace. Use the exact-source embedded preview instead.')
            binding = {'session_id':selected}
            if args.get('job_id'):
                binding['job_id'] = args['job_id']
            self._invoke_inner('rdc_preview_open', binding)
            return self._get_desktop_preview().open(selected, job_id=args.get('job_id'), reopen=args.get('reopen',False),
                                                    **({'open_id':args['open_id']} if 'open_id' in args else {}))
        if name == 'rdc_preview_desktop_close':
            if 'open_id' in args:
                if self._desktop_preview is None and not (self.settings.desktop_preview_enabled and native_preview_supported()):
                    raise RDCError('capability_disabled','This worker does not offer a native desktop viewer.')
                return self._get_desktop_preview().disarm(args['open_id'])
            if self._desktop_preview is None:
                raise RDCError('preview_not_found','This worker has no owned desktop viewer with that identity.')
            return self._desktop_preview.close(args['preview_id'])
        if name == 'rdc_preview_activity':
            return self._preview_activity(**args)
        if name == 'rdc_preview_open':
            selected = args.get('session_id')
            if args.get('job_id') and not selected:
                raise RDCError('session_required','A job-linked floating preview requires its exact visual session.')
            if selected == 'desktop':
                raise RDCError('window_required','This preview requires the exact task window. Use rdc_window_list and rdc_window_open; full-display previews are disabled.')
            sessions = []
            if selected:
                available, _ = self._preview_sessions()
                sessions = [row for row in available if row['session_id'] == selected]
                if not sessions:
                    raise RDCError('session_not_found','Requested session is no longer active in this worker.')
            task = self._preview_task(args['job_id']) if args.get('job_id') else None
            return {'device_id':self.store.device_id,'session_id':selected,'sessions':sessions,
                    'paused':self.store.get('paused')=='true',
                    'viewer':{'bound_to_session':bool(selected),'close_keeps_working':True,'worker_required':True,
                               'desktop_preview_available':self._desktop_preview_available(selected),
                               'desktop_preview_disarm_available':self._desktop_preview_available(selected),
                              **({'task_job_id':task['job_id'],'task_complete':task['complete']} if task else {})},
                    'message':'This preview shows only the requested session. Closing it leaves work running.'
                              if selected else 'Pass the session_id for the visual source this task is using.'}
        if name == 'rdc_preview_frame':
            if args['session_id']=='desktop':
                raise RDCError('window_required','Select the exact task window. Full-display previews are disabled.')
            task = self._preview_task(args['job_id']) if args.get('job_id') else None
            if task and task['complete']:
                # No screenshot or application interaction after a confirmed
                # terminal job. The viewer can close itself without extra I/O.
                return {'device_id':self.store.device_id,'session_id':args['session_id'],
                        'task':task,'paused':self.store.get('paused')=='true'}
            if not self.adapters:
                raise RDCError('capability_disabled','Device adapters are unavailable.')
            if args.get('open_id') and self._desktop_preview is not None:
                self._desktop_preview.observe(args['open_id'], args['session_id'], args.get('job_id'))
            try:
                shot = self.adapters.snapshot(args['session_id'])
            except RDCError as exc:
                if exc.code!='mobile_preview_busy' or not args['session_id'].startswith('mobile-'):
                    raise
                return {'device_id':self.store.device_id,'session_id':args['session_id'],
                        'preview_waiting':True,'preview_status':'mobile_control_busy',
                        'paused':self.store.get('paused')=='true',**({'task':task} if task else {})}
            if args['session_id'] in ('desktop','android-adb'):
                shot = {key:value for key,value in shot.items() if key!='serial'}
            delivered_at = time.time()
            captured_at = delivered_at
            if args['session_id'].startswith('mobile-'):
                # A preview is display evidence only. Never substitute the
                # delivery clock for an unknown mobile capture receipt.
                if not isinstance(shot, dict) or shot.get('session_id') != args['session_id']:
                    raise RDCError('session_not_found','Mobile preview did not match the requested session.')
                # A failed wall clock cannot supply a serializable or
                # comparable delivery receipt. Refuse without recapturing.
                if not math.isfinite(delivered_at):
                    raise RDCError('mobile_preview_clock_invalid','Mobile preview delivery clock is unavailable.')
                captured_at = None
                source = shot.get('preview_frame_source')
                flag = shot.get('preview_only')
                receipt = shot.get('captured_at_ms')
                recognized = ((source == 'local_control_verified' and flag is True)
                              or (source == 'idle_display_only' and
                                  ('preview_only' not in shot or flag is False)))
                if (recognized and shot.get('capture_time_source') == 'host_receive'
                        and type(receipt) is int and 1 <= receipt <= 10**16
                        and receipt/1000 <= delivered_at):
                    captured_at = receipt/1000
                else:
                    # Retain the already guarded display without granting it
                    # provenance, observation authority or action correlation.
                    shot = shot | {'preview_frame_source':'unknown',
                                   'capture_time_source':'unknown',
                                   'captured_at_ms':None,'preview_only':True,
                                   'observation_id':None,'visual_gesture_available':False}
                # Display copies never confer observation or gesture authority.
                shot = shot | {'observation_id':None,'visual_gesture_available':False,
                               'action_correlated_feedback':False}
            return {**shot,'device_id':self.store.device_id,'captured_at':captured_at,
                    **({'delivered_at':delivered_at} if args['session_id'].startswith('mobile-') else {}),
                    'viewport':{'width':shot['width'],'height':shot['height']},
                    'paused':self.store.get('paused')=='true',**({'task':task} if task else {})}
        if name == 'rdc_preview_resize':
            if not self.adapters or not args['session_id'].startswith('window-'):
                raise RDCError('resize_not_enabled','Only explicitly resize-enabled native window bindings accept this request.')
            with self.adapters._native_lock:
                result=self.adapters.windows.resize(args['session_id'],args['width'],args['height'],request_id=args.get('_rdc_request_id'))
            return {**result,'device_id':self.store.device_id}
        if name == 'rdc_code_context':
            project = self.files.resolve(args['path'],directory=True)
            paths = list(args.get('file_paths',[]))
            # Combined output remains bounded for cloud result transport. Files
            # keep their independent hash and truncated/offset fields.
            listing = self.files.list(str(project),limit=args.get('list_limit',120))
            mode = args.get('search_mode','source')
            # Local source discovery should not spend the first thousand file
            # visits on generated bundles or dependencies. Explicit "all"
            # mode retains the original comprehensive search semantics.
            excluded = () if mode == 'all' else (
                '.git','node_modules','.venv','__pycache__','.next',
                'dist','build','target')
            matches = (self.files.search(str(project),args['query'],
                       limit=args.get('search_limit',100),
                       max_files=args.get('max_files',1000),
                       exclude_dirs=excluded)
                       if 'query' in args else None)
            auto_read_count = 0
            if matches is not None and args.get('read_matches',0):
                # The first distinct search hits can be read during this same
                # request, saving a separate remote discovery-to-read hop.
                # Normalize without resolving aliases: revalidate at read time.
                def path_key(value):
                    return os.path.normpath(value if os.path.isabs(value)
                                            else str(project / value))
                seen = {path_key(path) for path in paths}
                for match in matches['matches']:
                    if auto_read_count >= args['read_matches'] or len(paths) >= 20:
                        break
                    match_path = match['file_path']
                    key = path_key(match_path)
                    if key in seen:
                        continue
                    seen.add(key)
                    paths.append(match_path)
                    auto_read_count += 1
            reads = []
            if paths:
                read_limit = min(16384,max(1024,self.settings.max_read_bytes//len(paths)))
                def checked_read(path):
                    # The alias may have changed after initial admission or
                    # directory/search work. Recheck within the selected
                    # subtree and read the canonical path, not the alias.
                    scoped = path if os.path.isabs(path) else str(project / path)
                    resolved = self.files.resolve(scoped)
                    if resolved != project and project not in resolved.parents:
                        raise RDCError('path_denied',
                            'A code-context request may read only files beneath its selected directory.')
                    return {'ok':True,**self.files.read(str(resolved),limit=read_limit)}
                def read_one(path):
                    return self._guarded(lambda: checked_read(path))
                reads = _ordered_reads(read_one, paths)
            return {'path':str(project),'listing':listing,'search':matches,
                    'search_mode':mode,'excluded_directories':list(excluded) if matches is not None else [],
                    'reads':reads,'auto_read_count':auto_read_count,
                    'read_limit_per_file':min(16384,
                        max(1024,self.settings.max_read_bytes//len(paths))) if paths else 0}
        if name == 'rdc_code_edit_many':
            project = self.files.resolve(args['path'],directory=True)
            results = []
            for entry in args['edits']:
                def edit_one():
                    candidate = entry['file_path']
                    scoped = candidate if os.path.isabs(candidate) else str(project / candidate)
                    resolved = self.files.resolve(scoped)
                    # Recheck at the moment of each edit, not only at admission.
                    if resolved == project or project not in resolved.parents:
                        raise RDCError('path_denied',
                            'A coding edit must stay beneath its selected project.')
                    return self.files.edit(
                        file_path=str(resolved),
                        old_text=entry['old_text'],new_text=entry['new_text'],
                        expected_sha256=entry['expected_sha256'],
                        expected_count=entry.get('expected_count',1),
                        scoped_root=str(project))
                outcome = self._guarded(edit_one,'rdc_code_edit_many')
                results.append(outcome if outcome.get('ok') is False
                               else {'ok':True,**outcome})
            applied = sum(item['ok'] is True for item in results)
            failed = len(results) - applied
            return {'ok':failed == 0,'results':results,'applied':applied,
                    'failed':failed,'partial':bool(applied and failed),
                    'atomic_across_files':False,'recovery':'Inspect each file SHA before any new mutation.'}
        if name == 'rdc_file_read_many':
            paths = args['file_paths']
            def read(path):
                return self._guarded(lambda:{'ok':True,**self.files.read(path,limit=max(1024,self.settings.max_read_bytes//len(paths)))})
            return {'results':_ordered_reads(read, paths)}
        if name == 'rdc_directory_create':
            path = self.files.resolve(args['path'])
            path.mkdir(exist_ok=True,mode=0o700)
            return {'path':str(path)}
        if name in ('rdc_request_status','rdc_preview_desktop_request_status'):
            with self.store.connection() as db:
                db.execute("UPDATE approvals SET status='expired' "
                           "WHERE id=? AND status='pending' AND expires_at<?",
                           (args['request_id'], time.time()))
                row = db.execute('SELECT * FROM approvals WHERE id=?',(args['request_id'],)).fetchone()
            if not row:
                raise RDCError('request_not_found','Approval request not found.')
            if name == 'rdc_preview_desktop_request_status':
                if row['name'] != 'rdc_preview_desktop_open':
                    raise RDCError('request_not_found', 'Native viewer approval not found.')
                data = self.store.approval_data(row)
                if data['arguments'].get('open_id') != args['open_id']:
                    raise RDCError('request_not_found', 'Native viewer approval not found.')
                return {'request':{key:data[key] for key in ('id','name','status','arguments','result')}}
            return {'request':self.store.approval_data(row)}
        if self.adapters:
            return self.adapters.call(name,args)
        raise RDCError('capability_disabled','Device adapters are unavailable.')

    def _queue(self,name,args):
        encoded = json.dumps(args,sort_keys=True,separators=(',',':'))
        digest = hashlib.sha256((name+'\n'+encoded).encode()).hexdigest()
        key = f'{name}:{args["idempotency_key"]}' if args.get('idempotency_key') else None
        identifier = str(uuid.uuid4())
        now = time.time()
        with self.store.connection() as db:
            db.execute('BEGIN IMMEDIATE')
            if key:
                db.execute("UPDATE approvals SET status='expired' "
                           "WHERE client_key=? AND status='pending' AND expires_at<?",
                           (key, now))
                row = db.execute('SELECT * FROM approvals WHERE client_key=?',(key,)).fetchone()
                if row:
                    if row['digest'] != digest:
                        raise RDCError('idempotency_conflict','This retry key belongs to different approval arguments.')
                    if row['result']:
                        return json.loads(row['result'])
                    return {'ok':True,'status':row['status'],'request_id':row['id'],'expires_at':row['expires_at']}
            db.execute('INSERT INTO approvals(id,name,arguments,digest,status,created_at,expires_at,client_key) VALUES (?,?,?,?,?,?,?,?)',
                       (identifier,name,encoded,digest,'pending',now,now+900,key))
        return {'ok':True,'status':'pending_approval','request_id':identifier,'expires_at':now+900,
                'message':'Review this exact request using the local owner command rdc owner-review list. Native desktop input can take over your mouse or keyboard; the live preview is observation only.'}

    def decide(self,request_id,approve):
        return self._guarded(lambda:self._decide(request_id,approve))

    def _decide(self,request_id,approve):
        if type(approve) is not bool:
            raise RDCError('invalid_arguments','approve must be a boolean.')
        with self.store.connection() as db:
            db.execute('BEGIN IMMEDIATE')
            row = db.execute('SELECT * FROM approvals WHERE id=?',(request_id,)).fetchone()
            if not row:
                raise RDCError('request_not_found','Approval request not found.')
            if row['status'] != 'pending':
                raise RDCError('already_decided','This request has already been decided or is executing.')
            if row['expires_at'] < time.time():
                # Persist outside the raising transaction below.
                expired = True
                db.execute("UPDATE approvals SET status='expired' WHERE id=?",(request_id,))
            else:
                expired = False
                db.execute('UPDATE approvals SET status=? WHERE id=?',('executing' if approve else 'rejected',request_id))
        if expired:
            raise RDCError('expired','This review request has expired. Submit a fresh request.')
        if not approve:
            result = {'ok':True,'status':'rejected','request_id':request_id}
        else:
            arguments = json.loads(row['arguments'])
            expected = hashlib.sha256((row['name']+'\n'+row['arguments']).encode()).hexdigest()
            if expected != row['digest']:
                result = RDCError('integrity_error','Stored request integrity check failed.').result()
            else:
                result = self.owner_call(row['name'],arguments)
        with self.store.connection() as db:
            db.execute('UPDATE approvals SET status=?,result=? WHERE id=?',
                       ('completed' if approve and result['ok'] else 'failed' if approve else 'rejected',json.dumps(result),request_id))
        return result

    def _chrome_eligible(self):
        return (self.settings.desktop_mode == 'shared' and self.settings.access_mode == 'full-host'
                and self.settings.browser_backend == 'playwright' and self._native_control_eligible())

    def _browser_owner_epoch(self):
        with self._input_lock:
            if self._chrome_deadline and self._chrome_eligible() and time.monotonic() < self._chrome_deadline:
                return self._chrome_epoch
            if self._chrome_deadline:
                self._clear_chrome()
            return None

    def _clear_chrome(self):
        self._chrome_deadline = 0.0
        self._chrome_epoch += 1

    def revoke_chrome(self):
        with self._input_lock:
            self._clear_chrome()
            return {'ok':True, 'chrome_active':False}

    def authorize_chrome(self, minutes):
        # Local owner API only. This grant never enables desktop pointer or keys.
        if type(minutes) is not int or not 15 <= minutes <= 480:
            raise RDCError('invalid_arguments','Choose 15 to 480 minutes.')
        with self._input_lock:
            if not self._chrome_eligible():
                raise RDCError('chrome_unavailable','A trusted shared Mac worker must be active.')
            if self._native_control_authorizing:
                raise RDCError('authorization_in_progress','Complete the current local authentication.')
            epoch = self._chrome_epoch
            self._native_control_authorizing = True
        try:
            from .native_control import authenticate_owner
            accepted = authenticate_owner(minutes, chrome=True) is True
        finally:
            with self._input_lock:
                self._native_control_authorizing = False
        with self._input_lock:
            if not accepted or epoch != self._chrome_epoch or not self._chrome_eligible():
                raise RDCError('owner_authentication_failed','Chrome access was declined or revoked.')
            self._chrome_epoch += 1
            self._chrome_deadline = time.monotonic() + 60 * minutes
            return {'ok':True,'chrome_active':True,'duration_minutes':minutes}

    def _native_control_eligible(self):
        return (not self._native_control_closed
                and sys.platform == 'darwin'
                and self.adapters is not None
                and self.settings.approval_mode == 'trusted'
                and self.settings.desktop_mode != 'disabled'
                and not self.settings.background_only
                and self.store.get('paused') != 'true')

    def _clear_native_control(self):
        self._native_control_deadline = 0.0
        self._native_control_epoch += 1

    def native_control_status(self):
        with self._input_lock:
            eligible = self._native_control_eligible()
            now = time.monotonic()
            if self._native_control_deadline and (
                    not eligible or now >= self._native_control_deadline):
                self._clear_native_control()
            remaining = max(0.0, self._native_control_deadline - now)
            return {
                'chrome_authorized': self._browser_owner_epoch() is not None,
                'chrome_seconds': max(0,int(self._chrome_deadline - time.monotonic())),
                'supported': sys.platform == 'darwin',
                'eligible': eligible,
                'active': eligible and remaining > 0,
                'remaining_seconds': int(remaining + 0.999999),
                'authorizing': self._native_control_authorizing,
                'scope': 'current foreground desktop worker',
                'owner_command': 'rdc native-control authorize',
            }

    def authorize_native_control(self, duration_minutes):
        """Called only by the authenticated local owner interface."""
        if type(duration_minutes) is not int or not 15 <= duration_minutes <= 480:
            raise RDCError('invalid_arguments', 'Choose a session duration of 15 to 480 minutes.')
        with self._input_lock:
            current = self.native_control_status()
            if not current['eligible']:
                raise RDCError('native_control_unavailable',
                               'Native authorization requires a running, trusted, unpaused macOS foreground worker.')
            if current['active']:
                return {'ok': True, 'native_control_session': current}
            if self._native_control_authorizing:
                raise RDCError('authorization_in_progress', 'Complete or cancel the existing local authentication.')
            epoch = self._native_control_epoch
            self._native_control_authorizing = True
        accepted = False
        try:
            from .native_control import authenticate_owner
            accepted = authenticate_owner(duration_minutes) is True
        finally:
            with self._input_lock:
                self._native_control_authorizing = False
                if (accepted and epoch == self._native_control_epoch
                        and self._native_control_eligible()):
                    self._native_control_deadline = time.monotonic() + duration_minutes * 60
                else:
                    accepted = False
        if not accepted:
            raise RDCError('owner_authentication_failed',
                           'Local owner authentication was cancelled, unavailable or revoked. No permission was granted.')
        return {'ok': True, 'native_control_session': self.native_control_status()}

    def revoke_native_control(self):
        with self._input_lock:
            self._clear_native_control()
            return {'ok': True, 'native_control_session': self.native_control_status(),
                    'message': 'Native input authorization revoked. Already-admitted actions may finish.'}

    def _desktop_control_status(self, status):
        result = dict(status)
        session = self.native_control_status()
        result['native_control_session'] = session
        result['owner_input_approval_required'] = (
            self.settings.desktop_mode != 'disabled' and not session['active'])
        if session['active']:
            result['isolation'] = 'Owner-authorized foreground input uses the real OS cursor and keyboard.'
        elif session['eligible']:
            result['isolation'] = 'Native input needs local owner authorization. Use rdc native-control authorize.'
        return result

    def pause(self,paused=True):
        if type(paused) is not bool:
            raise RDCError('invalid_arguments','paused must be a boolean.')
        with self._input_lock:
            self.store.set('paused','true' if paused else 'false')
            if paused:
                self._clear_chrome()
                self._clear_native_control()
        return {'ok':True,'paused':paused,'message':'Already-admitted actions may finish. Running jobs continue; cancel them individually when needed.'}

    def status(self,summary=False):
        jobs = self.jobs.count() if summary else self.jobs.list()['jobs']
        approvals = self.store.approvals_count() if summary else self.store.approvals()
        result = {'ok':True,'name':'RDC','version':__version__,'device_id':self.store.device_id,
                  'settings':self.settings.public(),'paused':self.store.get('paused')=='true',
                  'adapters':self.adapters.status() if self.adapters else {},
                  'jobs':jobs,'approvals':approvals,
                  'terminal_supervisor':self.jobs.warm_status()}
        if 'desktop' in result['adapters']:
            result['adapters']['desktop'] = self._desktop_control_status(result['adapters']['desktop'])
        if summary:
            result.pop('jobs')
            result.pop('approvals')
            result['job_count'] = jobs
            result['pending_approvals'] = approvals
        else:
            result['credentials'] = self.credentials.owner_snapshot()
        return result

    def snapshot(self,session_id=None):
        if not self.adapters:
            raise RDCError('capability_disabled','Device adapters are unavailable.')
        return self.adapters.snapshot(session_id)

    def close(self):
        with self._input_lock:
            self._native_control_closed = True
            self._clear_chrome()
            self._clear_native_control()
        try:
            if self._desktop_preview is not None:
                self._desktop_preview.shutdown()
            self.credentials.close()
            if self.adapters:
                self.adapters.close()
        finally:
            try:
                self.jobs.close()
            finally:
                try:
                    if self.diagnostics is not None:
                        self.diagnostics.close()
                except Exception:
                    pass
