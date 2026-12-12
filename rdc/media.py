"""Read-only local media inspection. Only rendered pixels cross the MCP boundary."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from fractions import Fraction
from threading import BoundedSemaphore
import base64
import io
import json
import math
import os
import selectors
import shutil
import subprocess
import time

from .errors import RDCError
from .file_images import MAX_OUTPUT_BYTES, _encode, _fingerprint, identify_image, read_image

_INPUT = ['-protocol_whitelist', 'fd', '-format_whitelist',
          'mov,matroska,webm,avi,mpegts,mp3,wav,flac,ogg,aac,aiff,mpeg']
_FIELDS = ('format=duration,start_time:stream=start_time,r_frame_rate,time_base,index,codec_name,codec_type,width,height,avg_frame_rate,'
           'sample_rate,channels,duration:stream_disposition=attached_pic:stream_side_data=rotation')


def _require(condition, message):
    if not condition:
        raise RDCError('invalid_arguments', message)


def _decode(source, name, args, deadline, limit):
    # The seekable descriptor is the already checked file. No network or
    # secondary filesystem protocols, shell expansion, or source path reopening.
    binary = shutil.which(name)
    if not binary or os.name != 'posix':
        raise RDCError('media_decoder_unavailable', 'Audio and video require POSIX FFmpeg and ffprobe with fd input.')
    # Buffered seek can leave the inherited kernel offset past the header.
    os.lseek(source.fileno(), 0, os.SEEK_SET)
    command = [binary, '-v', 'error', '-max_alloc', '134217728', *args]
    fail = RDCError('media_decode_failed', 'Cannot decode this stream or requested time. Check the format and FFmpeg fd support.')
    with subprocess.Popen(command, stdin=source, stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, close_fds=True,
                          env={'PATH': os.environ.get('PATH', ''), 'LC_ALL': 'C'}) as child:
        try:
            data = bytearray()
            with selectors.DefaultSelector() as selector:
                selector.register(child.stdout, selectors.EVENT_READ)
                while True:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0 or not selector.select(remaining):
                        raise RDCError('media_timeout', 'Media inspection exceeded its time budget.')
                    chunk = os.read(child.stdout.fileno(), 65536)
                    if not chunk:
                        break
                    data.extend(chunk)
                    if len(data) > limit:
                        raise RDCError('media_too_large', 'Decoded preview exceeds its byte budget.')
            if child.wait(timeout=max(.01, deadline-time.monotonic())) or not data:
                raise fail
            return bytes(data)
        except subprocess.TimeoutExpired:
            raise RDCError('media_timeout', 'Media decoder timed out.') from None
        finally:
            if child.poll() is None:
                child.kill()


def _seconds(value):
    try:
        n = float(value)
        return n if math.isfinite(n) and n > 0 else None
    except (TypeError, ValueError):
        return None


def _probe(source, deadline):
    raw = _decode(source, 'ffprobe', [*_INPUT, '-show_entries', _FIELDS,
                  '-of', 'json', 'fd:'], deadline, 256 * 1024)
    report = json.loads(raw)
    streams = report.get('streams', [])
    video = next((s for s in streams if s.get('codec_type') == 'video'
                  and not s.get('disposition', {}).get('attached_pic')), {})
    audio = next((s for s in streams if s.get('codec_type') == 'audio'), {})
    if not (video or audio):
        raise RDCError('unsupported_media', 'No supported audio or video stream was found.')
    duration = _seconds(report.get('format', {}).get('duration'))
    rotation = next((x['rotation'] for x in video.get('side_data_list', []) if 'rotation' in x), 0)
    return dict(_batch=(video, report.get("format", {}).get("start_time")),
                duration_seconds=duration or _seconds((video or audio).get('duration')),
                video_seconds=_seconds(video.get('duration')), audio_seconds=_seconds(audio.get('duration')),
                video_index=video.get('index'), audio_index=audio.get('index'),
                video_codec=video.get('codec_name'), audio_codec=audio.get('codec_name'),
                source_width=video.get('width'), source_height=video.get('height'),
                rotation_degrees=rotation, average_frame_rate=video.get('avg_frame_rate'),
                audio_channels=audio.get('channels'), sample_rate=audio.get('sample_rate'))


def _timestamp(seconds):
    ms = round(seconds * 1000)
    return f'{ms//3600000:02}:{ms//60000%60:02}:{ms//1000%60:02}.{ms%1000:03}'


def _frame(source, stream, seconds, edge, deadline):
    from PIL import Image
    scale = f"scale=w='min({edge},iw)':h='min({edge},ih)':force_original_aspect_ratio=decrease"
    # Intermediate PNG travels only over a local pipe. Even RGBA16 fits
    # the existing 16 MiB budget at this size. Keep defaults above it.
    compression = ['-compression_level', '1'] if edge <= 1280 else []
    raw = _decode(source, 'ffmpeg', ['-nostdin', '-threads', '2', '-ss', f'{seconds:.6f}',
                  *_INPUT, '-i', 'fd:', '-map', f'0:{stream}', '-an', '-sn', '-dn',
                  '-frames:v', '1', '-vf', scale, '-c:v', 'png', *compression, '-threads', '1',
                  '-f', 'image2pipe', 'pipe:1'], deadline, 16 * 1024 * 1024)
    with Image.open(io.BytesIO(raw), formats=['PNG']) as image:
        return image.convert('RGB')


def _png_frames(data, count):
    """Split bounded image2pipe output at actual PNG chunk boundaries."""
    pos, frames = 0, []
    for _ in range(count):
        start = pos
        if data[pos:pos+8] != b'\x89PNG\r\n\x1a\n':
            raise ValueError('Missing PNG signature')
        pos += 8
        while True:
            size = int.from_bytes(data[pos:pos+4], 'big')
            kind = data[pos+4:pos+8]
            pos += size + 12
            if pos > len(data) or pos-start > 16 * 1024 * 1024:
                raise ValueError('Incomplete or oversized frame')
            if kind == b'IEND':
                if size:
                    raise ValueError('Invalid PNG terminator')
                break
        frames.append(data[start:pos])
    if pos != len(data):
        raise ValueError('Unexpected trailing frame data')
    return frames


def _batch_frames(source, meta, times, edge, deadline):
    """Decode nearby samples together. Return None when individual seeks are safer."""
    from PIL import Image
    timing = meta.get('_batch')
    unique = sorted(set(times))
    if not timing or len(unique) < 3 or edge > 1280:
        return None
    video, origin = timing
    try:
        rate = Fraction(video['avg_frame_rate'])
        tick = Fraction(video['time_base'])
        if (float(origin) != 0 or float(video['start_time']) != 0 or tick <= 0
                or not 0 < rate <= 120 or rate != Fraction(video['r_frame_rate'])):
            return None
        # Avoid scanning long prefixes, large frames or sparse timelines.
        # Seek once near a late cluster. Preserve source PTS so the
        # selection, rounding and labels use the original timeline.
        start = math.floor(unique[0])
        span = unique[-1] - start
        work = math.ceil(float(rate) * span) + 1
        if (work > min(300, 40 * len(unique))
                or work * video['width'] * video['height'] > 260_000_000
                or edge * edge * len(unique) > 9_000_000):
            return None
        # Match FFmpeg's microsecond input and nearest stream tick rounding.
        ticks = [math.floor(Fraction(f'{s:.6f}') / tick + Fraction(1, 2)) for s in unique]
        # A nominal collision or a final partial frame needs the existing
        # per-seek handling, including its adjusted last-frame label.
        nominal = [math.ceil(t * tick * rate) for t in ticks]
        duration = meta.get('video_seconds') or meta.get('duration_seconds')
        if (len(set(nominal)) != len(unique) or not duration
                or unique[-1] > duration - float(1 / rate)
                or max(ticks) >= 2**53):
            return None
    except (KeyError, ValueError, TypeError, ZeroDivisionError, OverflowError):
        return None

    # Select the first presentation timestamp crossing each requested tick.
    # If two requests land on one frame the count check forces ordinary seeks.
    expr = '+'.join(f'gte(pts,{t})*(isnan(prev_pts)+lt(prev_pts,{t}))' for t in ticks)
    scale = f"scale=w='min({edge},iw)':h='min({edge},ih)':force_original_aspect_ratio=decrease"
    seek = ['-copyts', '-ss', str(start)] if start else []
    args = ['-nostdin', '-threads', '2', *seek, '-t', f'{span+2:.6f}', *_INPUT,
            '-i', 'fd:', '-map', f"0:{meta['video_index']}", '-an', '-sn', '-dn',
            '-frames:v', str(len(unique)), '-vf', f"select='{expr}',{scale}",
            '-fps_mode', 'passthrough', '-c:v', 'png', '-compression_level', '1',
            '-threads', '1', '-f', 'image2pipe', 'pipe:1']
    try:
        raw = _decode(source, 'ffmpeg', args, deadline, 24*1024*1024)
        images = {}
        for stamp, frame in zip(unique, _png_frames(raw, len(unique))):
            with Image.open(io.BytesIO(frame), formats=['PNG']) as image:
                if max(image.size) > edge:
                    return None
                images[stamp] = image.convert('RGB')
        return images
    except RDCError as error:
        if error.code not in ('media_decode_failed', 'media_too_large'):
            raise
    except (OSError, ValueError, SyntaxError):
        pass
    return None


# Share one additional decoder slot across the worker. Concurrent callers
# can proceed serially without waiting for this optimization.
_extra_decoder = BoundedSemaphore(1)


def _sheet(source, meta, times, edge, deadline, reopen=None):
    from PIL import Image, ImageDraw, ImageFont
    stream = meta['video_index']
    seeks = []

    def fetch(handle, seconds, size):
        try:
            image = _frame(handle, stream, seconds, size, deadline)
        except RDCError as failure:
            # Seeking inside the last displayed frame can leave no later
            # presentation timestamp. Retry once and expose the adjusted seek.
            end = meta['video_seconds'] or meta['duration_seconds']
            try:
                period = float(1 / Fraction(meta['average_frame_rate']))
            except (TypeError, ValueError, ZeroDivisionError, OverflowError):
                period = 0
            if (failure.code != 'media_decode_failed' or not end or
                    not 0 < period <= 5 or not 0 < end-seconds <= period):
                raise
            seconds = max(0, end-period-0.000001)
            image = _frame(handle, stream, seconds, size, deadline)
        return image, seconds

    if len(times) == 1:
        image, seek = fetch(source, times[0], edge)
        return image, [seek]
    portrait = meta['source_height'] > meta['source_width']
    if abs(meta['rotation_degrees']) % 180 == 90:
        portrait = not portrait
    cols = min(len(times), 4 if portrait else (2 if len(times) <= 4 else 3))
    rows = math.ceil(len(times)/cols)
    # Keep timestamps legible on small sheets and preserve vertical frames.
    cell_w = edge // cols
    cell_h = min(edge // rows, int(cell_w * (1.6 if portrait else .68)) + 26)
    label_h = min(28, max(13, cell_h//5))
    canvas = Image.new('RGB', (cell_w*cols, cell_h*rows), '#10141c')
    draw = ImageDraw.Draw(canvas)
    font = ImageFont.load_default(size=min(label_h-3, max(9, cell_w//9)))
    size = min(edge, max(cell_w,cell_h)*2)
    batch = _batch_frames(source, meta, times, size, deadline)
    bounds = (cell_w-4, cell_h-label_h-2)

    def tile(handle, stamp):
        if batch is None:
            frame, seek = fetch(handle, stamp, size)
        else:
            frame, seek = batch[stamp], stamp
        frame.thumbnail(bounds, Image.Resampling.LANCZOS)
        return frame, seek

    # Independent file descriptions are essential. dup() would share a
    # seek position and could silently mix up two requested frames.
    stamps = list(dict.fromkeys(times))
    tiles = {}
    if (batch is None and reopen is not None and len(stamps) >= 2
            and meta['source_width'] * meta['source_height'] <= 8_500_000
            and _extra_decoder.acquire(blocking=False)):
        try:
            with reopen() as second, ThreadPoolExecutor(max_workers=1) as pool:
                for i in range(0, len(stamps)-1, 2):
                    a, b = stamps[i:i+2]
                    other = pool.submit(tile, second, b)
                    tiles[a] = tile(source, a)
                    tiles[b] = other.result()
        finally:
            _extra_decoder.release()
    for i, seconds in enumerate(times):
        if seconds not in tiles:
            tiles[seconds] = tile(source, seconds)
        frame, seek = tiles[seconds]
        seeks.append(seek)
        x, y = i%cols*cell_w, i//cols*cell_h
        canvas.paste(frame, (x+(cell_w-frame.width)//2,y+(cell_h-label_h-frame.height)//2))
        draw.text((x+cell_w//2, y+cell_h-label_h//2), _timestamp(seeks[-1]),
                  font=font, fill='white', anchor='mm')
    return canvas, seeks


def _waveform(source, meta, start, duration, edge, deadline):
    from PIL import Image, ImageDraw
    from .wave_peaks import peaks
    _require(meta['audio_index'] is not None, 'No audio stream is available.')
    _require(duration <= 120, 'Select a waveform interval of at most 120 seconds.')
    pcm = _decode(source, 'ffmpeg', ['-nostdin','-ss',f'{start:.6f}',*_INPUT,'-i','fd:',
                  '-map',f"0:{meta['audio_index']}",'-t',f'{duration:.6f}','-vn','-sn',
                  '-ac','1','-ar','16000','-f','s16le','pipe:1'], deadline, 4_000_000)
    bins, backend = peaks(pcm, edge)
    height = max(100,edge//4)
    canvas = Image.new('RGB',(edge,height),'#10141c')
    draw = ImageDraw.Draw(canvas)
    mid = (height-22)//2
    for x,(lo,hi) in enumerate(bins):
        draw.line((x,mid-round(hi*mid/32768),x,mid-round(lo*mid/32768)),fill='#6ae1dc')
    actual = len(pcm)/32000
    draw.text((4,height-18),_timestamp(start),fill='white')
    draw.text((edge-4,height-18),_timestamp(start+actual),fill='white',anchor='rt')
    return canvas,dict(kind='waveform',start_seconds=start,decoded_seconds=actual,
                       peak_backend=backend,analysis='mono 16 kHz preview')

def preview(files, file_path, view='auto', max_edge=1280, crop=None, background='white',
            times_seconds=None, samples=None, start_seconds=None, duration_seconds=None):
    deadline = time.monotonic()+45
    path = files.resolve(file_path)
    location = files._image_location(file_path, path, initial=True)
    limit = min(MAX_OUTPUT_BYTES, files.settings.max_read_bytes)
    with files._open_regular(path) as source:
        info = os.fstat(source.fileno())

        def guard():
            if (files._image_location(file_path,path) != location or
                    _fingerprint(os.fstat(source.fileno())) != location[1]):
                raise RDCError('conflict','Media changed during inspection. Read it again.')

        guard()
        detected = identify_image(source.read(16))
        source.seek(0)
        if detected:
            _require(view != 'waveform' and all(x is None for x in
                     (times_seconds,samples,start_seconds,duration_seconds)),
                     'Time options require audio or video.')
            return read_image(source,path,info,detected,max_edge=max_edge,output_limit=limit,
                              guard=guard,crop=crop,background=background,info_only=view == 'info')
        _require(crop is None and background == 'white','Crop and background require a still image.')
        meta = _probe(source, deadline)
        guard()
        result = dict(file_path=str(path),size=info.st_size,modified_ns=info.st_mtime_ns,
                      **{k:v for k,v in meta.items() if k != '_batch'})
        if view == 'info':
            _require(all(x is None for x in (times_seconds,samples,start_seconds,duration_seconds)),
                     'Use info without frame or range options.')
            return dict(result,kind='stream_info')
        try:
            import PIL.Image
        except ImportError:
            raise RDCError('image_decoder_unavailable','Media previews require Pillow.') from None
        waveform = view == 'waveform' or meta['video_index'] is None
        total = meta['audio_seconds' if waveform else 'video_seconds'] or meta['duration_seconds']
        start = start_seconds or 0
        _require(math.isfinite(start) and start >= 0 and (total is None or start < total),
                 'Start must be within the stream.')
        span = duration_seconds if duration_seconds is not None else (total-start if total else None)
        if span is not None:
            _require(math.isfinite(span) and span > 0 and (total is None or start+span <= total+1e-6),
                     'Requested interval is outside the stream.')
        if waveform:
            _require(times_seconds is None and samples is None,'Use a time range for a waveform.')
            if duration_seconds is None:
                span=min(span or 120,120)
            image, extra = _waveform(source,meta,start,span,max_edge,deadline)
            result.update(extra)
        else:
            w,h=meta['source_width'],meta['source_height']
            _require(w and h and 0 < w*h <= 40_000_000,'Unsupported video dimensions.')
            if times_seconds is None:
                _require(span is not None,'Specify frame times for a stream with unknown duration.')
                count=samples or 6
                times=[start+span*(i+.5)/count for i in range(count)]
            else:
                _require(all(x is None for x in (samples,start_seconds,duration_seconds)),
                         'Choose exact times or an evenly sampled range.')
                times=times_seconds
            _require(1 <= len(times) <= 12 and all(math.isfinite(t) and t>=0 and
                     (total is None or t<total) for t in times),'Frame times must be within the video.')
            @contextmanager
            def reopen():
                guard()
                with files._open_regular(path) as second:
                    if _fingerprint(os.fstat(second.fileno())) != location[1]:
                        raise RDCError('conflict','Media changed during inspection. Read it again.')
                    guard()
                    yield second

            image,seeks=_sheet(source,meta,times,max_edge,deadline,reopen)
            result.update(kind='frame' if len(times)==1 else 'contact_sheet',
                          requested_seconds=times,seek_seconds=seeks,labels='decoder seek times')
        data,mime,size=_encode(image,limit)
        guard()
        return dict(result,preview=True,width=size[0],height=size[1],preview_bytes=len(data),
                    mime_type=mime,data=base64.b64encode(data).decode('ascii'))


def compare(files, file_paths, max_edge=1280):
    _require(2 <= len(file_paths) <= 9, 'Compare two to nine still images.')
    try:
        from PIL import Image
        from .media_grid import compose
    except ImportError:
        raise RDCError('image_decoder_unavailable', 'Comparison requires Pillow.') from None
    images, tiles = [], []
    for i, path in enumerate(file_paths, 1):
        item = files.read(path, mode='image', max_edge=min(800, max_edge))
        with Image.open(io.BytesIO(base64.b64decode(item['data'], validate=True))) as decoded:
            images.append(decoded.convert('RGB'))
        tiles.append(dict(index=i, file_path=item['file_path'], sha256=item['sha256'],
                          first_frame_only=item['first_frame_only']))
    sheet = compose(images, max_edge)
    data, mime, size = _encode(sheet, min(MAX_OUTPUT_BYTES, files.settings.max_read_bytes))
    return dict(kind='comparison', tiles=tiles, preview=True, width=size[0], height=size[1],
                preview_bytes=len(data), mime_type=mime, data=base64.b64encode(data).decode('ascii'))
