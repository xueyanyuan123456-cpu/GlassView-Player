//! Liquid-glass composite, one small pass per panel. The technique
//! (rounded-rect SDF, lens refraction at the rim, vibrancy,
//! brightness-aware dimming, directional rim light) follows the
//! glass shader of ModernGlass / ModernZ (LGPL-2.1,
//! github.com/Demetter/ModernGlass), rewritten in HLSL.
//! The input is the already-blurred 270-row video backdrop, so
//! the cost scales with panel area, not with the video size.
//! Any failure returns None and glass.rs keeps the old material.

use std::collections::HashMap;
use windows::core::{s, Interface};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap1, ID2D1DeviceContext, D2D1_BITMAP_OPTIONS, D2D1_BITMAP_PROPERTIES1,
};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISurface;

const HLSL: &str = include_str!("glass.hlsl");

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GlassParams {
    /// Panel rect in window pixels: x, y, w, h.
    pub client: [f32; 4],
    /// Glass shape inside the panel: x, y, w, h.
    pub shape: [f32; 4],
    /// Video frame width/height, corner radius, UI scale.
    pub frame_radius_unit: [f32; 4],
    /// Tint opacity, frost 0/1, refraction, dispersion.
    pub look: [f32; 4],
    /// build-new 103 tuning uniform (tuning::glass_uniform).
    pub tune: [[f32; 4]; 9],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MorphParams {
    pub pop_box: [f32; 4],
    pub src_box: [f32; 4],
    pub radii_field: [f32; 4],
    pub content_look: [f32; 4],
    pub content_size: [f32; 4],
    /// Whole-shape alpha, knob count, unused.
    pub fade: [f32; 4],
    /// Knob circles in content px: cx, cy, radius, unused
    /// (build-new 44; settings toggles/sliders, max 8 today).
    pub knobs: [[f32; 4]; 12],
    /// build-new 104 tuning (tuning::morph_uniform).
    pub mtune: [[f32; 4]; 2],
    /// build-new 112: hover-glass row in content px (x,y,w,h),
    /// composited under the content text in PSMorph/PSPage so
    /// it shows during the animation without covering glyphs.
    pub hover_box: [f32; 4],
    /// alpha, corner radius px, white fill, white stroke.
    pub hover_look: [f32; 4],
}

/// A texture usable both by Direct2D (bitmap) and by the shader.
pub struct SharedTexture {
    pub bitmap: ID2D1Bitmap1,
    pub srv: ID3D11ShaderResourceView,
    /// Underlying texture, for CPU readback (dust appear capture).
    pub tex: ID3D11Texture2D,
    rtv: ID3D11RenderTargetView,
}

pub fn shared_texture(
    device: &ID3D11Device,
    d2d: &ID2D1DeviceContext,
    w: u32,
    h: u32,
    options: D2D1_BITMAP_OPTIONS,
) -> windows::core::Result<SharedTexture> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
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
        let mut tex = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.ok_or_else(windows::core::Error::empty)?;
        let mut srv = None;
        device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
        let mut rtv = None;
        device.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: options,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        let surface: IDXGISurface = tex.cast()?;
        let bitmap = d2d.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
        Ok(SharedTexture {
            tex,
            bitmap,
            srv: srv.ok_or_else(windows::core::Error::empty)?,
            rtv: rtv.ok_or_else(windows::core::Error::empty)?,
        })
    }
}

pub struct GlassFx {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    ps_magnifier: ID3D11PixelShader,
    /// None when it failed to build: only Apple mode is lost.
    ps_morph: Option<ID3D11PixelShader>,
    /// Settings page transition (build-new 45); None loses
    /// only that animation (old slide+fade fallback).
    ps_page: Option<ID3D11PixelShader>,
    /// Why the morph shader is missing, for app.log.
    pub morph_error: Option<String>,
    morph_constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    constants: ID3D11Buffer,
    /// Output textures by panel size.
    targets: HashMap<(u32, u32), SharedTexture>,
}

fn compile(entry: windows::core::PCSTR, target: windows::core::PCSTR) -> Result<ID3DBlob, String> {
    let mut code = None;
    let mut errors = None;
    let result = unsafe {
        D3DCompile(
            HLSL.as_ptr() as *const _,
            HLSL.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let detail = errors
            .map(|b: ID3DBlob| unsafe {
                let bytes = std::slice::from_raw_parts(
                    b.GetBufferPointer() as *const u8,
                    b.GetBufferSize(),
                );
                String::from_utf8_lossy(bytes).into_owned()
            })
            .unwrap_or_default();
        return Err(format!("{e} {detail}"));
    }
    code.ok_or_else(|| "no shader bytecode".to_string())
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize())
    }
}

