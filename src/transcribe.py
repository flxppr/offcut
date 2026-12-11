"""Auto captions for Offcut.

Reads raw 16 kHz mono float32 audio from the file named as the first argument
and writes an SRT to stdout. The model name is the optional second argument.
Offcut decodes the audio with ffmpeg and runs this; it needs faster-whisper.
"""
import sys

try:
    import numpy as np
    from faster_whisper import WhisperModel
except Exception:
    sys.stderr.write("NO_WHISPER: Auto captions needs Python with faster-whisper (pip install faster-whisper).\n")
    sys.exit(2)

path = sys.argv[1]
model = sys.argv[2] if len(sys.argv) > 2 else "base"

audio = np.fromfile(path, dtype=np.float32)
m = WhisperModel(model, device="cpu", compute_type="int8")
segments, _ = m.transcribe(audio, word_timestamps=True)
words = [w for s in segments for w in (s.words or [])]


def ts(t):
    ms = int(round(t * 1000))
    return f"{ms // 3600000:02}:{ms // 60000 % 60:02}:{ms // 1000 % 60:02},{ms % 1000:03}"


# Group words into caption-sized lines: break on a sentence end, ~42 characters, or ~3 seconds.
lines = []
cur = []
start = None
for w in words:
    if start is None:
        start = w.start
    cur.append(w.word)
    line = "".join(cur).strip()
    ends_sentence = w.word.strip()[-1:] in ".?!"
    if len(line) >= 42 or ends_sentence or (w.end - start) >= 3.0:
        lines.append((start, w.end, line))
        cur = []
        start = None
if cur and start is not None:
    lines.append((start, words[-1].end, "".join(cur).strip()))

out = []
n = 0
for a, z, text in lines:
    if text:
        n += 1
        out.append(f"{n}\n{ts(a)} --> {ts(z)}\n{text}\n")
sys.stdout.write("\n".join(out))
