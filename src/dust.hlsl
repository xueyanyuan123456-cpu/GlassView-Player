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
    float start = ((at.x / size.x) * 0.20 + c * 0.06) * ratio;
    float t = saturate((time - start) / (0.28 * ratio));
    float ease = t * t;
    float2 drift = float2(30.0 + 90.0 * a, -70.0 + 90.0 * b) * scale;
    drift.y -= 40.0 * scale * t;
    float2 wobble = float2(sin(t * 7.0 + a * 6.28), cos(t * 6.0 + b * 6.28)) * 7.0 * scale * t;
    float2 centre = min(at + cell * 0.5, size);
    float2 pos = origin + centre + (local - centre) * (1.0 - 0.6 * t)
        + drift * ease + wobble;
    VsOut o;
    o.pos = float4(pos.x / canvas.x * 2.0 - 1.0, 1.0 - pos.y / canvas.y * 2.0, 0, 1);
    o.local = local;
    o.alpha = 1.0 - smoothstep(0.35, 1.0, t);
    return o;
}

float4 PSMain(VsOut i) : SV_Target {
    // Rounded-rect mask: the capture also holds the video behind the corners.
    float2 q = abs(i.local - size * 0.5) - (size * 0.5 - radius);
    float d = length(max(q, 0.0)) - radius;
    float a = i.alpha * saturate(0.5 - d);
    return float4(snap.Sample(samp, i.local / size).rgb * a, a);
}
