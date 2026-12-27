# Loaded by mpv's vapoursynth filter. user_data = "<multiplier>_<model>".
# Never request frames from video_in here: the script is evaluated
# during filter init, before mpv feeds any frame.
import os
import vapoursynth as vs

core = vs.core
data = globals().get("user_data", b"2_lite")
if isinstance(data, bytes):
    data = data.decode()
mult, model = data.split("_", 1)

here = os.path.dirname(os.path.abspath(__file__))
name = {"4.6": "rife-v4.6_ensembleFalse",
        "lite": "rife-v4.25-lite_ensembleFalse"}[model]
model_path = os.path.join(here, "models", name).replace("\\", "/")

if not hasattr(core, "rife"):
    core.std.LoadPlugin(os.path.join(
        here, "vapoursynth", "vapoursynth64", "plugins", "rife.dll"))

clip = video_in  # noqa: F821 (injected by mpv)
# Matrix: per-frame _Matrix from mpv wins; this is only the fallback.
matrix = "709" if clip.height > 576 else "170m"
rgb = clip.resize.Bicubic(format=vs.RGBS, matrix_in_s=matrix)
out = core.rife.RIFE(rgb, model_path=model_path,
                     factor_num=int(mult), factor_den=1, gpu_thread=2)
fmt = vs.YUV420P8 if clip.format.bits_per_sample == 8 else vs.YUV420P10
out.resize.Bicubic(format=fmt, matrix_s=matrix).set_output()
