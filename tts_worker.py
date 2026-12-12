import json
import os
import sys
import wave
import warnings

warnings.filterwarnings("ignore")

try:
    from piper_tts import PiperVoice
except ImportError:
    from piper import PiperVoice

sys.stdin.reconfigure(encoding="utf-8")
sys.stdout.reconfigure(encoding="utf-8")

MODEL_PATH = os.path.join("models", "ru_RU-dmitri-medium.onnx")
voice = PiperVoice.load(MODEL_PATH)
print("READY", flush=True)

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        req = json.loads(line)
        text = req["text"]
        out_path = req["out"]
        with wave.open(out_path, "wb") as wf:
            voice.synthesize_wav(text, wf)
        print("OK", flush=True)
    except Exception as e:
        print(f"__ERR__:{e}", flush=True)
