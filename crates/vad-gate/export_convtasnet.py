"""Export the voice splitter: Asteroid's Conv-TasNet trained on noisy 3-speaker
Libri3Mix at 16 kHz (JorisCos/ConvTasNet_Libri3Mix_sepnoisy_16k, 5 M weights)
to ONNX, into VESPER's models dir.

    uv run --with asteroid --with onnxruntime python crates/vad-gate/export_convtasnet.py

Input `mix` (batch, samples) at 16 kHz; output `voices` (batch, 3, samples).
"""

import os
from pathlib import Path

import numpy as np
import onnxruntime as ort
import torch
from asteroid.models import ConvTasNet

out = Path(os.environ.get("VESPER_MODEL_CACHE_DIR", Path.home() / ".cache/vesper-models")) / "convtasnet-libri3mix-16k.onnx"
model = ConvTasNet.from_pretrained("JorisCos/ConvTasNet_Libri3Mix_sepnoisy_16k").eval()
x = torch.randn(1, 24_000) * 0.1
torch.onnx.export(model, x, out, input_names=["mix"], output_names=["voices"],
                  dynamic_axes={"mix": {0: "b", 1: "t"}, "voices": {0: "b", 2: "t"}}, opset_version=17, dynamo=False)
with torch.no_grad():
    ref = model(x).numpy()
got = ort.InferenceSession(str(out)).run(None, {"mix": x.numpy()})[0]
assert all(np.corrcoef(ref[0, k], got[0, k])[0, 1] > 0.999 for k in range(3)), "ONNX does not match PyTorch"
print(f"{out} ({out.stat().st_size / 1e6:.1f} MB)")
