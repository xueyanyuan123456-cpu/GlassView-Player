// See glass_shader.rs for origin and licence note.
cbuffer Glass : register(b0) {
    float4 client;            // panel x, y, w, h in window pixels
    float4 shape;             // glass x, y, w, h inside the panel
    float4 frame_radius_unit; // frame w, frame h, radius, UI scale
    float4 look;              // dark-base concentration 0..2, frost, refraction, dispersion
    // build-new 103 tuning (data/config/tuning.json), defaults
    // equal the old hard-coded constants. Packing must match
    // tuning::glass_uniform.
    float4 tune0; // band px, band frac, bend, bend curve
    float4 tune1; // rim clear, frost knee, dispersion spread, vibrancy
    float4 tune2; // dim, dim lo, lift, tint strength
    float4 tune3; // tint rgb, edge darken
    float4 tune4; // light xy, lit base, lit main
    float4 tune5; // lit back, rim strength, rim width, rim offset
    float4 tune6; // inner glow, magnifier dispersion, ring radius, under offset
    float4 tune7; // luma rgb, aa width (build-new 104)
    float4 tune8; // ring samples, content samples, neck k, neck smooth
};
Texture2D backdrop : register(t0); // blurred, 270 rows
Texture2D sharp : register(t1);    // unblurred, up to 720 rows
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

float3 sample_blur(float2 window_px) {
    return backdrop.SampleLevel(samp, window_px / frame_radius_unit.xy, 0).rgb;
}

// blur 0 = clear picture, 1 = blurred backdrop.
float3 sample_video(float2 window_px, float blur) {
    float3 clear = sharp.SampleLevel(samp, window_px / frame_radius_unit.xy, 0).rgb;
    return lerp(clear, sample_blur(window_px), blur);
}

// The glass material for one pixel: d = signed distance, n =
// outward normal, extent = smaller side of the shape. Shared by
// resting panels and the morph so the handoff is pixel equal.
float4 shade_look(float2 p, float d, float2 n, float extent, float look_x) {
    const float3 luma = tune7.xyz;
    float mask = saturate(tune7.w - d);
    if (mask <= 0.0) return float4(0.0, 0.0, 0.0, 0.0);

    // Lens: near the rim take the picture from further inside.
    // Small pills get a proportionally narrower lens.
    float u = frame_radius_unit.w;
    float band = max(min(tune0.x * u, tune0.y * extent), 1.0);
    float e = saturate(1.0 + min(d, 0.0) / band);
    float bend_e = tune0.w == 2.0 ? e * e : pow(e, tune0.w);
    float2 bend = n * (tune0.z * band * bend_e * look.z);
    float2 q = client.xy + p - bend;

    // One blurred texel in window pixels.
    float tw, th;
    backdrop.GetDimensions(tw, th);
    float2 texel = frame_radius_unit.xy / float2(tw, th);

    // The rim stays clearer than the middle so the lens is visible.
    float blur = saturate(look.y / tune1.y) * (1.0 - tune1.x * e);
    float ringing = saturate((look.y - tune1.y) / max(1.0 - tune1.y, 0.01)) * (1.0 - e);
    float3 g = sample_video(q, blur);
    if (ringing > 0.0) { // extra frost above 60%
        float3 ring = 0.0;
        int ring_n = (int)clamp(tune8.x, 1.0, 16.0);
        for (int k = 0; k < 16; k++) {
            if (k >= ring_n) break;
            float a = 6.2832 * k / ring_n + 0.3927;
            ring += sample_blur(q + float2(cos(a), sin(a)) * tune6.z * texel);
        }
        g = lerp(g, (g + ring) / (1.0 + ring_n), ringing);
    }

    // Dispersion: red bends a little less than green, blue more.
    float2 spread = bend * (tune1.z * look.w);
    float3 base = sample_video(q, blur);
    g.r = saturate(g.r + sample_video(q + spread, blur).r - base.r);
    g.b = saturate(g.b + sample_video(q - spread, blur).b - base.b);

    // Vibrancy.
    g = saturate(lerp(dot(g, luma).xxx, g, tune1.w));

    // build-new 41: knob passes encode concentration as
    // -(value + 2) in look.x: same dimming/tint, but no rim
    // light (on a tiny circle it reads as a white specular dot).
    float conc = look_x < -1.0 ? -look_x - 2.0 : look_x;
    // Legibility dimming scales with dark-base concentration:
    // 0% = zero dimming, pure blurred backdrop + refraction
    // (build-new 9; dimming used to be unconditional, so 0%
    // still looked black-based). Full dimming at 95% cap is 95% strength.
    float dim = saturate(conc);
    if (dim > 0.0) {
        float2 o = tune6.w * texel;
        float under = dot(sample_blur(q) + sample_blur(q + float2(o.x, 0)) +
                          sample_blur(q - float2(o.x, 0)) + sample_blur(q + float2(0, o.y)) +
                          sample_blur(q - float2(0, o.y)), luma) / 5.0;
        g = g * (1.0 - dim * tune2.x * smoothstep(tune2.y, 1.0, under))
            + dim * tune2.z * (1.0 - under);
    }

    // Settings slider: #17181C tint over the glass, zero at 0%.
    g = lerp(g, tune3.xyz, saturate(conc * tune2.w));

    // Rounded edge darkens, then the light: brightest upper left,
    // weaker where it leaves at the lower right.
    g *= 1.0 - tune3.w * e * e;
    if (look_x >= -1.0) { // panels only; knobs stay pure glass
        float f = dot(n, tune4.xy);
        float lit = tune4.z + tune4.w * pow(max(f, 0.0), 2) + tune5.x * pow(max(-f, 0.0), 2);
        float rim = exp(-tune5.z * (d + tune5.w) * (d + tune5.w));
        g = saturate(g + lit * (tune5.y * rim + tune6.x * e * e * e * e));
    }

    return float4(g * mask, mask); // premultiplied alpha
}

