// See glass_shader.rs for origin and licence note.
cbuffer Glass : register(b0) {
    float4 client;            // panel x, y, w, h in window pixels
    float4 shape;             // glass x, y, w, h inside the panel
    float4 frame_radius_unit; // frame w, frame h, radius, UI scale
    float4 look;              // tint opacity, frost, refraction, dispersion
};
Texture2D backdrop : register(t0);
SamplerState samp : register(s0);

struct VSOut { float4 pos : SV_Position; };

VSOut VSMain(uint id : SV_VertexID) {
    float2 uv = float2((id << 1) & 2, id & 2);
    VSOut o;
    o.pos = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

// Signed distance to the rounded rectangle (negative inside).
float sdf(float2 p) {
    float2 half_size = 0.5 * shape.zw;
    float rad = min(frame_radius_unit.z, min(half_size.x, half_size.y));
    float2 q = abs(p - (shape.xy + half_size)) - half_size + rad;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
}

float3 sample_video(float2 window_px) {
    return backdrop.SampleLevel(samp, window_px / frame_radius_unit.xy, 0).rgb;
}

float4 PSMain(VSOut i) : SV_Target {
    const float3 luma = float3(0.2126, 0.7152, 0.0722);
    float2 p = i.pos.xy;
    float d = sdf(p);
    float mask = saturate(0.5 - d);
    if (mask <= 0.0) return float4(0.0, 0.0, 0.0, 0.0);

    // Outward normal of the nearest edge.
    float2 n = float2(sdf(p + float2(1, 0)) - sdf(p - float2(1, 0)),
                      sdf(p + float2(0, 1)) - sdf(p - float2(0, 1)));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0.0, -1.0);

    // Lens: near the rim take the picture from further inside.
    // Small pills get a proportionally narrower lens.
    float u = frame_radius_unit.w;
    float band = min(20.0 * u, 0.45 * min(shape.z, shape.w));
    float e = saturate(1.0 + min(d, 0.0) / band);
    float slope = e / sqrt(max(1.0 - e * e, 0.05));
    float2 bend = n * (0.16 * band * slope * look.z);
    float2 q = client.xy + p - bend;

    // One blurred texel in window pixels.
    float tw, th;
    backdrop.GetDimensions(tw, th);
    float2 texel = frame_radius_unit.xy / float2(tw, th);

    float3 g = sample_video(q);
    if (look.y > 0.0) { // frostier glass for large panels
        float3 ring = 0.0;
        for (int k = 0; k < 8; k++) {
            float a = 0.7854 * k + 0.3927;
            ring += sample_video(q + float2(cos(a), sin(a)) * 4.5 * texel);
        }
        g = lerp(g, (g + ring) / 9.0, look.y);
    }

    // Dispersion: red bends a little less than green, blue more.
    float2 spread = bend * (0.35 * look.w);
    g.r = saturate(g.r + sample_video(q + spread).r - sample_video(q).r);
    g.b = saturate(g.b + sample_video(q - spread).b - sample_video(q).b);

    // Vibrancy.
    g = saturate(lerp(dot(g, luma).xxx, g, 1.35));

    // Legibility: brighter surroundings give deeper glass.
    float2 o = 10.0 * texel;
    float under = dot(sample_video(q) + sample_video(q + float2(o.x, 0)) +
                      sample_video(q - float2(o.x, 0)) + sample_video(q + float2(0, o.y)) +
                      sample_video(q - float2(0, o.y)), luma) / 5.0;
    g = g * (1.0 - 0.52 * smoothstep(0.30, 1.0, under)) + 0.035 * (1.0 - under);

    // Settings slider: #17181C tint over the glass.
    g = lerp(g, float3(0.0902, 0.0941, 0.1098), look.x);

    // Rounded edge darkens, then the light: brightest upper left,
    // weaker where it leaves at the lower right.
    g *= 1.0 - 0.20 * e * e;
    float f = dot(n, float2(-0.6, -0.8));
    float lit = 0.25 + 0.75 * pow(max(f, 0.0), 2) + 0.45 * pow(max(-f, 0.0), 2);
    float rim = exp(-2.0 * (d + 0.8) * (d + 0.8));
    g = saturate(g + lit * (0.75 * rim + 0.10 * e * e * e));

    return float4(g * mask, mask); // premultiplied alpha
}
