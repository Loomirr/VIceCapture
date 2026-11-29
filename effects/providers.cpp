#include "bridge.h"
#include <api/include/dx12/ffx_api_dx12.h>
#include <api/include/ffx_api_loader.h>
#include <framegeneration/include/ffx_framegeneration.h>
#include <nvsdk_ngx_helpers_dlssg_d3d.h>
#include <DirectXMath.h>
#include <vector>
#include <cstring>

namespace {
void ffxCheck(ffxReturnCode_t r, const char *what) {
    if (r != 0)
        fail(what, r);
}
struct Fsr final : Provider {
    Module loader;
    ffxFunctions api{};
    ffxContext context{};
    ffxCreateBackendDX12Desc backend{};
    ffxCreateContextDescFrameGeneration create{};
    ffxOverrideVersion version{};
    uint64_t frameId{};
    explicit Fsr(Bridge &b) : loader(b.directory / L"amd_fidelityfx_loader_dx12.dll") {
        ffxLoadFunctions(&api, loader.handle);
        if (!api.CreateContext || !api.DestroyContext || !api.Query || !api.Configure ||
            !api.Dispatch)
            throw std::runtime_error("Incomplete FidelityFX SDK runtime");
        backend.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12;
        backend.device = b.device.Get();
        create.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION;
        create.displaySize = create.maxRenderSize = {b.width, b.height};
        create.backBufferFormat = FFX_API_SURFACE_FORMAT_R8G8B8A8_UNORM;
        create.flags = FFX_FRAMEGENERATION_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS;
        ffxQueryDescGetVersions q{};
        q.header.type = FFX_API_QUERY_DESC_TYPE_GET_VERSIONS;
        q.createDescType = create.header.type;
        q.device = backend.device;
        uint64_t count = 0;
        q.outputCount = &count;
        ffxCheck(api.Query(nullptr, &q.header), "Enumerate FidelityFX FG providers");
        if (!count || count > 256)
            throw std::runtime_error("No FidelityFX FG provider on the selected adapter");
        std::vector<uint64_t> ids(count);
        std::vector<const char *> names(count);
        q.versionIds = ids.data();
        q.versionNames = names.data();
        ffxCheck(api.Query(nullptr, &q.header), "Read FidelityFX FG versions");
        for (size_t i = 0; i < count; ++i) {
            if (names[i] && std::strstr(names[i], "3.1")) {
                version.versionId = ids[i];
                break;
            }
        }
        if (!version.versionId)
            throw std::runtime_error("FSR 3.1 frame generation provider unavailable");
        version.header.type = FFX_API_DESC_TYPE_OVERRIDE_VERSION;
        version.header.pNext = &backend.header;
        create.header.pNext = &version.header;
        ffxCheck(api.CreateContext(&context, &create.header, nullptr), "Create FSR 3.1 FG");
    }
    ~Fsr() override {
        if (context)
            api.DestroyContext(&context, nullptr);
    }
    void record(Bridge &b, bool reset, float ms) override {
        ++frameId;
        ffxConfigureDescFrameGeneration cfg{};
        cfg.header.type = FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION;
        cfg.frameGenerationEnabled = true;
        cfg.flags = FFX_FRAMEGENERATION_FLAG_NO_SWAPCHAIN_CONTEXT_NOTIFY;
        cfg.frameID = frameId;
        cfg.generationRect = {0, 0, int(b.width), int(b.height)};
        ffxCheck(api.Configure(&context, &cfg.header), "Configure offscreen FSR FG");
        ffxDispatchDescFrameGenerationPrepareV2 p{};
        p.header.type = FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE_V2;
        p.commandList = b.list.Get();
        p.frameID = frameId;
        p.renderSize = {b.width, b.height};
        p.motionVectorScale = {1, 1};
        p.frameTimeDelta = ms;
        p.reset = reset;
        p.cameraNear = 0.1f;
        p.cameraFar = 1000;
        p.cameraFovAngleVertical = 1.0472f;
        p.cameraUp[1] = p.cameraRight[0] = p.cameraForward[2] = p.viewSpaceToMetersFactor = 1;
        p.depth = ffxApiGetResourceDX12(b.depth.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        p.motionVectors = ffxApiGetResourceDX12(b.motion.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        ffxCheck(api.Dispatch(&context, &p.header), "Prepare FSR interpolation");
        ffxDispatchDescFrameGeneration g{};
        g.header.type = FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION;
        g.frameID = frameId;
        g.commandList = b.list.Get();
        g.reset = reset;
        g.presentColor = ffxApiGetResourceDX12(b.color.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        g.outputs[0] = ffxApiGetResourceDX12(b.output.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        g.numGeneratedFrames = 1;
        g.backbufferTransferFunction = FFX_API_BACKBUFFER_TRANSFER_FUNCTION_SRGB;
        g.generationRect = cfg.generationRect;
        g.minMaxLuminance[1] = 100;
        ffxCheck(api.Dispatch(&context, &g.header), "Dispatch FSR interpolation");
    }
};

void ngxCheck(NVSDK_NGX_Result r, const char *what) {
    if (NVSDK_NGX_FAILED(r))
        fail(what, r);
}
struct Dlss final : Provider {
    ComPtr<ID3D12Device> device;
    NVSDK_NGX_Handle *feature{};
    NVSDK_NGX_Parameter *params{};
    bool initialized{};
    unsigned long long frameId{};
    void init(Bridge &b) {
        device = b.device;
        const wchar_t *path = b.directory.c_str();
        NVSDK_NGX_FeatureCommonInfo info{};
        info.PathListInfo.Path = &path;
        info.PathListInfo.Length = 1;
        fs::create_directories(b.cache);
        ngxCheck(NVSDK_NGX_D3D12_Init_with_ProjectID("37362e40-df15-4982-9587-d8be16c87336",
                                                     NVSDK_NGX_ENGINE_TYPE_CUSTOM, "VIce Capture",
                                                     b.cache.c_str(), device.Get(), &info),
                 "Initialize NVIDIA NGX");
        initialized = true;
        ngxCheck(NVSDK_NGX_D3D12_GetCapabilityParameters(&params), "Query NVIDIA NGX capabilities");
        int available = 0;
        ngxCheck(params->Get(NVSDK_NGX_Parameter_FrameGeneration_Available, &available),
                 "Query DLSS FG");
        if (!available)
            throw std::runtime_error("DLSS FG unavailable on this adapter or driver (check "
                                     "Hardware-accelerated GPU scheduling)");
        NVSDK_NGX_DLSSG_Create_Params desc{b.width, b.height, DXGI_FORMAT_R8G8B8A8_UNORM,
                                           b.width, b.height, false};
        ngxCheck(NVSDK_NGX_D3D12_DestroyParameters(params), "Release NGX capability query");
        params = nullptr;
        ngxCheck(NVSDK_NGX_D3D12_AllocateParameters(&params), "Allocate DLSS frame parameters");
        ngxCheck(NGX_D3D12_CREATE_DLSSG(b.list.Get(), 1, 1, &feature, params, &desc),
                 "Create NVIDIA DLSS FG");
    }
    ~Dlss() override {
        if (feature)
            NVSDK_NGX_D3D12_ReleaseFeature(feature);
        if (params)
            NVSDK_NGX_D3D12_DestroyParameters(params);
        if (initialized)
            NVSDK_NGX_D3D12_Shutdown1(device.Get());
    }
    void record(Bridge &b, bool reset, float) override {
        using namespace DirectX;
        NVSDK_NGX_D3D12_DLSSG_Eval_Params frame{};
        frame.pBackbuffer = b.color.gpu.Get();
        frame.pDepth = b.depth.gpu.Get();
        frame.pMVecs = b.motion.gpu.Get();
        frame.pOutputInterpFrame = b.output.gpu.Get();
        NVSDK_NGX_DLSSG_Opt_Eval_Params p{};
        p.reset = reset;
        p.cameraMotionIncluded = true;
        p.cameraAspectRatio = float(b.width) / b.height;
        p.cameraFOV = 1.0472f;
        p.cameraNear = 0.1f;
        p.cameraFar = 1000;
        p.cameraRight[0] = p.cameraUp[1] = p.cameraFwd[2] = 1;
        p.mvecScale[0] = p.mvecScale[1] = 1;
        p.motionVectorsInvalidValue = -65504.f;
        auto proj =
            XMMatrixPerspectiveFovLH(p.cameraFOV, p.cameraAspectRatio, p.cameraNear, p.cameraFar);
        auto write = [](float (&out)[4][4], FXMMATRIX mat) {
            XMFLOAT4X4 value;
            XMStoreFloat4x4(&value, mat);
            std::memcpy(out, &value, sizeof(value));
        };
        write(p.cameraViewToClip, proj);
        write(p.clipToCameraView, XMMatrixInverse(nullptr, proj));
        write(p.clipToLensClip, XMMatrixIdentity());
        write(p.clipToPrevClip, XMMatrixIdentity());
        write(p.prevClipToClip, XMMatrixIdentity());
        p.backbufferSubrectSize = p.depthSubrectSize = p.mvecsSubrectSize =
            p.outputInterpSubrectSize = {b.width, b.height};
        for (auto r : {frame.pBackbuffer, frame.pDepth, frame.pMVecs})
            b.transition(r, D3D12_RESOURCE_STATE_COMMON,
                         D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        b.transition(frame.pOutputInterpFrame, D3D12_RESOURCE_STATE_COMMON,
                     D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        params->Set(NVSDK_NGX_DLSSG_Parameter_BackbufferFrameID, ++frameId);
        ngxCheck(NGX_D3D12_EVALUATE_DLSSG(b.list.Get(), feature, params, &frame, &p),
                 "Evaluate NVIDIA DLSS FG");
        for (auto r : {frame.pBackbuffer, frame.pDepth, frame.pMVecs})
            b.transition(r, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                         D3D12_RESOURCE_STATE_COMMON);
        b.transition(frame.pOutputInterpFrame, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                     D3D12_RESOURCE_STATE_COMMON);
    }
};
} // namespace
std::unique_ptr<Provider> makeFsr(Bridge &b) { return std::make_unique<Fsr>(b); }
std::unique_ptr<Provider> makeDlss(Bridge &b) {
    auto p = std::make_unique<Dlss>();
    p->init(b);
    return p;
}