float4 shade(float2 p, float d, float2 n, float extent) {
    return shade_look(p, d, n, extent, look.x);
}

float4 PSMain(VSOut i) : SV_Target {
    float2 p = i.pos.xy;
    // Outward normal of the nearest edge.
    float2 n = float2(sdf(p + float2(1, 0)) - sdf(p - float2(1, 0)),
                      sdf(p + float2(0, 1)) - sdf(p - float2(0, 1)));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0.0, -1.0);
    return shade(p, sdf(p), n, min(shape.z, shape.w));
}

// ---- Liquid morph (Apple popup mode) ----
cbuffer Morph : register(b1) {
    float4 pop_box;      // popup glass x, y, w, h in overlay px
    float4 src_box;      // source button x, y, w, h (w = 0: none)
    float4 radii_field;  // popup radius, source radius, field px, lens px
    float4 content_look; // opacity, blur px, lens blur px, popup scale
    float4 content_size; // popup content w, h, source content w, h
    float4 fade;         // whole-shape alpha, knob count, unused
    float4 knobs[12];    // knob cx, cy, radius in content px
    float4 mtune0; // content band, knob stroke w/a, page old fade (104)
    float4 mtune1; // page new start, unused
    float4 hover_box;  // build-new 112 hover row, content px
    float4 hover_look; // alpha, radius px, white fill, white stroke
};
Texture2D popup_content : register(t2);  // premultiplied, no glass
Texture2D source_content : register(t3); // button icon

float box_sdf(float2 p, float4 box, float radius) {
    float2 half_size = 0.5 * box.zw;
    float rad = min(radius, min(half_size.x, half_size.y));
    float2 q = abs(p - (box.xy + half_size)) - half_size + rad;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
}

// Two shapes joined by the field: a smooth minimum makes the
// neck appear and break on its own.
float morph_sdf(float2 p) {
    float a = box_sdf(p, pop_box, radii_field.x);
    if (src_box.z < 0.5) return a;
    float b = box_sdf(p, src_box, radii_field.y);
    float k = radii_field.z * tune8.z;
    if (k < 0.01) return min(a, b);
    float h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * tune8.w;
}

float4 content_tap(Texture2D tex, float2 uv) {
    float inside = all(uv >= 0.0) && all(uv <= 1.0) ? 1.0 : 0.0;
    return tex.SampleLevel(samp, uv, 0) * inside;
}

