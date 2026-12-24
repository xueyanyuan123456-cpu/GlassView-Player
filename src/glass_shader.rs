//! True liquid-glass shader: the ModernGlass (modern_glass_zh)
//! four-pass model ported to our D3D11 pipeline. The plugin
//! runs a GLSL hook at mpv's OUTPUT stage (downscale to ~270
//! rows -> horizontal Gaussian -> vertical Gaussian ->
//! composite with rounded-rect SDF, edge refraction, rim
//! light, shadow) and draws tint/text above it with libass.
//! We own the renderer, so the equivalent is: mpv renders
//! into an offscreen texture, this module runs the same four
//! passes into the swap-chain back buffer, and the DComp
//! glass panels above draw only foreground (text/icons).
//! Panel rects/radius/fade are passed per frame, so slide and
//! fade animations stay glued to the glass. Any failure
//! (compile, texture, pass) disables the shader permanently
//! for the session and the app falls back to the D2D backdrop
//! capture path in glass.rs. UI hidden => no surfaces => mpv
//! renders straight to the back buffer, zero shader cost
//! (the plugin likewise unloads its hook while hidden).

use crate::ui::{self, Rect};
use windows::core::PCSTR;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{
    ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST,
};
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Buffer, ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext,
    ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader, D3D11_BIND_CONSTANT_BUFFER,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_BUFFER_DESC,
    D3D11_COMPARISON_NEVER, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_SAMPLER_DESC,
    D3D11_TEXTURE2D_DESC, D3D11_TEXTURE_ADDRESS_CLAMP, D3D11_USAGE_DEFAULT,
    D3D11_VIEWPORT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};

/// One glass surface in client pixels. `alpha` is the fade
/// (slide/fade animation progress), `frost` 1 = regular
/// (frostier) glass for sidebar/menus, 0 = clear controls.
#[derive(Clone, Copy)]
pub struct GlassSurface {
    pub rect: Rect,
    pub radius: f32,
    pub alpha: f32,
    pub frost: f32,
}

const MAX_SURFACES: usize = 8;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct GlassCb {
    rects: [[f32; 4]; MAX_SURFACES],
    params: [[f32; 4]; MAX_SURFACES], // radius, alpha, frost, -
    misc: [f32; 4],                   // size.x, size.y, unit, tint_alpha
    misc2: [f32; 4],                  // small_w, small_h, blur_dir.x, blur_dir.y
}

const HLSL: &str = r#"
cbuffer GlassCB : register(b0) {
    float4 rects[8];
    float4 params[8];
    float4 misc;
    float4 misc2;
};
Texture2D tex0 : register(t0);
Texture2D tex1 : register(t1);
SamplerState samp : register(s0);

