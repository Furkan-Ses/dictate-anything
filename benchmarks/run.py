#!/usr/bin/env python3
"""Offline speech recognition benchmark on the FLEURS test split.

pip install sherpa-onnx==2.0.4 numpy
python run.py --work /path/with/20GB/free           # accuracy, then speed
python run.py --work DIR --report                   # print the tables from DIR/results.json only
See README.md for the method and its limits.
"""
import argparse, hashlib, io, json, multiprocessing as mp, os, platform, struct, subprocess, sys
import tarfile, time, unicodedata, urllib.request, zipfile
from concurrent.futures import ProcessPoolExecutor, ThreadPoolExecutor, as_completed
from pathlib import Path

import numpy as np

FLEURS_REV = "70bb2e84b976b7e960aa89f1c648e09c59f894dd"
FLEURS = f"https://huggingface.co/datasets/google/fleurs/resolve/{FLEURS_REV}/data"
RELEASE = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models"

CONFIGS = {"en": "en_us", "tr": "tr_tr", "de": "de_de", "es": "es_419", "fr": "fr_fr", "it": "it_it",
           "pt": "pt_br", "pl": "pl_pl", "ru": "ru_ru", "uk": "uk_ua", "zh": "cmn_hans_cn",
           "ja": "ja_jp", "ko": "ko_kr", "hi": "hi_in", "ar": "ar_eg"}
ALL = list(CONFIGS)
CHAR_LANGS = {"zh", "ja", "ko"}  # scored by characters, the rest by words
FIRST_LANGS = ["en", "tr", "de", "es", "fr", "zh"]
MAX_SECONDS = 30.0  # Whisper takes at most 30 s of audio at once
THREADS = 4
UNIHAN = "https://www.unicode.org/Public/16.0.0/ucd/Unihan.zip"
SIMPLIFY = {}  # Traditional to Simplified Chinese characters, filled by load_simplify()

# name: (archive, kind, languages)
MODELS = {
    "parakeet-tdt-0.6b-v3": ("sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8", "parakeet",
                             ["en", "de", "es", "fr", "it", "pt", "pl", "ru", "uk"]),
    "whisper-turbo": ("sherpa-onnx-whisper-turbo", "whisper", ALL),
    "whisper-small": ("sherpa-onnx-whisper-small", "whisper", ALL),
    # Not the 2025-09-09 archive: on English it returned garbled upper-case text (30% word errors).
    "sensevoice": ("sherpa-onnx-sense-voice-zh-en-ja-ko-yue-int8-2024-07-17", "sensevoice",
                   ["en", "zh", "ja", "ko"]),
    "whisper-base": ("sherpa-onnx-whisper-base", "whisper", ALL),
    "nemotron-3.5-560ms": ("sherpa-onnx-nemotron-3.5-asr-streaming-0.6b-560ms-int8-2026-06-11",
                           "nemotron", ALL),
    "canary-180m-flash": ("sherpa-onnx-nemo-canary-180m-flash-en-es-de-fr-int8", "canary",
                          ["en", "de", "es", "fr"]),
    "qwen3-asr-0.6b": ("sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25", "qwen3",
                       [l for l in ALL if l != "uk"]),  # Ukrainian is not on the model card
}


# ---- scoring ----------------------------------------------------------------

def load_simplify(work):
    """Whisper often writes Traditional characters; FLEURS zh references are Simplified."""
    table = work / "simplify.json"
    if not table.exists():
        with fetch(UNIHAN) as r:
            data = zipfile.ZipFile(io.BytesIO(r.read())).read("Unihan_Variants.txt").decode()
        pairs = {}
        for line in data.splitlines():
            f = line.split("\t")
            if len(f) == 3 and f[1] == "kSimplifiedVariant":
                new = [chr(int(u[2:], 16)) for u in f[2].split()]
                old = chr(int(f[0][2:], 16))
                if old not in new:  # characters that also exist in Simplified text stay
                    pairs[old] = new[0]
        table.write_text(json.dumps(pairs, ensure_ascii=False))
    SIMPLIFY.update(str.maketrans(json.loads(table.read_text())))


def normalise(text, lang):
    text = unicodedata.normalize("NFKC", text)
    if lang == "tr":
        text = text.replace("I", "ı")
    text = text.replace("İ", "i").lower()
    if lang == "zh":
        text = text.translate(SIMPLIFY)
    out = []
    for c in text:
        if c in "'’ʼ":
            continue
        out.append(" " if unicodedata.category(c).startswith("P") else c)
    return " ".join("".join(out).split())