// build-new 112: hover-glass block inside the morph/page
// shader, composited over the panel glass and UNDER the
// content text. The separate hover layer sits above the
// base panel, so during a page slide (content painted into
// the base) it covered the row glyphs and the row read
// blank until landing restored the content layer.
float4 hover_glass(float2 p, float4 box, float radius, float alpha) {
    if (alpha <= 0.001 || box.z <= 0.5 || box.w <= 0.5)
        return float4(0.0, 0.0, 0.0, 0.0);
    float d = box_sdf(p, box, radius);
    if (d > 2.0) return float4(0.0, 0.0, 0.0, 0.0);
    float2 n = float2(box_sdf(p + float2(1, 0), box, radius)
                      - box_sdf(p - float2(1, 0), box, radius),
                      box_sdf(p + float2(0, 1), box, radius)
                      - box_sdf(p - float2(0, 1), box, radius));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0.0, -1.0);
    float4 g = shade(p, d, n, min(box.z, box.w));
    float mask = saturate(tune7.w - d) * alpha;
    float fa = hover_look.z * mask;
    g = float4(fa, fa, fa, fa) + g * (1.0 - fa);
    float inset = 0.6 * frame_radius_unit.w;
    float sd = box_sdf(p, float4(box.xy + inset, box.zw - 2.0 * inset),
                       max(radius - inset, 0.0));
    float cover = saturate(0.5 * 1.2 * frame_radius_unit.w + 0.5 - abs(sd));
    float sa = hover_look.w * cover * alpha;
    g = float4(sa, sa, sa, sa) + g * (1.0 - sa);
    return float4(g.rgb * alpha, mask);
}

float4 PSMorph(VSOut i) : SV_Target {
    float2 p = i.pos.xy;
    float d = morph_sdf(p);
    if (d >= 0.5) return float4(0.0, 0.0, 0.0, 0.0);
    float2 n = float2(morph_sdf(p + float2(1, 0)) - morph_sdf(p - float2(1, 0)),
                      morph_sdf(p + float2(0, 1)) - morph_sdf(p - float2(0, 1)));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0.0, -1.0);
    float4 glass = shade(p, d, n, min(pop_box.z, pop_box.w));

    // Content rides the popup: uniform scale (text never
    // stretches), bent near the rim, blurred while faint.
    float band = max(mtune0.x * min(pop_box.z, pop_box.w), 1.0);
    float rim = saturate(1.0 + min(box_sdf(p, pop_box, radii_field.x), 0.0) / band);
    float2 q = p - n * radii_field.w * rim * rim;
    float2 size = content_size.xy * content_look.w;
    float2 uv = (q - (pop_box.xy + 0.5 * pop_box.zw)) / size + 0.5;
    float radius = content_look.y + content_look.z * rim;
    float4 c = content_tap(popup_content, uv);
    if (radius > 0.25) {
        int content_n = (int)clamp(tune8.y, 1.0, 16.0);
        for (int k = 0; k < 16; k++) {
            if (k >= content_n) break;
            float a = 6.2832 * k / content_n;
            c += content_tap(popup_content, uv + float2(cos(a), sin(a)) * radius / size);
        }
        c /= 1.0 + content_n;
    }
    c *= content_look.x;

    if (src_box.z >= 0.5) {
        float2 suv = (p - (src_box.xy + 0.5 * src_box.zw)) / content_size.zw + 0.5;
        float4 icon = content_tap(source_content, suv) * (1.0 - content_look.x);
        c = icon + c * (1.0 - icon.a);
    }
    // build-new 112: hover row rides the content transform
    // (uniform scale about the popup centre, like knobs) and
    // sits under the content text.
    float2 hcen = pop_box.xy + 0.5 * pop_box.zw
        + (hover_box.xy + 0.5 * hover_box.zw - 0.5 * content_size.xy)
          * content_look.w;
    float4 hbox = float4(hcen - 0.5 * hover_box.zw * content_look.w,
                         hover_box.zw * content_look.w);
    float4 hg = hover_glass(p, hbox, hover_look.y * content_look.w,
                            hover_look.x * content_look.x);
    float4 base = hg + glass * (1.0 - hg.a);
    // Premultiplied content over premultiplied glass, clipped.
    float mask = saturate(tune7.w - d);
    float4 out_c = c * mask + base * (1.0 - c.a * mask);

    // build-new 44: knob circles as true glass SDFs over the
    // content, shaded exactly like the landed glass_knob pass
    // (same concentration from look.x, rim light off via the
    // -(conc + 2) encoding, same extent-scaled lens band), so
    // the handoff has no interior colour jump. Centres ride
    // the content transform (uniform scale + rim bend); the
    // rim stroke is redrawn here at the landed alpha/width
    // because the content layer no longer carries either.
    int knob_count = (int)fade.y;
    for (int k = 0; k < 12; k++) {
        if (k >= knob_count) break;
        float2 kc = pop_box.xy + 0.5 * pop_box.zw
            + (knobs[k].xy - 0.5 * content_size.xy) * content_look.w;
        // Same rim bend the content sampling applies.
        float2 kn = float2(morph_sdf(kc + float2(1, 0)) - morph_sdf(kc - float2(1, 0)),
                           morph_sdf(kc + float2(0, 1)) - morph_sdf(kc - float2(0, 1)));
        kn = dot(kn, kn) > 1e-8 ? normalize(kn) : float2(0.0, -1.0);
        float krim = saturate(1.0 + min(box_sdf(kc, pop_box, radii_field.x), 0.0) / band);
        kc += kn * radii_field.w * krim * krim;
        float kr = max(knobs[k].z * content_look.w, 0.5);
        float2 rel = p - kc;
        float dist = length(rel);
        float kd = dist - kr;
        if (kd > 3.0) continue;
        float2 nrm = dist > 1e-4 ? rel / dist : float2(0.0, -1.0);
        float4 knob = shade_look(p, kd, nrm, 2.0 * kr, -(look.x + 2.0));
        float ka = content_look.x * mask;
        out_c = knob * ka + out_c * (1.0 - knob.a * ka);
        // Rim stroke: white 0.55, ~1.05 unit px wide, softened
        // by the same blur the content carries.
        float width = mtune0.y * frame_radius_unit.w * content_look.w;
        float soft = 1.0 + radius;
        float cover = saturate((0.5 * width + 0.5 + radius - abs(kd)) / soft);
        float sa = mtune0.z * cover * ka;
        out_c = float4(sa, sa, sa, sa) + out_c * (1.0 - sa);
    }
    return out_c * fade.x;
}