struct VSOut { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
VSOut VSMain(uint id : SV_VertexID) {
    VSOut o;
    o.uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(o.uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    return o;
}

// Pass 1: downscale to ~270 rows, box filter with bilinear
// taps (plugin pass 1, same tap count rule).
float4 PSDown(VSOut i) : SV_Target {
    int n = clamp(int(ceil(misc.y / 540.0)), 1, 8);
    float2 pt = 1.0 / misc.xy;
    float4 sum = 0.0;
    for (int y = 0; y < n; y++) {
        for (int x = 0; x < n; x++) {
            float2 o = (float2(x, y) - 0.5 * float(n - 1)) * 2.0;
            sum += tex0.Sample(samp, i.uv + o * pt);
        }
    }
    return sum / float(n * n);
}

// Pass 2/3: separable Gaussian, sigma 3 texels at small res
// (plugin weights/offsets verbatim), direction in misc2.zw.
float4 PSBlur(VSOut i) : SV_Target {
    const float w[6] = {0.13304, 0.23238, 0.13539, 0.05118, 0.01254, 0.00199};
    const float o[6] = {0.0, 1.4584, 3.4040, 5.3518, 7.3029, 9.2582};
    float4 c = tex0.Sample(samp, i.uv) * w[0];
    for (int k = 1; k < 6; k++) {
        float2 d = misc2.zw * o[k];
        c += (tex0.Sample(samp, i.uv + d) + tex0.Sample(samp, i.uv - d)) * w[k];
    }
    return c;
}

// Signed distance (px) to a rounded rect (plugin mzg_box).
float box_sdf(float2 p, float4 r, float rad) {
    float2 half_size = 0.5 * r.zw;
    float2 q = abs(p - (r.xy + half_size)) - half_size + rad;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - rad;
}
float sdf_a(float2 p, out float a, out float f) {
    float d = 1e6;
    a = 1.0; f = 0.0;
    for (int k = 0; k < 8; k++) {
        if (rects[k].z > 0.0) {
            float kd = box_sdf(p, rects[k], params[k].x);
            if (kd < d) { d = kd; a = params[k].y; f = params[k].z; }
        }
    }
    return d;
}
float sdf(float2 p) { float a, f; return sdf_a(p, a, f); }

// Pass 4: composite (plugin hook, same constants).
float4 PSComp(VSOut i) : SV_Target {
    const float3 luma = float3(0.2126, 0.7152, 0.0722);
    float4 c = tex0.Sample(samp, i.uv);
    float2 p = i.uv * misc.xy;
    float u = max(misc.z, 0.25);
    float alpha, frost;
    float d = sdf_a(p, alpha, frost);
    if (d > 48.0 * u) return c;
    if (d > 0.0) {
        // Soft shadow cast below the glass.
        float sa, sf;
        float ds = max(sdf_a(p - float2(0.0, 8.0 * u), sa, sf), 0.0) / (18.0 * u);
        float under = dot(tex1.Sample(samp, i.uv).rgb, luma);
        float k = sa * lerp(0.05, 0.13, smoothstep(0.15, 0.85, under));
        c.rgb *= 1.0 - k * exp(-0.5 * ds * ds);
        if (d >= 0.5) return c;
    }
    // Outward normal of the nearest edge.
    float2 n = float2(sdf(p + float2(1, 0)) - sdf(p - float2(1, 0)),
                      sdf(p + float2(0, 1)) - sdf(p - float2(0, 1)));
    n = dot(n, n) > 1e-8 ? normalize(n) : float2(0.0, -1.0);
    // Lens edge: bend grows toward the rim, middle stays true.
    float e = clamp(1.0 + min(d, 0.0) / (20.0 * u), 0.0, 1.0);
    float slope = e / sqrt(max(1.0 - e * e, 0.05));
    float bend = alpha * 3.2 * u * slope;
    float2 q = clamp((p - n * bend) / misc.xy, 0.0, 1.0);
    float3 g = tex1.Sample(samp, q).rgb;
    if (frost > 0.0) {
        float3 ring = 0.0;
        float2 pt = 1.0 / misc2.xy;
        for (int k = 0; k < 8; k++) {
            float an = 0.7854 * float(k) + 0.3927;
            ring += tex1.Sample(samp, q + float2(cos(an), sin(an)) * 4.5 * pt).rgb;
        }
        g = lerp(g, (g + ring) / 9.0, frost);
    }
    // Vibrancy, then legibility tone (bright picture -> deeper
    // glass, dark -> faint lift), rim darkening.
    float l = dot(g, luma);
    g = clamp(lerp(float3(l, l, l), g, 1.35), 0.0, 1.0);
    float2 o = 10.0 / misc2.xy;
    float under = dot(tex1.Sample(samp, q).rgb
        + tex1.Sample(samp, q + float2(o.x, 0)).rgb
        + tex1.Sample(samp, q - float2(o.x, 0)).rgb
        + tex1.Sample(samp, q + float2(0, o.y)).rgb
        + tex1.Sample(samp, q - float2(0, o.y)).rgb, luma) / 5.0;
    g = g * (1.0 - 0.52 * smoothstep(0.30, 1.0, under)) + 0.035 * (1.0 - under);
    g *= 1.0 - alpha * 0.20 * e * e;
    // Directional rim light: upper-left key, lower-right return.
    float f = dot(n, float2(-0.6, -0.8));
    float lit = 0.25 + 0.75 * pow(max(f, 0.0), 2.0) + 0.45 * pow(max(-f, 0.0), 2.0);
    float line = exp(-2.0 * (d + 0.8) * (d + 0.8));
    g += alpha * lit * (1.05 * line + 0.10 * e * e * e);
    // Tint layer (plugin draws #17181C above the shader with
    // libass; ours is folded in, alpha from the slider).
    g = lerp(g, float3(0x17, 0x18, 0x1C) / 255.0, misc.w);
    float m = clamp(0.5 - d, 0.0, 1.0) * alpha;
    return float4(lerp(c.rgb, g, m), c.a);
}
"#;

struct Tex {
    tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
    srv: ID3D11ShaderResourceView,
}

pub struct GlassShader {
    vs: ID3D11VertexShader,
    ps_down: ID3D11PixelShader,
    ps_blur: ID3D11PixelShader,
    ps_comp: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    cb: ID3D11Buffer,
    video: Option<Tex>,
    small_a: Option<Tex>,
    small_b: Option<Tex>,
    size: (u32, u32),
    small_size: (u32, u32),
    failed: bool,
    log_path: std::path::PathBuf,
}

fn compile(entry: &str, target: &str, log_path: &std::path::Path) -> Option<ID3DBlob> {
    let entry_c = std::ffi::CString::new(entry).ok()?;
    let target_c = std::ffi::CString::new(target).ok()?;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let r = unsafe {
        D3DCompile(
            HLSL.as_ptr() as *const std::ffi::c_void,
            HLSL.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry_c.as_ptr() as *const u8),
            PCSTR(target_c.as_ptr() as *const u8),
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = r {
        let msg = errors
            .map(|b| unsafe {
                let p = b.GetBufferPointer() as *const u8;
                let n = b.GetBufferSize();
                String::from_utf8_lossy(std::slice::from_raw_parts(p, n)).into_owned()
            })
            .unwrap_or_default();
        crate::glass::append_log(
            log_path,
            &format!("glass shader compile {entry} failed: {e} {msg}"),
        );
        return None;
    }
    code
}

fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(
            blob.GetBufferPointer() as *const u8,
            blob.GetBufferSize(),
        )
    }
}

fn make_tex(device: &ID3D11Device, w: u32, h: u32) -> Option<Tex> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w.max(2),
        Height: h.max(2),
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    unsafe {
        let mut tex: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex)).ok()?;
        let tex = tex?;
        let mut rtv: Option<ID3D11RenderTargetView> = None;
        device
            .CreateRenderTargetView(&tex, None, Some(&mut rtv))
            .ok()?;
        let mut srv: Option<ID3D11ShaderResourceView> = None;
        device
            .CreateShaderResourceView(&tex, None, Some(&mut srv))
            .ok()?;
        Some(Tex { tex, rtv: rtv?, srv: srv? })
    }
}

