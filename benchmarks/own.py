#!/usr/bin/env python3
"""Compare engines on your own recordings.

python own.py FOLDER --lang en elevenlabs local:parakeet-v3 local:whisper-turbo

FOLDER holds pairs: one.wav (16-bit) and one.txt with exactly what you said. Every engine is
used through the installed `dictate`, with your settings. Recordings go to the cloud engines you name.
"""
import argparse, subprocess, sys, time
from pathlib import Path

from run import CHAR_LANGS, edit_distance, units


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("folder", type=Path)
    p.add_argument("engines", nargs="+", metavar="ENGINE[:MODEL]")
    p.add_argument("--lang", required=True, help="two-letter code of the language you spoke")
    p.add_argument("--show", action="store_true", help="also print what each engine understood")
    p.add_argument("--dictate", default="dictate", help="the program, if it is not on your PATH")
    a = p.parse_args()

    clips = [(w, w.with_suffix(".txt")) for w in sorted(a.folder.glob("*.wav"))]
    clips = [(w, units(t.read_text("utf-8"), a.lang)) for w, t in clips if t.exists()]
    clips = [(w, ref) for w, ref in clips if ref]
    if not clips:
        sys.exit(f"no pairs such as one.wav and one.txt in {a.folder}")
    total = sum(len(ref) for _, ref in clips)
    kind = "characters" if a.lang in CHAR_LANGS else "words"
    print(f"{len(clips)} recordings, {total} {kind}")

    for name in a.engines:
        engine, _, model = name.partition(":")
        options = ["--engine", engine] + (["--model", model] if model else [])
        wrong, began = 0, time.time()
        for wav, ref in clips:
            done = subprocess.run([a.dictate, "transcribe", str(wav), *options],
                                  capture_output=True, encoding="utf-8")
            if done.returncode:
                print(f"{name}: {wav.name}: {done.stderr.strip()}", file=sys.stderr)
                break
            wrong += edit_distance(ref, units(done.stdout, a.lang))
            if a.show:
                print(f"  {wav.name}: {done.stdout.strip()}")
        else:
            print(f"{name}: {100 * wrong / total:.1f}% wrong {kind}, "
                  f"{(time.time() - began) / len(clips):.1f} s per recording")


if __name__ == "__main__":
    main()