// ---- Settings page transition (build-new 45) ----
// The glass panel itself never moves; the two page content
// layers (t2 = old page, t3 = new page, both premultiplied
// with no glass, knobs omitted) slide through it on the Apple
// spring. Reuses the Morph cbuffer: pop_box = glass shape in
// panel px, radii_field.x = corner radius, content_look =
// (progress, direction +1 enter / -1 back, blur px, unused),
// content_size.xy = panel size, fade = (unused, knob count,
// travel px, unused), knobs[].w = page (0 old, 1 new).
float4 page_layer(Texture2D tex, float2 p, float ox, float opacity,
                  float blur_px, float2 size) {
    float2 uv = (p - float2(ox, 0.0)) / size;
    float4 c = content_tap(tex, uv);
    if (blur_px > 0.25) {
        int content_n = (int)clamp(tune8.y, 1.0, 16.0);
        for (int k = 0; k < 16; k++) {
            if (k >= content_n) break;
            float a = 6.2832 * k / content_n;
            c += content_tap(tex, uv + float2(cos(a), sin(a)) * blur_px / size);
        }
        c /= 1.0 + content_n;
    }
    return c * opacity;
}

float4 PSPage(VSOut i) : SV_Target {
    float2 p = i.pos.xy;
    float d = box_sdf(p, pop_box, radii_field.x);
    if (d >= 0.5) return float4(0.0, 0.0, 0.0, 0.0);
    float2 n = float2(box_sdf(p + float2(1, 0), pop_box, radii_field.x)
                      - box_sdf(p - float2(1, 0), pop_box, radii_field.x),
                      box_sdf(p + float2(0, 1), pop_box, radii_field.x)
                      - box_sdf(p - float2(0, 1), pop_box, radii_field.x));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0.0, -1.0);
    float4 glass = shade(p, d, n, min(pop_box.z, pop_box.w));
    float mask = saturate(tune7.w - d);

    float prog = content_look.x;
    float dir = content_look.y;
    float pc = saturate(prog);
    float travel = fade.z;
    float old_ox = -dir * travel * prog;
    float new_ox = dir * travel * (1.0 - prog);
    // build-new 108: old page must reach exactly 0 at land
    // (was 1-mtune0.w ghost removed by the landed redraw =
    // return flash). Fade the remainder over the last 15%.
    float old_op = (1.0 - mtune0.w * pc * pc)
        * (1.0 - smoothstep(0.85, 1.0, pc));
    float new_op = mtune1.x + (1.0 - mtune1.x) * pc;
    float old_blur = content_look.z * pc;
    float new_blur = content_look.z * (1.0 - pc);
    float4 old_c = page_layer(popup_content, p, old_ox, old_op,
                              old_blur, content_size.xy);
    float4 new_c = page_layer(source_content, p, new_ox, new_op,
                              new_blur, content_size.xy);
    // Entering: the new page rides over the old. Returning
    // (iOS pop): the exiting sub-page stays on top while the
    // page underneath slides back in.
    float4 c = dir > 0.0 ? new_c + old_c * (1.0 - new_c.a)
                         : old_c + new_c * (1.0 - old_c.a);
    // build-new 112: hover belongs to the destination page,
    // slides with it (new_ox), under both pages' text so the
    // row glyphs stay visible through the whole return.
    float4 hg = hover_glass(p, hover_box + float4(new_ox, 0.0, 0.0, 0.0),
                            hover_look.y, hover_look.x * new_op);
    float4 base = hg + glass * (1.0 - hg.a);
    float4 out_c = c * mask + base * (1.0 - c.a * mask);

    // Knobs ride their own page, shaded exactly like the
    // landed glass_knob pass (build-new 44 parameters), so
    // settle hands over with no interior colour jump.
    int knob_count = (int)fade.y;
    for (int k = 0; k < 12; k++) {
        if (k >= knob_count) break;
        float is_new = knobs[k].w > 0.5 ? 1.0 : 0.0;
        float ox = is_new > 0.5 ? new_ox : old_ox;
        float kop = is_new > 0.5 ? new_op : old_op;
        float kblur = is_new > 0.5 ? new_blur : old_blur;
        float2 kc = knobs[k].xy + float2(ox, 0.0);
        float kr = max(knobs[k].z, 0.5);
        float2 rel = p - kc;
        float dist = length(rel);
        float kd = dist - kr;
        if (kd > 3.0 + kblur) continue;
        float2 nrm = dist > 1e-4 ? rel / dist : float2(0.0, -1.0);
        float4 knob = shade_look(p, kd, nrm, 2.0 * kr, -(look.x + 2.0));
        float ka = kop * mask;
        out_c = knob * ka + out_c * (1.0 - knob.a * ka);
        float width = mtune0.y * frame_radius_unit.w;
        float soft = 1.0 + kblur;
        float cover = saturate((0.5 * width + 0.5 + kblur - abs(kd)) / soft);
        float sa = mtune0.z * cover * ka;
        out_c = float4(sa, sa, sa, sa) + out_c * (1.0 - sa);
    }
    return out_c;
}