def units(text, lang):
    text = normalise(text, lang)
    return list(text.replace(" ", "")) if lang in CHAR_LANGS else text.split()


def edit_distance(ref, hyp):
    row = list(range(len(hyp) + 1))
    for i, r in enumerate(ref, 1):
        diag, row[0] = row[0], i
        for j, h in enumerate(hyp, 1):
            diag, row[j] = row[j], min(row[j] + 1, row[j - 1] + 1, diag + (r != h))
    return row[-1]


def self_check():
    assert edit_distance("a b c".split(), "a x c d".split()) == 2
    assert edit_distance([], ["a"]) == 1 and edit_distance(["a"], []) == 1
    assert edit_distance("kitten", "sitting") == 3
    assert normalise("IŞIK, İzmir'de!", "tr") == "ışık izmirde"
    assert normalise("It's  ＯＫ.", "en") == "its ok"
    assert units("你 好。", "zh") == ["你", "好"]
    assert units("這並", "zh") == ["这", "并"]


def interval(errors, lengths, other=None, rounds=2000):
    """95% bootstrap interval of the error rate, or of its paired difference to `other`."""
    e, n = np.array(errors, float), np.array(lengths, float)
    pick = np.random.default_rng(1).integers(0, len(e), (rounds, len(e)))
    rates = e[pick].sum(1) / n[pick].sum(1)
    if other is not None:
        rates = rates - np.array(other, float)[pick].sum(1) / n[pick].sum(1)
    return [float(x) for x in np.percentile(rates, [2.5, 97.5])]


# ---- downloads ----------------------------------------------------------------

def fetch(url):
    return urllib.request.urlopen(urllib.request.Request(url, headers={"User-Agent": "asr-bench"}), timeout=120)


def get_model(work, name):
    archive = MODELS[name][0]
    target = work / "models" / archive
    mark = work / "models" / (archive + ".sha256")
    if not mark.exists():
        target.parent.mkdir(parents=True, exist_ok=True)
        tmp = target.parent / (archive + ".tar.bz2")
        digest = hashlib.sha256()
        with fetch(f"{RELEASE}/{archive}.tar.bz2") as r, open(tmp, "wb") as f:
            while chunk := r.read(1 << 20):
                digest.update(chunk)
                f.write(chunk)
        with tarfile.open(tmp, "r:bz2") as t:
            t.extractall(target.parent, **({"filter": "data"} if hasattr(tarfile, "data_filter") else {}))
        tmp.unlink()
        mark.write_text(digest.hexdigest())
    return mark.read_text()


def read_wav(data):
    """Mono float32 samples and sample rate from a PCM16 or float WAV file."""
    assert data[:4] == b"RIFF" and data[8:12] == b"WAVE", "not a WAV file"
    pos, fmt = 12, None
    while pos + 8 <= len(data):
        tag, size = data[pos:pos + 4], struct.unpack("<I", data[pos + 4:pos + 8])[0]
        body = data[pos + 8:pos + 8 + size]
        if tag == b"fmt ":
            fmt = struct.unpack("<HHIIHH", body[:16])
        elif tag == b"data":
            code, channels, rate, _, _, bits = fmt
            if bits == 16:
                x = np.frombuffer(body, "<i2").astype(np.float32) / 32768
            else:
                assert code in (3, 0xFFFE) and bits in (32, 64), f"unsupported WAV {code}/{bits}"
                x = np.frombuffer(body, f"<f{bits // 8}").astype(np.float32)
            return x.reshape(-1, channels)[:, 0], rate
        pos += 8 + size + (size & 1)
    raise ValueError("WAV file without data")


def get_audio(work, lang, count):
    """The first `count` test utterances of at most MAX_SECONDS, in archive order.

    The archive is streamed and dropped as soon as enough files have arrived.
    """
    folder = work / "audio" / lang
    index = folder / "index.json"
    if index.exists():
        items = json.loads(index.read_text())
        if len(items) >= count:
            return items[:count]
    folder.mkdir(parents=True, exist_ok=True)
    with fetch(f"{FLEURS}/{CONFIGS[lang]}/test.tsv") as r:
        rows = r.read().decode("utf-8").split("\n")
    refs = {c[1]: c[2] for c in (row.split("\t") for row in rows) if len(c) > 2}
    items = []
    with fetch(f"{FLEURS}/{CONFIGS[lang]}/audio/test.tar.gz") as r, tarfile.open(fileobj=r, mode="r|gz") as tar:
        for member in tar:
            name = os.path.basename(member.name)
            if not member.isfile() or name not in refs:
                continue
            data = tar.extractfile(member).read()
            x, rate = read_wav(data)
            seconds = len(x) / rate
            if seconds > MAX_SECONDS:
                continue
            (folder / name).write_bytes(data)
            items.append({"file": name, "ref": refs[name], "seconds": seconds})
            if len(items) == count:
                break
    index.write_text(json.dumps(items, ensure_ascii=False))
    return items


