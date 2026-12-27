# Loaded by mpv's vapoursynth filter. user_data = multiplier ("2"/"3").
# SVPFlow plugins (svp4mpv third_party) live beside the portable
# VapourSynth runtime under svp/vapoursynth/vapoursynth64/plugins.
import json
import os

import vapoursynth as vs

core = vs.core
data = globals().get("user_data", b"2")
if isinstance(data, bytes):
    data = data.decode()
mult = int(data)

here = os.path.dirname(os.path.abspath(__file__))
plugins = os.path.join(here, "vapoursynth", "vapoursynth64", "plugins")
if not hasattr(core, "svp1"):
    core.std.LoadPlugin(os.path.join(plugins, "svpflow1_vs.dll"))
if not hasattr(core, "svp2"):
    core.std.LoadPlugin(os.path.join(plugins, "svpflow2_vs.dll"))

clip = video_in  # noqa: F821 (injected by mpv)
fps = globals().get("container_fps", 0) or 0
if fps <= 0.1:
    fps = clip.fps_num / clip.fps_den if clip.fps_den else 24.0

src = clip.resize.Point(format=vs.YUV420P8, dither_type="random")
super_params = {"pel": 2, "gpu": 1}
analyse_params = {"main": {"search": {"type": 2}}}
smooth_params = {
    "rate": {"num": mult, "den": 1, "abs": False},
    "algo": 13,
    "mask": {"area": 100},
    "scene": {"mode": 1},
}
sup = core.svp1.Super(src, json.dumps(super_params))
vectors = core.svp1.Analyse(sup["clip"], sup["data"], src,
                            json.dumps(analyse_params))
smooth = core.svp2.SmoothFps(src, sup["clip"], sup["data"],
                             vectors["clip"], vectors["data"],
                             json.dumps(smooth_params), src=src, fps=fps)
core.std.AssumeFPS(smooth, fpsnum=smooth.fps_num,
                   fpsden=smooth.fps_den).set_output()
