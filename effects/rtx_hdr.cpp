#include <d3d11_4.h>
#include <wrl/client.h>
#include <memory>
#include <new>

using Microsoft::WRL::ComPtr;
struct HdrProcessor {
    ComPtr<ID3D11VideoContext1> context;
    ComPtr<ID3D11VideoProcessor> processor;
    ComPtr<ID3D11VideoProcessorInputView> input;
    ComPtr<ID3D11VideoProcessorOutputView> output;
    UINT frame = 0;
};

// The NVIDIA TrueHDR driver extension and its capability query are also used by Chromium.
static constexpr GUID TrueHdr = {0xfdd62bb4,0x620b,0x4fd7,{0x9a,0xb3,0x1e,0x59,0xd0,0xd5,0x44,0xb3}};
extern "C" HRESULT vice_hdr_open(ID3D11Device* device, ID3D11DeviceContext* immediate,
    ID3D11Texture2D* source, ID3D11Texture2D* target, UINT enable, HdrProcessor** result) {
    *result = nullptr;
    std::unique_ptr<HdrProcessor> hdr(new(std::nothrow) HdrProcessor());
    if (!hdr) return E_OUTOFMEMORY;
    ComPtr<ID3D11VideoDevice> video;
    HRESULT hr = device->QueryInterface(IID_PPV_ARGS(&video));
    if (FAILED(hr)) return hr;
    hr = immediate->QueryInterface(IID_PPV_ARGS(&hdr->context));
    if (FAILED(hr)) return hr;
    D3D11_TEXTURE2D_DESC tex{};
    source->GetDesc(&tex);
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC content{};
    content.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
    content.InputFrameRate = content.OutputFrameRate = {90,1};
    content.InputWidth = content.OutputWidth = tex.Width;
    content.InputHeight = content.OutputHeight = tex.Height;
    content.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
    ComPtr<ID3D11VideoProcessorEnumerator> formats;
    hr = video->CreateVideoProcessorEnumerator(&content,&formats);
    if (FAILED(hr)) return hr;
    hr = video->CreateVideoProcessor(formats.Get(),0,&hdr->processor);
    if (FAILED(hr)) return hr;
    auto ctx = hdr->context.Get();
    auto proc = hdr->processor.Get();
    UINT capability = 0;
    hr = ctx->VideoProcessorGetStreamExtension(proc,0,&TrueHdr,sizeof(capability),&capability);
    if (FAILED(hr) || capability != 1) return DXGI_ERROR_UNSUPPORTED;
    ctx->VideoProcessorSetStreamFrameFormat(proc,0,D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
    ctx->VideoProcessorSetStreamColorSpace1(proc,0,DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
    ctx->VideoProcessorSetOutputColorSpace1(proc,DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
    UINT request[] = {4,3,enable};
    hr = ctx->VideoProcessorSetStreamExtension(proc,0,&TrueHdr,sizeof(request),request);
    if (hr != S_OK) return FAILED(hr) ? hr : DXGI_ERROR_UNSUPPORTED;
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC in{};
    in.ViewDimension=D3D11_VPIV_DIMENSION_TEXTURE2D;
    hr=video->CreateVideoProcessorInputView(source,formats.Get(),&in,&hdr->input);
    if (FAILED(hr)) return hr;
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out{};
    out.ViewDimension=D3D11_VPOV_DIMENSION_TEXTURE2D;
    hr=video->CreateVideoProcessorOutputView(target,formats.Get(),&out,&hdr->output);
    if (FAILED(hr)) return hr;
    *result=hdr.release();
    return S_OK;
}
extern "C" HRESULT vice_hdr_render(HdrProcessor* hdr) {
    D3D11_VIDEO_PROCESSOR_STREAM stream{};
    stream.Enable=TRUE;
    stream.pInputSurface=hdr->input.Get();
    return hdr->context->VideoProcessorBlt(hdr->processor.Get(),hdr->output.Get(),hdr->frame++,1,&stream);
}
extern "C" void vice_hdr_close(HdrProcessor* hdr) {delete hdr;}