impl GlassShader {
    /// Compile shaders + create state. None on any failure
    /// (caller falls back to the D2D backdrop path).
    pub fn new(device: &ID3D11Device, log_path: std::path::PathBuf) -> Option<Self> {
        unsafe {
            let vs_blob = compile("VSMain", "vs_5_0", &log_path)?;
            let mut vs: Option<ID3D11VertexShader> = None;
            device
                .CreateVertexShader(blob_bytes(&vs_blob), None, Some(&mut vs))
                .ok()?;
            let make_ps = |entry: &str| -> Option<ID3D11PixelShader> {
                let blob = compile(entry, "ps_5_0", &log_path)?;
                let mut ps: Option<ID3D11PixelShader> = None;
                device
                    .CreatePixelShader(blob_bytes(&blob), None, Some(&mut ps))
                    .ok()?;
                ps
            };
            let ps_down = make_ps("PSDown")?;
            let ps_blur = make_ps("PSBlur")?;
            let ps_comp = make_ps("PSComp")?;
            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut sampler: Option<ID3D11SamplerState> = None;
            device
                .CreateSamplerState(&sampler_desc, Some(&mut sampler))
                .ok()?;
            let cb_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<GlassCb>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                CPUAccessFlags: 0,
                MiscFlags: 0,
                StructureByteStride: 0,
            };
            let mut cb: Option<ID3D11Buffer> = None;
            device.CreateBuffer(&cb_desc, None, Some(&mut cb)).ok()?;
            crate::glass::append_log(&log_path, "glass shader: compiled (4 passes)");
            Some(Self {
                vs: vs?,
                ps_down,
                ps_blur,
                ps_comp,
                sampler: sampler?,
                cb: cb?,
                video: None,
                small_a: None,
                small_b: None,
                size: (0, 0),
                small_size: (0, 0),
                failed: false,
                log_path,
            })
        }
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Ensure offscreen textures match the client size.
    /// Returns the video texture mpv should render into.
    pub fn ensure(&mut self, device: &ID3D11Device, w: u32, h: u32) -> Option<&ID3D11Texture2D> {
        if self.failed || w < 8 || h < 8 {
            return None;
        }
        if self.size != (w, h) || self.video.is_none() {
            let small = ui::glass_small_size(w, h);
            self.video = make_tex(device, w, h);
            self.small_a = make_tex(device, small.0, small.1);
            self.small_b = make_tex(device, small.0, small.1);
            self.size = (w, h);
            self.small_size = small;
            if self.video.is_none() || self.small_a.is_none() || self.small_b.is_none() {
                self.fail("texture creation failed");
                return None;
            }
        }
        self.video.as_ref().map(|t| &t.tex)
    }

    fn fail(&mut self, why: &str) {
        if !self.failed {
            self.failed = true;
            crate::glass::append_log(
                &self.log_path,
                &format!("glass shader: {why}; falling back to backdrop capture"),
            );
        }
    }