# ---- recognition --------------------------------------------------------------

def load(work, name, lang, threads=THREADS):
    """A function that turns (samples, rate) into text."""
    import sherpa_onnx as so

    archive, kind, _ = MODELS[name]
    d = work / "models" / archive

    def find(pattern):
        hits = sorted(d.rglob(pattern))
        assert hits, f"{pattern} not found in {d}"
        return str(hits[0])

    if kind == "whisper":
        r = so.OfflineRecognizer.from_whisper(
            encoder=find("*-encoder.int8.onnx"), decoder=find("*-decoder.int8.onnx"),
            tokens=find("*-tokens.txt"), language=lang, task="transcribe", num_threads=threads)
    elif kind == "parakeet":
        r = so.OfflineRecognizer.from_transducer(
            encoder=find("encoder.int8.onnx"), decoder=find("decoder.int8.onnx"),
            joiner=find("joiner.int8.onnx"), tokens=find("tokens.txt"),
            model_type="nemo_transducer", feature_dim=128, num_threads=threads)
    elif kind == "sensevoice":
        r = so.OfflineRecognizer.from_sense_voice(
            model=find("model.int8.onnx"), tokens=find("tokens.txt"), language=lang,
            use_itn=True, num_threads=threads)
    elif kind == "canary":
        r = so.OfflineRecognizer.from_nemo_canary(
            encoder=find("encoder.int8.onnx"), decoder=find("decoder.int8.onnx"),
            tokens=find("tokens.txt"), src_lang=lang, tgt_lang=lang, num_threads=threads)
    elif kind == "qwen3":
        r = so.OfflineRecognizer.from_qwen3_asr(
            conv_frontend=find("conv_frontend.onnx"), encoder=find("encoder.int8.onnx"),
            decoder=find("decoder.int8.onnx"), tokenizer=os.path.dirname(find("vocab.json")),
            num_threads=threads, max_total_len=1024, max_new_tokens=512)
    else:  # nemotron: a streaming model, the language is a per-stream option
        online = so.OnlineRecognizer.from_transducer(
            encoder=find("encoder*.onnx"), decoder=find("decoder*.onnx"), joiner=find("joiner*.onnx"),
            tokens=find("tokens.txt"), feature_dim=128, num_threads=threads)

        def run_online(x, rate):
            s = online.create_stream()
            s.set_option("language", lang)
            s.accept_waveform(rate, x)
            s.accept_waveform(rate, np.zeros(int(rate * 1.5), np.float32))  # flush the last chunk
            s.input_finished()
            while online.is_ready(s):
                online.decode_stream(s)
            return online.get_result(s)

        return run_online

    def run_offline(x, rate):
        s = r.create_stream()
        # Whisper only: the defaults cut off the end of fast speech. dictate sets the same.
        s.set_option("max_tokens_per_second", "20")
        s.set_option("max_context_tokens", "-1")
        s.accept_waveform(rate, x)
        r.decode_stream(s)
        return s.result.text

    return run_offline


def transcribe(work, name, lang, first, last, deadline, threads):
    if time.time() > deadline:
        return None
    load_simplify(work)
    items = json.loads((work / "audio" / lang / "index.json").read_text())[first:last]
    model = load(work, name, lang, threads)
    rows = []
    for item in items:
        if time.time() > deadline + 120:
            return None
        x, rate = read_wav((work / "audio" / lang / item["file"]).read_bytes())
        hyp = model(x, rate)
        ref = units(item["ref"], lang)
        rows.append({"file": item["file"], "ref": item["ref"], "hyp": hyp,
                     "errors": edit_distance(ref, units(hyp, lang)), "length": len(ref),
                     "seconds": item["seconds"]})
    return rows


# ---- speed ----------------------------------------------------------------

