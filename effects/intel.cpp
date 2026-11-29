#include "bridge.h"
#include <DirectXMath.h>
#include <xell/xell_d3d12.h>
#include <xess_fg/xefg_swapchain_d3d12.h>
#include <algorithm>
#include <cstring>

namespace {
void intelCheck(int result, const char *call) {
    if (result < 0)
        throw std::runtime_error(std::string(call) + " returned " + std::to_string(result));
}
struct Xe final : Provider {
    Module ll, fg;
#define ENTRY(mod, fn) decltype(&::fn) fn = mod.symbol<decltype(&::fn)>(#fn)
    ENTRY(ll, xellD3D12CreateContext);
    ENTRY(ll, xellDestroyContext);
    ENTRY(ll, xellSetSleepMode);
    ENTRY(ll, xellSleep);
    ENTRY(ll, xellAddMarkerData);
    ENTRY(fg, xefgSwapChainD3D12CreateContext);
    ENTRY(fg, xefgSwapChainDestroy);
    ENTRY(fg, xefgSwapChainSetUiCompositionState);
    ENTRY(fg, xefgSwapChainSetLoggingCallback);
    ENTRY(fg, xefgSwapChainSetLatencyReduction);
    ENTRY(fg, xefgSwapChainD3D12InitFromSwapChainDesc);
    ENTRY(fg, xefgSwapChainD3D12GetSwapChainPtr);
    ENTRY(fg, xefgSwapChainSetEnabled);
    ENTRY(fg, xefgSwapChainTagFrameConstants);
    ENTRY(fg, xefgSwapChainD3D12TagFrameResource);
    ENTRY(fg, xefgSwapChainSetPresentId);
    ENTRY(fg, xefgSwapChainGetLastPresentStatus);
#undef ENTRY
    xell_context_handle_t latency{};
    xefg_swapchain_handle_t context{};
    ComPtr<IDXGISwapChain3> swap;
    HWND child{};
    RECT bounds{};
    uint32_t id{};
    bool enabled{}, warmup{}, composing{};
    Xe(Bridge &b) : ll(b.directory / L"libxell.dll"), fg(b.directory / L"libxess_fg.dll") {}
    void resize(Bridge &b) {
        RECT r{};
        GetClientRect(b.parent, &r);
        if (EqualRect(&bounds, &r))
            return;
        bounds = r;
        const double scale = std::min(double(r.right) / b.width, double(r.bottom) / b.height);
        int w = int(b.width * scale), h = int(b.height * scale);
        SetWindowPos(child, nullptr, (r.right - w) / 2, (r.bottom - h) / 2, w, h,
                     SWP_NOACTIVATE | SWP_NOZORDER);
    }
    void init(Bridge &b) {
        intelCheck(xefgSwapChainD3D12CreateContext(b.device.Get(), &context),
                   "XeSS-FG adapter check");
        intelCheck(xefgSwapChainSetLoggingCallback(
                       context, XEFG_SWAPCHAIN_LOGGING_LEVEL_WARNING,
                       [](const char *msg, xefg_swapchain_logging_level_t, void *) {
                           std::fprintf(stderr, "XeSS: %s\n", msg);
                       },
                       nullptr),
                   "Set XeSS diagnostics");
        intelCheck(xellD3D12CreateContext(b.device.Get(), &latency), "XeLL adapter check");
        xell_sleep_params_t sleep{};
        sleep.bLowLatencyMode = 1;
        intelCheck(xellSetSleepMode(latency, &sleep), "Enable XeLL");
        intelCheck(xefgSwapChainSetLatencyReduction(context, latency), "Connect XeLL");
        child = CreateWindowExW(WS_EX_NOPARENTNOTIFY, L"STATIC", L"", WS_CHILD | WS_DISABLED, 0, 0,
                                1, 1, b.parent, nullptr, GetModuleHandleW(nullptr), nullptr);
        if (!child)
            fail("Create XeSS preview", GetLastError());
        resize(b);
        ComPtr<IDXGIFactory2> factory;
        check(CreateDXGIFactory2(0, IID_PPV_ARGS(&factory)), "Create XeSS DXGI factory");
        DXGI_SWAP_CHAIN_DESC1 desc{};
        desc.Width = b.width;
        desc.Height = b.height;
        desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
        desc.SampleDesc.Count = 1;
        desc.BufferCount = 3;
        desc.BufferUsage = DXGI_USAGE_RENDER_TARGET_OUTPUT;
        desc.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
        desc.Scaling = DXGI_SCALING_STRETCH;
        xefg_swapchain_d3d12_init_params_t p{};
        p.maxInterpolatedFrames = 1;
        p.uiMode = XEFG_SWAPCHAIN_UI_MODE_AUTO;
        p.initFlags = XEFG_SWAPCHAIN_INIT_FLAG_HIGH_RES_MV;
        intelCheck(xefgSwapChainD3D12InitFromSwapChainDesc(context, child, &desc, nullptr,
                                                           b.queue.Get(), factory.Get(), &p),
                   "Initialize XeSS-FG presentation");
        intelCheck(xefgSwapChainD3D12GetSwapChainPtr(context, IID_PPV_ARGS(&swap)),
                   "Get XeSS-FG swap chain");
        intelCheck(xefgSwapChainSetUiCompositionState(context,
                                                      XEFG_SWAPCHAIN_UI_COMPOSITION_STATE_DISABLED),
                   "Disable XeSS UI composition");
        ShowWindow(child, SW_SHOWNA);
    }
    ~Xe() override {
        swap.Reset();
        if (context)
            xefgSwapChainDestroy(context);
        if (latency)
            xellDestroyContext(latency);
        if (child)
            DestroyWindow(child);
    }
    void marker(xell_latency_marker_type_t m) {
        intelCheck(xellAddMarkerData(latency, id, m), "XeLL frame marker");
    }
    void record(Bridge &b, bool reset, float ms) override {
        resize(b);
        ++id;
        const bool split = b.referenceBox.back != 0;
        if (split != composing) {
            intelCheck(xefgSwapChainSetUiCompositionState(context,
                split ? XEFG_SWAPCHAIN_UI_COMPOSITION_STATE_ENABLED : XEFG_SWAPCHAIN_UI_COMPOSITION_STATE_DISABLED),
                "Set XeSS comparison composition");
            composing = split;
            reset = true;
        }
        warmup = b.interpolate && !enabled;
        if (enabled != b.interpolate) {
            intelCheck(xefgSwapChainSetEnabled(context, b.interpolate), "Enable XeSS-FG");
            enabled = b.interpolate;
        }
        intelCheck(xellSleep(latency, id), "XeLL sleep");
        marker(XELL_SIMULATION_START);
        xefg_swapchain_frame_constant_data_t constants{};
        constants.viewMatrix[0] = constants.viewMatrix[5] = constants.viewMatrix[10] =
            constants.viewMatrix[15] = 1;
        DirectX::XMFLOAT4X4 proj;
        DirectX::XMStoreFloat4x4(&proj, DirectX::XMMatrixPerspectiveFovLH(
                                            1.0472f, float(b.width) / b.height, 0.1f, 1000.f));
        std::memcpy(constants.projectionMatrix, &proj, sizeof(proj));
        constants.resetHistory = reset;
        constants.motionVectorScaleX = constants.motionVectorScaleY = 1;
        constants.frameRenderTime = ms;
        marker(XELL_SIMULATION_END);
        marker(XELL_RENDERSUBMIT_START);
        intelCheck(xefgSwapChainTagFrameConstants(context, id, &constants),
                   "Tag XeSS-FG constants");
        auto tag = [&](xefg_swapchain_resource_type_t kind, ID3D12Resource *image) {
            xefg_swapchain_d3d12_resource_data_t p{};
            p.type = kind;
            p.validity = XEFG_SWAPCHAIN_RV_ONLY_NOW;
            p.resourceSize = {b.width, b.height};
            p.pResource = image;
            p.incomingState = D3D12_RESOURCE_STATE_COPY_SOURCE;
            b.transition(image, D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_SOURCE);
            intelCheck(xefgSwapChainD3D12TagFrameResource(context, b.list.Get(), id, &p),
                       "Tag XeSS-FG capture resource");
            b.transition(image, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON);
        };
        tag(XEFG_SWAPCHAIN_RES_DEPTH, b.depth.gpu.Get());
        tag(XEFG_SWAPCHAIN_RES_MOTION_VECTOR, b.motion.gpu.Get());
        if (composing) {
            // The source half is an opaque UI layer at capture cadence. Interpolation sees
            // the whole processed scene, with no discontinuity at the comparison boundary.
            tag(XEFG_SWAPCHAIN_RES_HUDLESS_COLOR, b.color.gpu.Get());
            tag(XEFG_SWAPCHAIN_RES_UI, b.output.gpu.Get());
        }
        ComPtr<ID3D12Resource> back;
        check(swap->GetBuffer(swap->GetCurrentBackBufferIndex(), IID_PPV_ARGS(&back)),
              "XeSS back buffer");
        b.transition(back.Get(), D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST);
        b.list->CopyResource(back.Get(), b.color.gpu.Get());
        if (composing) {
            D3D12_TEXTURE_COPY_LOCATION dst{}, src{};
            dst.pResource = back.Get();
            src.pResource = b.output.gpu.Get();
            dst.Type = src.Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX;
            b.transition(src.pResource,D3D12_RESOURCE_STATE_COMMON,D3D12_RESOURCE_STATE_COPY_SOURCE);
            b.list->CopyTextureRegion(&dst, b.referenceBox.left, b.referenceBox.top, 0, &src,
                                      &b.referenceBox);
            b.transition(src.pResource, D3D12_RESOURCE_STATE_COPY_SOURCE,
                         D3D12_RESOURCE_STATE_COMMON);
        }
        b.transition(back.Get(), D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT);
        intelCheck(xefgSwapChainSetPresentId(context, id), "Set XeSS present ID");
    }
    int present(Bridge &, bool, bool vsync) override {
        marker(XELL_RENDERSUBMIT_END);
        marker(XELL_PRESENT_START);
        check(swap->Present(vsync ? 1 : 0, 0), "XeSS-FG Present");
        marker(XELL_PRESENT_END);
        xefg_swapchain_present_status_t status{};
        intelCheck(xefgSwapChainGetLastPresentStatus(context, &status), "Query XeSS-FG output");
        // The first enabled present after a gap can lack a previous resource set.
        if (enabled &&
            !(warmup && status.framesPresented == 1 &&
              status.frameGenResult == XEFG_SWAPCHAIN_RESULT_ERROR_MISMATCH_INPUT_RESOURCES))
            intelCheck(status.frameGenResult, "XeSS-FG interpolation");
        return int(status.framesPresented);
    }
};
} // namespace
std::unique_ptr<Provider> makeIntel(Bridge &b) {
    auto xe = std::make_unique<Xe>(b);
    xe->init(b);
    return xe;
}
