#!/usr/bin/env python3
"""Preserve comments/formatting and verify all unrelated TOML values stay intact."""
import argparse
import copy
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
import tomllib

WIDGET = 'mouse_charge'
TYPE = 'local/mouse-charge:battery'
SECTIONS = ('start', 'end', 'center')
ARRAY_TOKEN = re.compile(r'''#[^\n]*|"(?:\\.|[^"\\])*"|'[^']*'|,|\]''')


def placement(config, name=None, section=None):
    bars = config.get('bar', {})
    if name is None:
        placed = [bar_name for bar_name, bar in bars.items()
                  if any(WIDGET in bar.get(key, []) for key in SECTIONS)]
        if placed:
            name = placed[0]
        elif 'default' in bars:
            name = 'default'
        elif len(bars) == 1:
            name = next(iter(bars))
        else:
            raise ValueError('Укажи панель через --bar ИМЯ')
    if name not in bars:
        raise ValueError(f'Панель {name} не найдена')
    bar = bars[name]
    for key in SECTIONS:
        if WIDGET in bar.get(key, []):
            return name, key
    if section is None:
        section = next((key for key in SECTIONS if key in bar), None)
    if section not in bar:
        raise ValueError(f'В bar.{name} не найден список виджетов. Проверь --section')
    return name, section


def edit_array(text, name, section, items, index):
    header = re.search(rf'(?m)^[ \t]*\[bar\.{re.escape(name)}\][ \t]*(?:#.*)?$', text)
    if not header:
        raise ValueError(f'Не удалось найти секцию [bar.{name}]')
    body = text[header.end():]
    key = re.search(rf'(?m)^[ \t]*{section}\s*=\s*\[', body)
    if not key:
        raise ValueError(f'Не удалось изменить bar.{name}.{section}')
    start = header.end() + key.end()
    strings = []
    commas = []
    for token in ARRAY_TOKEN.finditer(text, start):
        if token[0] == ']':
            break
        if token[0] == ',':
            commas.append(token.span())
        elif not token[0].startswith('#'):
            strings.append(token.span())
    if len(strings) != len(items) or not all(isinstance(item, str) for item in items):
        raise ValueError(f'Неожиданный формат bar.{name}.{section}')
    if index is None:
        spans = []
        for offset, item in enumerate(items):
            if item != WIDGET:
                continue
            left, right = strings[offset]
            if offset and items[offset - 1] != WIDGET and text[strings[offset - 1][1]:left] == ', ':
                left = strings[offset - 1][1]
            elif offset < len(commas):
                spans.append(commas[offset])
            spans.append((left, right))
        for left, right in sorted(spans, reverse=True):
            text = text[:left] + text[right:]
        return text
    if not items:
        return text[:start] + f'"{WIDGET}"' + text[start:]
    position = strings[index - 1][1]
    return text[:position] + f', "{WIDGET}"' + text[position:]


def patch(text, *, state=False, remove=False, target=None):
    original = tomllib.loads(text)
    expected = copy.deepcopy(original)
    bars = original.get('bar', {})
    if not remove and target is None and not state:
        target = placement(original)
    elif state and target is None:
        target = ('default', 'start')
    existing = original.get('widget', {}).get(WIDGET)
    if existing is not None and existing.get('type', TYPE if state else None) != TYPE:
        raise ValueError('Имя mouse_charge уже занято другим виджетом')
    for name, bar in bars.items():
        if not remove and any(WIDGET in bar.get(key, []) for key in SECTIONS):
            continue
        for section in SECTIONS:
            items = bar.get(section)
            if items is None or (not remove and (name, section) != target):
                continue
            if remove and WIDGET not in items:
                continue
            if remove:
                index = None
                updated = [item for item in items if item != WIDGET]
            else:
                updated = items.copy()
                index = items.index('group:g1') + 1 if 'group:g1' in items else len(items)
                updated.insert(index, WIDGET)
            text = edit_array(text, name, section, items, index)
            expected['bar'][name][section] = updated
    if not state:
        if remove and existing is not None:
            pattern = (r'(?m)(?:\n\n)?^[ \t]*\[widget\.mouse_charge\][^\n]*\n'
                       r'[ \t]*type[ \t]*=[^\n]*(?:\n|\Z)')
            text, count = re.subn(pattern, '', text)
            if count != 1:
                raise ValueError('Не удалось удалить секцию виджета')
            del expected['widget'][WIDGET]
            if not expected['widget'] and 'widget' not in tomllib.loads(text):
                del expected['widget']
        elif not remove and existing is None:
            text += f'\n\n[widget.mouse_charge]\ntype = "{TYPE}"\n'
            expected.setdefault('widget', {})[WIDGET] = {'type': TYPE}
    if tomllib.loads(text) != expected:
        raise ValueError('Проверка сохранности остальных настроек не пройдена')
    return text


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('--apply', action='store_true')
    parser.add_argument('--remove', action='store_true')
    parser.add_argument('--bar')
    parser.add_argument('--section', choices=SECTIONS)
    parser.add_argument('--output-dir', type=Path, default=Path('target/noctalia-preview'))
    args = parser.parse_args()
    config_dir = Path(os.environ.get('NOCTALIA_CONFIG_HOME') or Path(os.environ.get('XDG_CONFIG_HOME', Path.home()/'.config'))/'noctalia')
    state_dir = Path(os.environ.get('NOCTALIA_STATE_HOME') or Path(os.environ.get('XDG_STATE_HOME', Path.home()/'.local/state'))/'noctalia')
    paths = [(config_dir/'config.toml', False), (state_dir/'settings.toml', True)]
    args.output_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
    changes = []
    target = None
    for path, is_state in paths:
        if is_state and not path.exists():
            continue
        if args.apply and path.is_symlink():
            raise ValueError(f'{path} — символическая ссылка. Внеси изменения вручную')
        text = path.read_text(encoding='utf-8')
        if not is_state and not args.remove:
            target = placement(tomllib.loads(text), args.bar, args.section)
        modified = patch(text, state=is_state, remove=args.remove, target=target)
        preview = args.output_dir/('settings.toml' if is_state else 'config.toml')
        if preview.is_symlink() or (preview.exists() and preview.samefile(path)):
            raise ValueError(f'Небезопасный путь предпросмотра: {preview}')
        write_atomic(preview, modified, 0o600)
        if text != modified:
            subprocess.run(['noctalia', 'config', 'validate', str(preview)], check=True)
            changes.append((path, text, modified))
    if not args.apply:
        print(f'Предпросмотр: {args.output_dir.resolve()}')
        return
    # Validate everything before changing any config. Backups remain beside files.
    for path, old, _ in changes:
        if path.is_symlink() or path.read_text(encoding='utf-8') != old:
            raise RuntimeError(f'{path} изменён во время установки; повтори запуск')
    for path, _, new in changes:
        backup = path.with_name(path.name + '.mouse-charge-' + str(time.time_ns()) + '.bak')
        shutil.copy2(path, backup)
        write_atomic(path, new, path.stat().st_mode & 0o777)
        print(f'Изменён {path}; резервная копия: {backup}')


def write_atomic(path, text, mode):
    fd, temporary = tempfile.mkstemp(prefix='.mouse-charge-', dir=path.parent)
    try:
        with os.fdopen(fd, 'w', encoding='utf-8') as stream:
            stream.write(text)
        os.chmod(temporary, mode)
        os.replace(temporary, path)
    finally:
        Path(temporary).unlink(missing_ok=True)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
        raise SystemExit(str(error)) from None