    /// Run the four passes: video texture -> back buffer with
    /// glass composited. `unit` is layout px per UI unit
    /// (scale), `tint_alpha` from the opacity slider.
    pub fn run(
        &mut self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        back_buffer: &ID3D11Texture2D,
        surfaces: &[GlassSurface],
        unit: f32,
        tint_alpha: f32,
    ) -> bool {
        if self.failed {
            return false;
        }
        let (Some(video), Some(small_a), Some(small_b)) =
            (&self.video, &self.small_a, &self.small_b)
        else {
            self.fail("run before ensure");
            return false;
        };
        let (w, h) = self.size;
        let (sw, sh) = self.small_size;
        let mut cb = GlassCb::default();
        for (i, s) in surfaces.iter().take(MAX_SURFACES).enumerate() {
            cb.rects[i] = [s.rect.x, s.rect.y, s.rect.w, s.rect.h];
            cb.params[i] = [s.radius, s.alpha.clamp(0.0, 1.0), s.frost, 0.0];
        }
        cb.misc = [w as f32, h as f32, unit.max(0.25), tint_alpha.clamp(0.0, 1.0)];
        unsafe {
            let mut bb_rtv: Option<ID3D11RenderTargetView> = None;
            if device
                .CreateRenderTargetView(back_buffer, None, Some(&mut bb_rtv))
                .is_err()
            {
                self.fail("back buffer RTV failed");
                return false;
            }
            let Some(bb_rtv) = bb_rtv else {
                self.fail("back buffer RTV empty");
                return false;
            };
            // Clean state: mpv/D2D leave their own behind.
            ctx.OMSetBlendState(None::<&windows::Win32::Graphics::Direct3D11::ID3D11BlendState>, None, 0xFFFF_FFFF);
            ctx.OMSetDepthStencilState(None::<&windows::Win32::Graphics::Direct3D11::ID3D11DepthStencilState>, 0);
            ctx.RSSetState(None::<&windows::Win32::Graphics::Direct3D11::ID3D11RasterizerState>);
            ctx.IASetInputLayout(None);
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));

            let pass = |ps: &ID3D11PixelShader,
                        rt: &ID3D11RenderTargetView,
                        srvs: &[Option<ID3D11ShaderResourceView>],
                        vw: u32,
                        vh: u32,
                        cb: &GlassCb| {
                ctx.UpdateSubresource(
                    &self.cb,
                    0,
                    None,
                    cb as *const GlassCb as *const std::ffi::c_void,
                    std::mem::size_of::<GlassCb>() as u32,
                    0,
                );
                ctx.OMSetRenderTargets(Some(&[Some(rt.clone())]), None::<&ID3D11DepthStencilView>);
                ctx.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    TopLeftX: 0.0,
                    TopLeftY: 0.0,
                    Width: vw as f32,
                    Height: vh as f32,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                }]));
                ctx.PSSetShader(ps, None);
                ctx.PSSetShaderResources(0, Some(srvs));
                ctx.Draw(3, 0);
                // Unbind before the texture becomes a target.
                ctx.PSSetShaderResources(0, Some(&[None, None]));
                ctx.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
            };

            // 1) Downscale video -> small_a.
            cb.misc2 = [sw as f32, sh as f32, 0.0, 0.0];
            pass(&self.ps_down, &small_a.rtv, &[Some(video.srv.clone())], sw, sh, &cb);
            // 2) Horizontal blur small_a -> small_b.
            cb.misc2 = [sw as f32, sh as f32, 1.0 / sw as f32, 0.0];
            pass(&self.ps_blur, &small_b.rtv, &[Some(small_a.srv.clone())], sw, sh, &cb);
            // 3) Vertical blur small_b -> small_a.
            cb.misc2 = [sw as f32, sh as f32, 0.0, 1.0 / sh as f32];
            pass(&self.ps_blur, &small_a.rtv, &[Some(small_b.srv.clone())], sw, sh, &cb);
            // 4) Composite video + blurred glass -> back buffer.
            cb.misc2 = [sw as f32, sh as f32, 0.0, 0.0];
            pass(
                &self.ps_comp,
                &bb_rtv,
                &[Some(video.srv.clone()), Some(small_a.srv.clone())],
                w,
                h,
                &cb,
            );
            // Leave no state behind for mpv/D2D.
            ctx.VSSetShader(None, None);
            ctx.PSSetShader(None, None);
            ctx.PSSetConstantBuffers(0, Some(&[None]));
            ctx.PSSetSamplers(0, Some(&[None]));
        }
        true
    }

    /// Copy the offscreen video frame to the back buffer
    /// (fallback if a pass fails after mpv rendered offscreen).
    pub fn blit_to(&self, ctx: &ID3D11DeviceContext, back_buffer: &ID3D11Texture2D) {
        if let Some(video) = &self.video {
            unsafe { ctx.CopyResource(back_buffer, &video.tex) };
        }
    }
}