def measure_speed(work, name, count):
    """Runs in its own process so that peak memory belongs to one model."""
    import resource

    model = load(work, name, "en")
    items = json.loads((work / "audio" / "en" / "index.json").read_text())[:count]
    waves = [read_wav((work / "audio" / "en" / i["file"]).read_bytes()) for i in items]
    model(*waves[0])  # warm-up, not timed
    start = time.perf_counter()
    for wave in waves:
        model(*wave)
    took = time.perf_counter() - start
    unit = 1 if sys.platform == "darwin" else 1024  # ru_maxrss: bytes on macOS, KiB on Linux
    print(json.dumps({"x_realtime": sum(i["seconds"] for i in items) / took,
                      "peak_memory_mb": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss * unit / 1e6}))


def busy_cpus(seconds=3):
    """CPUs' worth of work going on right now (Linux only), to show the speed step was quiet."""
    def read():
        f = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
        return sum(f) - f[3] - f[4], sum(f)
    try:
        b0, t0 = read()
        time.sleep(seconds)
        b1, t1 = read()
    except OSError:
        return None
    return round((b1 - b0) / (t1 - t0) * os.cpu_count(), 2)


def cpu_name():
    try:
        for line in open("/proc/cpuinfo"):
            if line.startswith("model name"):
                return line.split(":", 1)[1].strip()
    except OSError:
        pass
    return platform.processor() or platform.machine()


# ---- report ----------------------------------------------------------------

def report(results):
    acc, speed = results["accuracy"], results.get("speed", {})
    print("| Model | x real time | Peak memory (MB) |\n|---|---|---|")
    for m, s in speed.items():
        print(f"| {m} | {s['x_realtime']:.1f} | {s['peak_memory_mb']:.0f} |")
    names = [m for m in MODELS if m in acc]
    print("\nError rate in percent (WER; CER for zh, ja, ko). Bold: best or tied with best.\n")
    print("| Lang | n | minutes | " + " | ".join(names) + " |")
    print("|---" * (len(names) + 3) + "|")
    for lang in ALL:
        have = {m: acc[m][lang] for m in names if lang in acc[m]}
        if not have:
            continue
        n = min(len(v["errors"]) for v in have.values())  # same utterances for every model
        rate = {m: sum(v["errors"][:n]) / sum(v["length"][:n]) for m, v in have.items()}
        best = min(rate, key=rate.get)
        cells, tied = [], []
        for m in names:
            if m not in have:
                cells.append("-")
                continue
            v, length = have[m], have[m]["length"][:n]
            low, high = interval(v["errors"][:n], length)
            diff = interval(v["errors"][:n], length, have[best]["errors"][:n])
            cell = f"{100 * rate[m]:.1f} ({100 * low:.1f}-{100 * high:.1f})"
            if m == best or diff[0] <= 0:
                cell = f"**{cell}**"
                tied.append(m)
            cells.append(cell)
        minutes = sum(next(iter(have.values()))["seconds"][:n]) / 60
        print(f"| {lang} | {n} | {minutes:.1f} | " + " | ".join(cells) + " |")
        print(f"<!-- {lang}: best {best} {100 * rate[best]:.1f}; tied {', '.join(tied)} -->", file=sys.stderr)


# ---- main ----------------------------------------------------------------

