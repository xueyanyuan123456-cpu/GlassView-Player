# libmpv kernel pin: 0.42.0

Policy (2026-12-24): the kernel is pinned to mpv **0.42.0**. No automatic
updates. Updating is a manual, deliberate step by the maintainer.

## Locked artifact

Official mpv release asset (LGPL build, x86_64):

- URL: https://github.com/mpv-player/mpv/releases/download/v0.42.0/libmpv-v0.42.0-x86_64-w64-mingw32-lgpl.zip
- Zip size: 56,277,779 bytes
- Zip SHA256: `8e5f77430efc53ef175804ba6618527e3af0448a0dcabf04d3cc72659d1a6fce`
  (matches the digest published on the GitHub release)
- `libmpv-2.dll` size: 125,790,720 bytes
- `libmpv-2.dll` SHA256: `94fb87247732c59915cd59808bc582e843a71c22214b7b6c1e5563aa8149cef4`

The GPL variant (`...-gpl.zip`, DLL 159,640,576 bytes) was checked and not
chosen: larger, and the extra GPL components are not needed for playback.
The LGPL DLL contains `amf_frc` and `d3d11va` (verified by string scan).

The DLL is **never committed to git** (`.gitignore` covers `*.dll`).
CI downloads the locked zip, verifies both hashes, and packs the DLL next
to the executable. See `scripts/fetch-libmpv.ps1`.

## D3D11 render API (verified against v0.42.0 headers)

Headers: `include/mpv/client.h`, `render.h`, `render_d3d11.h`,
`render_gl.h`, `stream_cb.h`. Client API version **2.6**.

- Create: `mpv_render_context_create()` with params
  `MPV_RENDER_PARAM_API_TYPE = "d3d11"` (`MPV_RENDER_API_TYPE_D3D11`) and
  `MPV_RENDER_PARAM_D3D11_INIT_PARAMS = 21` pointing to
  `mpv_d3d11_init_params { void *device }` (`ID3D11Device*`; libmpv adds
  its own reference).
- Render: `mpv_render_context_render()` with
  `MPV_RENDER_PARAM_D3D11_FBO = 22` pointing to
  `mpv_d3d11_fbo { void *tex }` (`ID3D11Texture2D*` on the same device,
  `D3D11_BIND_RENDER_TARGET`, `USAGE_DEFAULT`, no MSAA / array / mips;
  BGRA8, RGBA8, RGB10A2, RGBA16F supported; sRGB formats not supported).
  We render straight into the composition swap chain's back buffer.
- `mpv_render_param { enum type; void *data }`, arrays terminated by
  `type == 0` (`MPV_RENDER_PARAM_INVALID`).
- Frame notification: `mpv_render_context_set_update_callback()`, then
  `mpv_render_context_update()` returning `MPV_RENDER_UPDATE_FRAME (1)`;
  after presenting, call `mpv_render_context_report_swap()`.

Differences vs the OpenGL backend (`render_gl.h`):

- No per-thread implicit context: any thread may call the render API, but
  other threads must not use the immediate context concurrently.
- mpv renders on the device's immediate context and does **not** restore
  D3D11 state; the shell must set its own state after each render call.
  Unused stages (geometry/hull/domain) must be at `ClearState()` defaults.
- Hardware decoding: `d3d11va` decodes on the same device from mpv's
  decoder thread; mpv enables multithread protection. Do **not** create
  the device with `D3D11_CREATE_DEVICE_SINGLETHREADED` (only copy-back
  `d3d11va-copy` would work then).
- `amf_frc` requires D3D11 input: `--hwdec=d3d11va` plus
  `--d3d11va-zero-copy=yes` (recommended), filter `vf=amf_frc=profile=...`.
