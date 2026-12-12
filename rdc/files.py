from contextlib import contextmanager
import base64
import codecs
import hashlib
import os
from pathlib import Path
import stat
import tempfile

from .errors import RDCError
from .search_backend import matching_lines


# Maximum directory entries charged to one search. One further entry may be observed only to prove truncation.
MAX_SEARCH_ENTRIES = 10000


def sha256(data):
    return hashlib.sha256(data).hexdigest()


class Files:
    def __init__(self, settings):
        self.settings = settings

    def resolve(self, value, directory=False):
        path = Path(value).expanduser()
        if not path.is_absolute():
            path = self.settings.roots[0] / path
        path = Path(os.path.abspath(path))
        resolved = path.resolve()
        private = self.settings.state_dir.resolve()
        if resolved == private or private in resolved.parents:
            raise RDCError('path_denied', 'RDC private state is not available through file or working-directory tools.')
        if self.settings.access_mode == 'workspace':
            root = next((root for root in self.settings.roots if resolved == root or root in resolved.parents),None)
            if root is None:
                raise RDCError('path_denied', 'Path is outside the configured working roots.')
            # The full resolution already established membership. For a
            # canonical path, compare each component directly with the root.
            # Retain the explicit link checks and the OS alias fallback.
            canonical = path == resolved
            for part in (path, *path.parents):
                # An OS alias above an explicitly granted root (macOS /var)
                # is legitimate. Check symlinks inside the granted tree only.
                if (part if canonical else part.resolve()) == root:
                    break
                if part.is_symlink():
                    raise RDCError('path_denied', 'Symbolic links are not followed in workspace mode.')
        if directory and not resolved.is_dir():
            raise RDCError('not_directory', 'Working directory does not exist or is not a directory.')
        return resolved

    def _read_bytes(self, path, limit=None):
        with self._open_regular(path) as source:
            return source.read((limit if limit is not None else self.settings.max_read_bytes) + 1)

    @staticmethod
    @contextmanager
    def _open_regular(path):
        # O_NONBLOCK prevents FIFO open from hanging before the regular-file
        # check. Verify the opened descriptor, not an earlier raceable stat.
        descriptor = os.open(path,os.O_RDONLY | getattr(os,'O_NONBLOCK',0) | getattr(os,'O_NOFOLLOW',0) | getattr(os,'O_BINARY',0))
        with os.fdopen(descriptor,'rb') as source:
            if not stat.S_ISREG(os.fstat(source.fileno()).st_mode):
                raise RDCError('not_regular_file','Only regular files can be read.')
            yield source

    def _image_location(self, file_path, path, *, initial=False):
        """Recheck the granted path and the identity of every resolved parent."""
        from .file_images import _fingerprint
        try:
            if self.resolve(file_path) != path:
                raise RDCError('conflict', 'Image location changed during inspection. Read it again.')
            parents = []
            for parent in path.parents:
                info = parent.stat(follow_symlinks=False)
                if not stat.S_ISDIR(info.st_mode):
                    raise RDCError('conflict', 'Image location changed during inspection. Read it again.')
                parents.append((info.st_dev, info.st_ino))
            return tuple(parents), _fingerprint(path.stat(follow_symlinks=False))
        except OSError:
            if initial:
                raise
            raise RDCError('conflict', 'Image location changed during inspection. Read it again.') from None

    def read(self, file_path, offset=0, limit=None, mode='auto', max_edge=1280, expected_sha256=None):
        from .file_images import _fingerprint, identify_image, read_image
        if mode not in ('auto','text','image','bytes'):
            raise RDCError('invalid_arguments', 'Read mode must be auto, text, image or bytes.')
        if type(max_edge) is not int or not 320 <= max_edge <= 1600:
            raise RDCError('invalid_arguments', 'Image max_edge must be between 320 and 1600.')
        if mode=='image' and (offset or limit is not None):
            raise RDCError('invalid_arguments', 'Images must be read without byte pagination.')
        if expected_sha256 is not None and mode != 'bytes':
            raise RDCError('invalid_arguments', 'Use bytes mode for version-checked pages.')
        path = self.resolve(file_path)
        location = self._image_location(file_path, path, initial=True) if mode in ('auto','image') else None
        with self._open_regular(path) as source:
            info = os.fstat(source.fileno())
            def image_guard():
                if (self._image_location(file_path, path) != location
                        or _fingerprint(info) != location[1]
                        or _fingerprint(os.fstat(source.fileno())) != _fingerprint(info)):
                    raise RDCError('conflict', 'Image location changed during inspection. Read it again.')
            if location is not None:
                image_guard()
            detected = None if mode in ('text','bytes') else identify_image(source.read(16))
            source.seek(0)
            if mode=='image' or detected is not None:
                if offset or limit is not None:
                    raise RDCError('image_read_required', 'Read this image individually without byte pagination.')
                return read_image(source, path, info, detected, max_edge=max_edge,
                                  output_limit=self.settings.max_read_bytes, guard=image_guard)
            limit = min(limit or self.settings.max_read_bytes, self.settings.max_read_bytes)
            if mode == 'bytes':
                limit = min(limit, 262144)
                if offset > info.st_size:
                    raise RDCError('invalid_arguments', 'Offset exceeds the file size.')
            # Hash the same bytes that supply the page. Ordinary small reads
            # need one bounded buffer. Larger files stream without a second seek.
            if info.st_size <= limit:
                raw = source.read(info.st_size + 1)
                if len(raw) != info.st_size:
                    raise RDCError('conflict', 'File size changed while reading.')
                digest = sha256(raw)
                data = raw[offset:offset + limit]
            else:
                hasher = hashlib.sha256()
                page = bytearray()
                pos = 0
                while pos < info.st_size:
                    chunk = source.read(min(262144, info.st_size - pos))
                    if not chunk:
                        raise RDCError('conflict', 'File shortened while reading.')
                    hasher.update(chunk)
                    start = max(offset - pos, 0)
                    end = min(offset + limit - pos, len(chunk))
                    if start < end:
                        page.extend(chunk[start:end])
                    pos += len(chunk)
                digest = hasher.hexdigest()
                data = bytes(page)
            try:
                stable = (_fingerprint(info) == _fingerprint(os.fstat(source.fileno()))
                          == _fingerprint(path.stat(follow_symlinks=False))
                          and self.resolve(file_path) == path)
            except OSError:
                stable = False
            if not stable or (expected_sha256 is not None and digest != expected_sha256):
                raise RDCError('conflict', 'File version changed. Restart from its first page.')
        result = {'file_path':str(path), 'sha256':digest, 'offset':offset,
                  'next_offset':offset+len(data), 'size':info.st_size,
                  'truncated':offset+len(data)<info.st_size, 'offset_unit':'bytes'}
        if mode == 'bytes':
            return {**result, 'encoding':'base64', 'data_base64':base64.b64encode(data).decode('ascii')}
        # Leave an incomplete trailing code point for the next byte offset.
        # At EOF, retain replacement decoding for genuinely malformed input.
        text, consumed = codecs.utf_8_decode(data, 'replace', not result['truncated'])
        if data and not consumed:
            raise RDCError('invalid_arguments',
                           'The page cannot fit the next UTF-8 character. Use a limit of at least 4 bytes or mode=bytes.')
        return {**result, 'next_offset':offset+consumed, 'encoding':'utf-8', 'text':text}

    def list(self, path='.', limit=200):
        directory = self.resolve(path, directory=True)
        entries = []
        truncated = False
        # One canonical private-state snapshot per directory enumeration.
        # Continue resolving each entry, including symlink aliases, before
        # exposing metadata. Reject a changed exclusion at result collection.
        private = self.settings.state_dir.resolve()
        with os.scandir(directory) as iterator:
            for entry in iterator:
                if Path(entry.path).resolve() == private:
                    continue
                if len(entries) == limit:
                    truncated = True
                    break
                entries.append({'name':entry.name, 'type':'symlink' if entry.is_symlink() else
                                'directory' if entry.is_dir(follow_symlinks=False) else 'file',
                                'size':entry.stat(follow_symlinks=False).st_size})
        if self.settings.state_dir.resolve() != private:
            raise RDCError('conflict', 'Private-state location changed during listing. Read it again.')
        return {'path':str(directory), 'entries':sorted(entries,key=lambda x:x['name']), 'truncated':truncated}

    @contextmanager
    def lock(self, path):
        directory = self.settings.state_dir / 'locks'
        directory.mkdir(exist_ok=True, mode=0o700)
        lockpath = directory / (sha256(str(path).encode()) + '.lock')
        with open(lockpath, 'a+b') as guard:
            if os.name == 'nt':
                import msvcrt
                if guard.tell() == 0:
                    guard.write(b'\0')
                    guard.flush()
                guard.seek(0)
                msvcrt.locking(guard.fileno(), msvcrt.LK_LOCK, 1)
            else:
                import fcntl
                fcntl.flock(guard, fcntl.LOCK_EX)
            try:
                yield
            finally:
                if os.name == 'nt':
                    guard.seek(0)
                    msvcrt.locking(guard.fileno(), msvcrt.LK_UNLCK, 1)
                else:
                    fcntl.flock(guard, fcntl.LOCK_UN)

    def _current(self, path):
        if not path.exists():
            return None, None
        data = self._read_bytes(path)
        if len(data) > self.settings.max_read_bytes:
            raise RDCError('file_too_large', 'Use a background job for files larger than the configured edit limit.')
        return data, sha256(data)

    @staticmethod
    def _check_precondition(actual, expected):
        if actual != expected:
            raise RDCError('conflict', 'The file differs from the expected version. Read it again before editing.',
                           {'actual_sha256':actual})

    def write(self, file_path, content, expected_sha256=None):
        path = self.resolve(file_path)
        data = content.encode('utf-8')
        if len(data) > self.settings.max_read_bytes:
            raise RDCError('input_too_large', 'Content exceeds the configured write limit.')
        with self.lock(path):
            _, actual = self._current(path)
            self._check_precondition(actual, expected_sha256)
            return self._replace(path, data)

    def _replace(self, path, data):
        fd, temporary = tempfile.mkstemp(prefix='.rdc-write-', dir=path.parent)
        try:
            mode = stat.S_IMODE(path.stat().st_mode) if path.exists() else 0o600
            with os.fdopen(fd, 'wb') as output:
                output.write(data)
                output.flush()
                os.fsync(output.fileno())
            os.chmod(temporary, mode)
            os.replace(temporary, path)
        finally:
            if os.path.exists(temporary):
                os.unlink(temporary)
        return {'file_path':str(path), 'bytes_written':len(data), 'sha256':sha256(data)}

    def edit(self, file_path, old_text, new_text, expected_sha256,
             expected_count=1, scoped_root=None):
        path = self.resolve(file_path)
        if scoped_root is not None:
            root = self.resolve(scoped_root, directory=True)
            # Check the actual resolved target inside the edit operation.
            # A source path may have turned into a symlink after an earlier
            # multi-edit admission check; never edit its external destination.
            if path == root or root not in path.parents:
                raise RDCError('path_denied',
                    'A coding edit must stay beneath its selected project.')
        with self.lock(path):
            data, actual = self._current(path)
            self._check_precondition(actual, expected_sha256)
            if data is None:
                raise RDCError('not_found', 'File does not exist.')
            try:
                text = data.decode('utf-8')
            except UnicodeDecodeError as exc:
                raise RDCError('invalid_encoding', 'Exact edits require UTF-8 text.') from exc
            count = text.count(old_text)
            if count != expected_count:
                raise RDCError('match_count', 'The exact text occurrence count differs from expected_count.', {'actual_count':count})
            output = text.replace(old_text, new_text).encode('utf-8')
            if len(output) > self.settings.max_read_bytes:
                raise RDCError('input_too_large', 'Edited content exceeds the configured write limit.')
            return {**self._replace(path, output), 'replacements':count}

    def search(self, path, query, limit=100, max_files=1000, exclude_dirs=()):
        # Only the coding-context tool opts into source-only pruning.
        # Generic file search retains its original all-directory behavior.
        directory = self.resolve(path, directory=True)
        matches = []
        scanned = 0
        skipped = 0
        budget = MAX_SEARCH_ENTRIES
        entries_seen = 0
        discovery_truncated = False
        pending = [directory]

        while pending:
            current = pending.pop()
            dir_names = []
            file_names = []
            discard = False
            lookahead = False

            try:
                if current != directory and current.is_symlink():
                    continue
                # A queued directory may become private after its parent scan.
                private = self.settings.state_dir.resolve()
                resolved_current = current.resolve()
                if resolved_current == private or private in resolved_current.parents:
                    continue
                scan = os.scandir(current)
            except OSError:
                continue

            with scan as entries:
                while True:
                    at_budget = entries_seen >= budget
                    try:
                        entry = next(entries)
                    except StopIteration:
                        break
                    except OSError:
                        discard = True
                        break

                    if at_budget:
                        # This single untouched entry proves truncation.
                        discovery_truncated = True
                        lookahead = True
                        break

                    entries_seen += 1
                    name = entry.name
                    try:
                        is_dir = entry.is_dir()
                    except OSError:
                        is_dir = False

                    if not is_dir:
                        file_names.append(name)
                        continue
                    if name in exclude_dirs:
                        continue
                    candidate = current / name
                    if candidate.is_symlink():
                        continue
                    if candidate.resolve() == self.settings.state_dir.resolve():
                        continue
                    dir_names.append(name)

            if discard:
                continue

            dir_names.sort()
            file_names.sort()
            for name in file_names:
                candidate = current / name
                if candidate.is_symlink():
                    continue
                if scanned >= max_files:
                    return {'matches': matches, 'truncated': True,
                            'files_scanned': scanned, 'files_skipped': skipped}
                scanned += 1
                try:
                    # Directory entries can be replaced with symlinks after
                    # enumeration. Keep each actual opened file inside the
                    # selected search subtree, even in full-host mode.
                    resolved = self.resolve(str(candidate))
                    if resolved != directory and directory not in resolved.parents:
                        skipped += 1
                        continue
                    data = self._read_bytes(resolved)
                    if len(data) > self.settings.max_read_bytes or b'\0' in data:
                        skipped += 1
                        continue
                    remaining = limit - len(matches) + 1 if type(limit) is int and limit >= 0 else len(data)
                    for line_number, preview in matching_lines(data, query, remaining):
                        if len(matches) == limit:
                            return {'matches': matches, 'truncated': True,
                                    'files_scanned': scanned, 'files_skipped': skipped}
                        matches.append({'file_path': str(candidate), 'line': line_number, 'text': preview})
                except (OSError, UnicodeDecodeError, RDCError):
                    skipped += 1

            if lookahead:
                break
            for name in reversed(dir_names):
                pending.append(current / name)

        return {'matches': matches, 'truncated': discovery_truncated,
                'files_scanned': scanned, 'files_skipped': skipped}
