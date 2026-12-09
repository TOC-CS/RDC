"""Compare the real adapter's W3C output against an independent Rust clock."""
import itertools
import json
from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from rdc.mobile import _gesture_actions


def main(binary):
    count = 0
    tokens = {'pointerMove':'m', 'pointerDown':'d', 'pointerUp':'u', 'pause':'p'}
    for legs, first, second in itertools.product((1,2,8),(0,1,150,2000),(None,0,1,150,2000)):
        holds = [first] if second is None else [first,second]
        paths = [dict(start_x=x,start_y=30,end_x=x+5,end_y=40,hold_ms=hold,
                      via=[dict(x=x+1,y=35)]*(legs-1)) for x,hold in zip((20,65),holds)]
        actions = _gesture_actions(paths,'fixture',dict(x=0,y=0,width=100,height=80),200,0)
        wire = [','.join(tokens[e['type']]+str(e.get('duration','')) for e in a['actions']) for a in actions]
        times = json.loads(subprocess.check_output([binary,*wire],text=True,timeout=5))
        expected = [50+legs*200+holds[int(a['id'].split('-')[-1])-1] for a in actions]
        if times != expected or len(times) != len(holds):
            raise ValueError((legs,holds,times,expected))
        count += 1
    print(f'{count} adapter schedules verified')


if __name__ == '__main__':
    main(sys.argv[1])