def save(path, results):
    path.write_text(json.dumps(results, ensure_ascii=False, separators=(",", ":")))


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--work", type=Path, required=True, help="folder for models, audio and results")
    p.add_argument("--models", nargs="+", default=list(MODELS), choices=list(MODELS))
    p.add_argument("--langs", nargs="+", default=ALL, choices=ALL)
    p.add_argument("-n", type=int, default=60, help="utterances per language, always finished")
    p.add_argument("--extend", type=int, default=100, help="then go on to this many if time allows")
    p.add_argument("--minutes", type=float, default=600, help="start no new recognition after this")
    p.add_argument("--accuracy-threads", type=int, default=2,
                   help="threads per recogniser while scoring; speed is always measured on 4")
    p.add_argument("--speed-n", type=int, default=10)
    p.add_argument("--report", action="store_true")
    p.add_argument("--speed-only", metavar="MODEL", help=argparse.SUPPRESS)
    a = p.parse_args()
    work = a.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    out = work / "results.json"
    if a.report:
        return report(json.loads(out.read_text()))
    load_simplify(work)
    self_check()
    if a.speed_only:
        return measure_speed(work, a.speed_only, a.speed_n)

    import sherpa_onnx

    began = time.time()
    deadline = began + a.minutes * 60
    count = max(a.n, a.extend)
    langs = [l for l in ALL if l in a.langs]
    with ThreadPoolExecutor(8) as pool:
        audio = {l: pool.submit(get_audio, work, l, count) for l in langs}
        shas = {m: pool.submit(get_model, work, m) for m in a.models}
        count_of = {l: len(f.result()) for l, f in audio.items()}
        results = {
            "fleurs_revision": FLEURS_REV, "split": "test", "sherpa_onnx": sherpa_onnx.__version__,
            "cpu": cpu_name(), "threads": THREADS,
            "archives": {m: {"name": MODELS[m][0] + ".tar.bz2", "sha256": f.result()} for m, f in shas.items()},
            "accuracy": {}, "speed": {},
        }
    if out.exists():  # resume: keep the scores that are already there
        old = json.loads(out.read_text())
        results["accuracy"], results["speed"] = old["accuracy"], old["speed"]
    print(f"downloads done after {time.time() - began:.0f} s", flush=True)

    # Order: the first N everywhere (main languages and models first), then the extension.
    first_models = list(MODELS)[:4]
    order = ["whisper-turbo", "nemotron-3.5-560ms", "whisper-small", "canary-180m-flash",
             "parakeet-tdt-0.6b-v3", "sensevoice", "whisper-base", "qwen3-asr-0.6b"]
    def rank(task):
        m, l, first, _ = task
        big = 0 if m in first_models and l in FIRST_LANGS else 1
        return (first > 0, m == "qwen3-asr-0.6b", big, order.index(m), ALL.index(l))

    tasks = []
    for m in a.models:
        for l in langs:
            if l in MODELS[m][2]:
                tasks.append((m, l, 0, a.n))
                if count_of[l] > a.n:
                    tasks.append((m, l, a.n, count_of[l]))
    done = {(m, l): len(c["errors"]) for m, by in results["accuracy"].items() for l, c in by.items()}
    tasks = sorted((t for t in tasks if t[2] >= done.get(t[:2], 0)), key=rank)
    workers = max(1, (os.cpu_count() or THREADS) // THREADS)
    hyps = work / "hypotheses"
    hyps.mkdir(exist_ok=True)
    pending = {}  # extension chunks that finished before their first chunk
    with ProcessPoolExecutor(workers, mp_context=mp.get_context("spawn"), max_tasks_per_child=1) as pool:
        futures = {pool.submit(transcribe, work, *t, deadline, a.accuracy_threads): t for t in tasks}
        for f in as_completed(futures):
            m, l, first, last = futures[f]
            try:
                rows = f.result()
            except Exception as e:
                print(f"FAILED {m} {l} {first}: {e!r}", flush=True)
                continue
            if rows is None:
                print(f"skipped (out of time) {m} {l} {first}-{last}", flush=True)
                continue
            pending[m, l, first] = rows
            cell = results["accuracy"].setdefault(m, {}).get(l)
            for start in sorted(s for (pm, pl, s) in pending if (pm, pl) == (m, l)):
                have = len(cell["errors"]) if cell else 0
                if start != have:
                    continue
                part = pending.pop((m, l, start))
                cell = results["accuracy"][m].setdefault(
                    l, {"file": [], "errors": [], "length": [], "seconds": []})
                for key in cell:
                    cell[key] += [r[key] for r in part]
                with open(hyps / f"{m}.{l}.jsonl", "a" if start else "w") as h:
                    h.writelines(json.dumps(r, ensure_ascii=False) + "\n" for r in part)
            if cell:
                print(f"{(time.time() - began) / 60:5.1f}m {m} {l} n={len(cell['errors'])} "
                      f"error={100 * sum(cell['errors']) / sum(cell['length']):.1f}%", flush=True)
                save(out, results)

    results["busy_cpus_before_speed"] = busy_cpus()
    print("speed step, busy CPUs before it:", results["busy_cpus_before_speed"], flush=True)
    for m in [m for m in MODELS if m in results["accuracy"]]:  # also models scored by an earlier run
        results["archives"][m] = {"name": MODELS[m][0] + ".tar.bz2", "sha256": get_model(work, m)}
        if m in results["speed"]:
            continue
        done = subprocess.run([sys.executable, __file__, "--work", str(work), "--speed-only", m,
                               "--speed-n", str(a.speed_n)], capture_output=True, text=True, timeout=600)
        if done.returncode:
            print(f"FAILED speed {m}: {done.stderr[-500:]}", flush=True)
            continue
        results["speed"][m] = json.loads(done.stdout.strip().splitlines()[-1])
        print(m, results["speed"][m], flush=True)
        save(out, results)
    results["wall_minutes"] = (time.time() - began) / 60
    save(out, results)


if __name__ == "__main__":
    main()
