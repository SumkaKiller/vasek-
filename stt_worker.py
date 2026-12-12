import os
import sys
import wave
import warnings

os.environ["HF_HUB_DISABLE_SYMLINKS_WARNING"] = "1"
os.environ["HF_HUB_OFFLINE"] = "1"
os.environ["HF_HUB_VERBOSITY"] = "error"
warnings.filterwarnings("ignore")

import numpy as np
import onnx_asr

sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8")

model = None
for name in ("gigaam-v4-e2e-rnnt", "gigaam-v3-e2e-rnnt"):
    try:
        model = onnx_asr.load_model(name, quantization="int8")
        break
    except Exception:
        continue
if model is None:
    raise RuntimeError("Не удалось загрузить модель GigaAM")
print("READY", flush=True)


def load_wav_16k(path: str) -> np.ndarray:
    with wave.open(path, "rb") as wf:
        sr = wf.getframerate()
        raw = wf.readframes(wf.getnframes())
    audio = np.frombuffer(raw, dtype=np.int16).astype(np.float32) / 32768.0
    if sr != 16000 and len(audio) > 0:
        new_len = int(round(len(audio) * 16000 / sr))
        x_old = np.linspace(0.0, 1.0, len(audio), endpoint=False)
        x_new = np.linspace(0.0, 1.0, new_len, endpoint=False)
        audio = np.interp(x_new, x_old, audio).astype(np.float32)
    return audio


for line in sys.stdin:
    path = line.strip()
    if not path:
        continue
    try:
        audio = load_wav_16k(path)
        if len(audio) < 4000 or float(np.max(np.abs(audio))) < 0.005:
            print("", flush=True)
            continue
        text = model.recognize(audio, sample_rate=16000)
        if isinstance(text, list):
            text = " ".join(str(x) for x in text)
        print(str(text).strip().replace("\n", " "), flush=True)
    except Exception as e:
        print(f"__ERR__:{e}", flush=True)