impl GlassFx {
    pub fn new(device: &ID3D11Device) -> Result<Self, String> {
        let vs_code = compile(s!("VSMain"), s!("vs_4_0"))?;
        let ps_code = compile(s!("PSMain"), s!("ps_4_0"))?;
        let ps_mag_code = compile(s!("PSMagnifier"), s!("ps_4_0"))?;
        let ps_morph_code = compile(s!("PSMorph"), s!("ps_4_0"));
        let ps_page_code = compile(s!("PSPage"), s!("ps_4_0"));
        let err = |e: windows::core::Error| e.to_string();
        unsafe {
            let context = device.GetImmediateContext().map_err(err)?;
            let mut vs = None;
            device.CreateVertexShader(bytes(&vs_code), None, Some(&mut vs)).map_err(err)?;
            let mut ps = None;
            device.CreatePixelShader(bytes(&ps_code), None, Some(&mut ps)).map_err(err)?;
            let mut ps_magnifier = None;
            device.CreatePixelShader(bytes(&ps_mag_code), None, Some(&mut ps_magnifier)).map_err(err)?;
            let sampler_desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&sampler_desc, Some(&mut sampler)).map_err(err)?;
            let buffer_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<GlassParams>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut constants = None;
            device.CreateBuffer(&buffer_desc, None, Some(&mut constants)).map_err(err)?;
            let mut ps_morph = None;
            let morph_error = match &ps_morph_code {
                Ok(code) => device
                    .CreatePixelShader(bytes(code), None, Some(&mut ps_morph))
                    .err()
                    .map(|e| e.to_string()),
                Err(e) => Some(e.clone()),
            };
            let morph_desc = D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<MorphParams>() as u32,
                ..buffer_desc
            };
            let mut ps_page = None;
            if let Ok(code) = &ps_page_code {
                let _ = device.CreatePixelShader(bytes(code), None, Some(&mut ps_page));
            }
            let mut morph_constants = None;
            device.CreateBuffer(&morph_desc, None, Some(&mut morph_constants)).map_err(err)?;
            Ok(Self {
                ps_morph,
                ps_page,
                morph_error,
                morph_constants: morph_constants.ok_or("morph constants")?,
                device: device.clone(),
                context,
                vs: vs.ok_or("vertex shader")?,
                ps: ps.ok_or("pixel shader")?,
                ps_magnifier: ps_magnifier.ok_or("magnifier shader")?,
                sampler: sampler.ok_or("sampler")?,
                constants: constants.ok_or("constant buffer")?,
                targets: HashMap::new(),
            })
        }
    }

    /// One morph frame straight into `target` (w x h).
    /// `textures` = backdrop, sharp, popup content, icon.
    pub fn render_morph(
        &self,
        target: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        textures: [&ID3D11ShaderResourceView; 4],
        glass: &GlassParams,
        morph: &MorphParams,
    ) -> bool {
        self.render_morph_inner(target, w, h, textures, glass, morph, false)
    }

    /// One settings page-transition frame (build-new 45).
    /// `textures` = backdrop, sharp, old page, new page.
    pub fn render_page(
        &self,
        target: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        textures: [&ID3D11ShaderResourceView; 4],
        glass: &GlassParams,
        morph: &MorphParams,
    ) -> bool {
        self.render_morph_inner(target, w, h, textures, glass, morph, true)
    }

    fn render_morph_inner(
        &self,
        target: &ID3D11RenderTargetView,
        w: u32,
        h: u32,
        textures: [&ID3D11ShaderResourceView; 4],
        glass: &GlassParams,
        morph: &MorphParams,
        page: bool,
    ) -> bool {
        let ps = if page { &self.ps_page } else { &self.ps_morph };
        let Some(ps) = ps else { return false };
        let c = &self.context;
        unsafe {
            c.UpdateSubresource(&self.constants, 0, None, glass as *const _ as *const _, 0, 0);
            c.UpdateSubresource(&self.morph_constants, 0, None, morph as *const _ as *const _, 0, 0);
            c.ClearState();
            c.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vs, None);
            c.PSSetShader(ps, None);
            c.PSSetConstantBuffers(0, Some(&[
                Some(self.constants.clone()), Some(self.morph_constants.clone())]));
            c.PSSetShaderResources(0, Some(&textures.map(|t| Some(t.clone()))));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.Draw(3, 0);
            c.ClearState();
        }
        true
    }

    /// Render one panel's glass; the returned bitmap has the panel's
    /// pixel size. The caller must draw it and flush before the next
    /// call, because same-sized panels share a texture.
    pub fn render_magnifier(
        &mut self,
        d2d: &ID2D1DeviceContext,
        sharp: &ID3D11ShaderResourceView,
        params: &GlassParams,
    ) -> Option<ID2D1Bitmap1> {
        self.render_inner(d2d, sharp, sharp, params, true)
    }

    pub fn render(
        &mut self,
        d2d: &ID2D1DeviceContext,
        backdrop: &ID3D11ShaderResourceView,
        sharp: &ID3D11ShaderResourceView,
        params: &GlassParams,
    ) -> Option<ID2D1Bitmap1> {
        self.render_inner(d2d, backdrop, sharp, params, false)
    }

    fn render_inner(
        &mut self,
        d2d: &ID2D1DeviceContext,
        backdrop: &ID3D11ShaderResourceView,
        sharp: &ID3D11ShaderResourceView,
        params: &GlassParams,
        magnifier: bool,
    ) -> Option<ID2D1Bitmap1> {
        let w = params.client[2].ceil().max(1.0) as u32;
        let h = params.client[3].ceil().max(1.0) as u32;
        if !self.targets.contains_key(&(w, h)) {
            // Window resizing leaves stale sizes behind.
            if self.targets.len() >= 16 {
                self.targets.clear();
            }
            let target = shared_texture(&self.device, d2d, w, h, D2D1_BITMAP_OPTIONS(0)).ok()?;
            self.targets.insert((w, h), target);
        }
        let target = self.targets.get(&(w, h))?;
        let c = &self.context;
        unsafe {
            // Submit pending D2D work before using the shared context.
            d2d.Flush(None, None).ok()?;
            c.UpdateSubresource(&self.constants, 0, None, params as *const _ as *const _, 0, 0);
            // mpv and D2D share this context: set every stage we rely on.
            c.ClearState();
            c.OMSetRenderTargets(Some(&[Some(target.rtv.clone())]), None);
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: w as f32,
                Height: h as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vs, None);
            c.PSSetShader(if magnifier { &self.ps_magnifier } else { &self.ps }, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            c.PSSetShaderResources(0, Some(&[Some(backdrop.clone()), Some(sharp.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.Draw(3, 0);
            // Unbind so D2D can sample the output.
            c.ClearState();
        }
        Some(target.bitmap.clone())
    }
}
