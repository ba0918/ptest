"""Sample summed RSS (shared pages count repeatedly), excluding Node and PHP."""
import json
from pathlib import Path
import sys

marker = b'PTEST_BENCH=' + sys.argv[1].encode()
children = {}
node = int(sys.argv[2])
roots = {node}
for proc in Path('/proc').glob('[0-9]*'):
    try:
        status = dict(line.split(':', 1) for line in (proc/'status').read_text().splitlines())
        pid = int(proc.name)
        children.setdefault(int(status['PPid']), []).append((pid, status))
        if 'agent-browser' in status['Name'] and any(
                x.startswith(marker) for x in (proc/'environ').read_bytes().split(b'\0')):
            roots.add(pid)
    except OSError:
        continue

def descendants(pid):
    for child, status in children.get(pid, []):
        if pid != node or status['Name'].strip().startswith(('chrome', 'lightpanda', 'obscura')):
            yield int(status.get('VmRSS', '0').split()[0])
            yield from descendants(child)

sizes = [size for root in roots for size in descendants(root)]
print(json.dumps(dict(browserRssMiB=round(sum(sizes)/1024, 1), processes=len(sizes))))
