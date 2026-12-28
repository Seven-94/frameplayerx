"""ZipDepth's edge checkpoint to ncnn, at fixed sizes, checked against PyTorch.

convert.py WORK SIZE...   (512x288); tools/build-depth.sh runs it.
"""
import os
import subprocess
import sys
import types
from pathlib import Path

W = Path(sys.argv[1]).resolve()
sys.path.insert(0, str(W / "ZipDepth"))

import cv2
import numpy as np
import torch
import torch.nn.functional as F
from zipdepth.model.architecture import create_model
from zipdepth.utils.model_utils import fuse_remaining_conv_bn, strip_state_dict_prefixes

torch.set_grad_enabled(False)


def load():
    model = create_model(variant="base", global_mode="balanced", upsample_unfold=False)
    ck = torch.load(W / "ZipDepth/checkpoints/zipdepth_base_npu.pth", map_location="cpu", weights_only=True)
    sd = strip_state_dict_prefixes(ck.get("model_state_dict", ck))
    missing, unexpected = model.load_state_dict(sd, strict=False)
    print("missing", missing, "unexpected", len(unexpected))
    model.eval()
    model.fuse_for_inference()
    fuse_remaining_conv_bn(model)
    return model


def fix_shapes(model, h, w):
    """Global pooling written with this size's numbers, which convert cleanly."""
    for m in model.modules():
        kind = type(m).__name__
        if kind == "GlobalContextBlock":
            def ctx(self, x):
                n = (h // 16) * (w // 16)
                m = F.softmax(self.context_weight(x).reshape(1, 1, n), dim=2).reshape(1, 1, h // 16, w // 16)
                # The mask scaled to about 1 first: x * m alone is too small for 16-bit floats.
                return x + self.transform((x * (m * float(n))).mean((2, 3), keepdim=True))
            m.forward = types.MethodType(ctx, m)
        elif kind == "StripPoolingAttention":
            def strip(self, x):
                a = x.mean(dim=3, keepdim=True)
                b = x.mean(dim=2, keepdim=True)
                return x * self.gate_conv(a + b)
            m.forward = types.MethodType(strip, m)
    def cross(self, hi, lo):
        up = F.interpolate(self.low_to_high(lo), scale_factor=2.0, mode="nearest")
        down = F.avg_pool2d(self.high_to_low(hi), 2, 2)
        return hi + up * 0.3, lo + down * 0.3
    cs = model.encoder.cross_scale
    cs.forward = types.MethodType(cross, cs)


def picture(path, h, w):
    img = cv2.cvtColor(cv2.imread(str(path)), cv2.COLOR_BGR2RGB)
    return cv2.resize(img, (w, h), interpolation=cv2.INTER_AREA)


def main():
    import ncnn

    out = W / "models"
    out.mkdir(exist_ok=True)
    pics = sorted((W / "ZipDepth/assets").rglob("*rgb.jpg")) + sorted((W / "ZipDepth/assets/examples").rglob("*.jpg"))
    pics = pics[:6]
    for w, h in [tuple(map(int, a.split("x"))) for a in sys.argv[2:]]:
        name = f"zipdepth_{w}x{h}"
        plain = load()
        model = load()
        fix_shapes(model, h, w)
        x = torch.rand(1, 3, h, w)
        d = (plain(x) - model(x)).abs().max().item()
        print(name, "fixed shapes differ by at most", d)
        pt = out / f"{name}.pt"
        torch.jit.trace(model, x).save(str(pt))
        env = dict(os.environ, PATH=str(W / "venv/bin") + ":" + os.environ["PATH"])
        r = subprocess.run(["pnnx", str(pt), f"inputshape=[1,3,{h},{w}]", "fp16=1"], cwd=out, env=env,
                           capture_output=True, text=True)
        print(r.stdout[-300:], r.stderr[-300:])
        net = ncnn.Net()
        net.load_param(str(out / f"{name}.ncnn.param"))
        net.load_model(str(out / f"{name}.ncnn.bin"))
        for p in pics:
            img = picture(p, h, w)
            t = torch.from_numpy(img.copy()).permute(2, 0, 1)[None].float() / 255
            want = plain(t)[0, 0].numpy()
            ex = net.create_extractor()
            ex.input("in0", ncnn.Mat(np.ascontiguousarray(img.transpose(2, 0, 1).astype(np.float32) / 255)).clone())
            got = np.array(ex.extract("out0")[1]).squeeze()
            err = np.abs(got - want).mean() / (np.percentile(want, 98) - np.percentile(want, 2))
            print(f"  {p.name}: range {want.min():.3f}..{want.max():.3f}, mean error {100 * err:.3f}% of the range")
            if not err < 0.01:
                sys.exit("the converted model doesn't give the depth the original does")
    for f in sorted(out.glob("*.ncnn.*")):
        print(f.stat().st_size, f.name)


main()
