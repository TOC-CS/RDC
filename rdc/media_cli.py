"""Local preview adapter for RDC hosts whose catalog predates media tools."""
import argparse
import base64
import json
import os
from pathlib import Path
import tempfile

from .config import Settings
from .errors import RDCError
from .files import Files
from .media import preview, compare


def _settings(state):
    # The live desktop branch has two UI preferences absent from the portable
    # settings class. Preserve every file grant, including the actual state path.
    data = json.loads((state/'config.json').read_text())
    for key in ('background_only','desktop_preview_enabled'):
        data.pop(key,None)
    settings = Settings(**data)
    if settings.state_dir.resolve() != state.resolve():
        raise ValueError('State directory mismatch')
    return settings


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('paths',nargs='+',help='One media path or two to nine stills to compare')
    parser.add_argument('--state-dir',required=True,type=Path)
    parser.add_argument('--output-dir',required=True,type=Path)
    parser.add_argument('--view',choices=['auto','info','waveform'],default='auto')
    parser.add_argument('--edge',type=int,default=1280)
    parser.add_argument('--crop',nargs=4,type=int,metavar=('LEFT','TOP','WIDTH','HEIGHT'))
    parser.add_argument('--background',choices=['white','black','checker'],default='white')
    parser.add_argument('--times',nargs='+',type=float)
    parser.add_argument('--samples',type=int)
    parser.add_argument('--start',type=float)
    parser.add_argument('--duration',type=float)
    args=parser.parse_args(argv)
    if not 320 <= args.edge <= 1600 or (args.samples is not None and not 1 <= args.samples <= 12):
        parser.error('Use an edge of 320 to 1600 pixels and 1 to 12 samples.')
    if args.crop and max(args.crop)>1000000:
        parser.error('Invalid crop.')
    try:
        files=Files(_settings(args.state_dir))
        directory=files.resolve(args.output_dir,directory=True)
        if len(args.paths)>1:
            if args.view!='auto' or any(x is not None for x in
                    (args.crop,args.times,args.samples,args.start,args.duration)) or args.background!='white':
                parser.error('Use only --edge with a still comparison.')
            result=compare(files,args.paths,args.edge)
        else:
            result=preview(files,args.paths[0],view=args.view,max_edge=args.edge,crop=args.crop,
                           background=args.background,times_seconds=args.times,samples=args.samples,
                           start_seconds=args.start,duration_seconds=args.duration)
        if 'data' in result:
            raw=base64.b64decode(result.pop('data'),validate=True)
            suffix='.png' if result['mime_type']=='image/png' else '.jpg'
            with tempfile.NamedTemporaryFile(dir=directory,prefix='rdc-preview-',suffix=suffix,delete=False) as f:
                try:
                    f.write(raw)
                    f.flush()
                except BaseException:
                    Path(f.name).unlink(missing_ok=True)
                    raise
                result['preview_path']=f.name
        print(json.dumps(dict(ok=True,**result)))
        return 0
    except RDCError as exc:
        print(json.dumps(exc.result()))
    except (OSError,ValueError,TypeError,ImportError):
        print(json.dumps({'ok':False,'error':{'code':'media_unavailable',
            'message':'Check the file, state directory, optional dependencies and output directory.'}}))
    return 1


if __name__ == '__main__':
    raise SystemExit(main())