// Magnifier lens (build-new 16): same SDF/rim/dispersion
// language as the glass panels, but the interior is a clear
// magnified sample of the sharp texture (no blur/tint/dim).
// look = zoom, unused, refraction, dispersion. shape is the
// lens in panel px; radius = w/2 makes it a circle, a small
// radius a rounded square.
float4 PSMagnifier(VSOut i) : SV_Target {
    float2 p = i.pos.xy;
    float d = sdf(p);
    float mask = saturate(tune7.w - d);
    if (mask <= 0.0) return float4(0.0, 0.0, 0.0, 0.0);
    float2 n = float2(sdf(p + float2(1, 0)) - sdf(p - float2(1, 0)),
                      sdf(p + float2(0, 1)) - sdf(p - float2(0, 1)));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0.0, -1.0);
    float u = frame_radius_unit.w;
    float band = min(tune0.x * u, tune0.y * min(shape.z, shape.w));
    float e = saturate(1.0 + min(d, 0.0) / band);
    float zoom = max(look.x, 1.01);
    float2 center_local = shape.xy + 0.5 * shape.zw;
    float2 center = client.xy + center_local;
    // Rim refraction: sample pulled inward near the edge,
    // exactly like the glass lens bend, scaled into the
    // magnified source space.
    float bend_e = tune0.w == 2.0 ? e * e : pow(e, tune0.w);
    float2 bend = n * (tune0.z * band * bend_e * look.z) / zoom;
    float2 q = center + (p - center_local) / zoom - bend;
    float3 g = sharp.SampleLevel(samp, q / frame_radius_unit.xy, 0).rgb;
    // Dispersion: red/blue split along the rim normal.
    float2 spread = n * (band * tune6.y * look.w * bend_e) / zoom;
    g.r = sharp.SampleLevel(samp, (q + spread) / frame_radius_unit.xy, 0).r;
    g.b = sharp.SampleLevel(samp, (q - spread) / frame_radius_unit.xy, 0).b;
    // Rim shading + directional light, same as glass panels.
    g *= 1.0 - tune3.w * e * e;
    float f = dot(n, tune4.xy);
    float lit = tune4.z + tune4.w * pow(max(f, 0.0), 2) + tune5.x * pow(max(-f, 0.0), 2);
    float rim = exp(-tune5.z * (d + tune5.w) * (d + tune5.w));
    g = saturate(g + lit * (tune5.y * rim + tune6.x * e * e * e * e));
    return float4(g * mask, mask);
}
