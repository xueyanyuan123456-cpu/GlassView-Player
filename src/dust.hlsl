// Panel close "dust": one quad per snapshot cell, position is a pure
// function of time (no per-particle state). Own motion formula.
cbuffer Params : register(b0) {
    float2 canvas;   // overlay size, px
    float2 origin;   // snapshot top-left inside the overlay, px
    float2 size;     // snapshot size, px
    float cell;      // particle size, px
    float columns;
    float time;      // seconds
    float scale;     // UI scale
    float radius;    // panel corner radius, px
    float duration;  // total effect duration, seconds
    float reverse;   // 1 = assemble (open), 0 = dissolve (close)
    float3 pad;
    // build-new 103 tuning, defaults = old constants.
    float4 tune0; // sweep s, life s, drift x base, drift x span
    float4 tune1; // drift y base, drift y span, rise px, wobble px
    float4 tune2; // shrink, ragged s, assemble fade, handoff s (104)
    float4 tune3; // wobble freq x/y, fade start, unused
};
Texture2D snap : register(t0);
SamplerState samp : register(s0);

struct VsOut {
    float4 pos : SV_Position;
    float2 local : TEXCOORD0; // position in the snapshot, px
    float alpha : TEXCOORD1;
};

float rnd(uint n) {
    n = n * 747796405u + 2891336453u;
    n = ((n >> ((n >> 28u) + 4u)) ^ n) * 277803737u;
    return float((n >> 22u) ^ n) / 4294967295.0;
}

VsOut VSMain(uint id : SV_VertexID) {
    static const float2 corner[6] = {
        float2(0, 0), float2(1, 0), float2(0, 1),
        float2(0, 1), float2(1, 0), float2(1, 1) };
    uint p = id / 6u;
    uint cols = (uint)columns;
    float2 at = float2(p % cols, p / cols) * cell;
    float2 local = min(at + corner[id % 6u] * cell, size);
    float a = rnd(p * 3u), b = rnd(p * 3u + 1u), c = rnd(p * 3u + 2u);
    // Left to right sweep with a ragged edge. At the 0.55s
    // default ratio is 1 and this is build-new 20 exactly;
    // other durations scale delay and motion together, so
    // drift distance and particle count never change.
    float ratio = duration / 0.55;
    float start = ((at.x / size.x) * tune0.x + c * tune2.y) * ratio;
    // Assemble is the exact reverse playback: evaluate the
    // dissolve at (duration - time) so particles start fully
    // dispersed and land back on their home cells.
    float clock = reverse > 0.5 ? duration - time : time;
    float t = saturate((clock - start) / (tune0.y * ratio));
    float ease = t * t;
    float2 drift = float2(tune0.z + tune0.w * a, tune1.x + tune1.y * b) * scale * max(pad.y, 0.01);
    drift.y -= tune1.z * scale * max(pad.y, 0.01) * t;
    float2 wobble = float2(sin(t * tune3.x + a * 6.28), cos(t * tune3.y + b * 6.28)) * tune1.w * scale * t;
    float2 centre = min(at + cell * 0.5, size);
    float2 pos = origin + centre + (local - centre) * (1.0 - tune2.x * t)
        + drift * ease + wobble;
    VsOut o;
    o.pos = float4(pos.x / canvas.x * 2.0 - 1.0, 1.0 - pos.y / canvas.y * 2.0, 0, 1);
    o.local = local;
    // Dissolve fades out late; assemble fades in early so the
    // particles are visible while they fly home.
    o.alpha = reverse > 0.5
        ? smoothstep(0.0, tune2.z, 1.0 - t)
        : 1.0 - smoothstep(pad.z > 0.01 ? pad.z : tune3.z, 1.0, t);
    // build-new 29 handoff: assemble particles fade out over
    // the last 120 ms while the real panel fades in under
    // them (DUST_HANDOFF_MS in app.rs), so the two layers
    // never stack at full brightness.
    if (reverse > 0.5 && pad.x < 0.5) {
        o.alpha *= 1.0 - smoothstep(duration - tune2.w, duration, time);
    }
    return o;
}

float4 PSMain(VsOut i) : SV_Target {
    // Rounded-rect mask: the capture also holds the video behind the corners.
    float2 q = abs(i.local - size * 0.5) - (size * 0.5 - radius);
    float d = length(max(q, 0.0)) - radius;
    // Premultiplied in, premultiplied out: assemble pixels carry
    // real alpha (transparent corners, glass translucency);
    // dissolve screenshots are pinned opaque, mask cuts corners.
    float k = i.alpha * saturate(0.5 - d);
    float4 tex = snap.Sample(samp, i.local / size);
    return float4(tex.rgb * k, tex.a * k);
}
